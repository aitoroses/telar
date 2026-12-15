use super::super::home::files_for_dir;
use super::capability::{CheckedInstallation, InstallationProvenance};
use super::guard::{map_acquire_error, path_guard_active};
use super::{DeferReason, DenyReason, PolicyOutcome};
use core::{fmt, str};
use serde::{Deserialize, Serialize};
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;
use telar_powers::files::{
    Anchor, Creation, Enrollment, FilesError, FilesPower, HeldLock, Reservations, RetireError,
    read_durable_private, replace_private,
};

pub(super) const ENROLLMENT_DIR: &str = "cache-use";
pub(super) const ENROLLMENT_FILE: &str = "enrollment.json";
const ENROLLMENT_LOCK: &str = "cache-use-enrollment.lock";
const LEGACY_ENROLLMENT_FILE: &str = "cache-use-enrollment.json";
const ENROLLMENT_FORMAT: &str = "telar.cache-use-enrollment/2";
const MAX_ENROLLMENT_BYTES: u64 = 16_384;

#[cfg(test)]
pub(super) mod fault {
    use core::cell::RefCell;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum StageFault {
        CreatingConfirm,
        FirstPendingWrite,
        PendingAck,
        ReadyWrite,
    }

    thread_local! {
        static ARMED: RefCell<Option<StageFault>> = const { RefCell::new(None) };
    }

    pub(in super::super) struct ArmedStageFault;

    impl ArmedStageFault {
        pub(in super::super) fn arm(kind: StageFault) -> Self {
            ARMED.with_borrow_mut(|slot| *slot = Some(kind));
            Self
        }
    }

    impl Drop for ArmedStageFault {
        fn drop(&mut self) {
            ARMED.with_borrow_mut(|slot| *slot = None);
        }
    }

    pub(super) fn take(expected: StageFault) -> bool {
        ARMED.with_borrow_mut(|slot| {
            if *slot == Some(expected) {
                *slot = None;
                true
            } else {
                false
            }
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in super::super) struct EnrollmentReceipt {
    instance: String,
    digest: String,
    creation_digest: String,
    anchor_digest: String,
}

impl fmt::Debug for EnrollmentReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollmentReceipt")
            .field("instance", &self.instance)
            .field("digest", &self.digest)
            .finish_non_exhaustive()
    }
}

impl EnrollmentReceipt {
    fn from_parts(instance: &str, creation: &Creation, anchor: &Anchor) -> Self {
        let creation_bytes = creation.to_bytes();
        let anchor_bytes = anchor.to_bytes();
        let creation_digest = sha256_bytes_hex(&creation_bytes);
        let anchor_digest = sha256_bytes_hex(&anchor_bytes);
        let combined = format!("{instance}|{creation_digest}|{anchor_digest}");
        let digest = sha256_bytes_hex(combined.as_bytes());
        Self {
            instance: instance.to_owned(),
            digest,
            creation_digest,
            anchor_digest,
        }
    }

    pub(in super::super) fn digest(&self) -> &str {
        &self.digest
    }

    #[cfg(test)]
    pub(in super::super) fn creation_digest(&self) -> &str {
        &self.creation_digest
    }

    #[cfg(test)]
    pub(in super::super) fn anchor_digest(&self) -> &str {
        &self.anchor_digest
    }
}

#[derive(Debug)]
pub(in super::super) enum EnrollOutcome {
    EmptyPass,
    Enrolled { receipt: EnrollmentReceipt },
    PendingRevalidation { reason: DeferReason },
    Deferred(DeferReason),
    Denied(DenyReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum EnrollmentStageKind {
    Unmanaged,
    Creating,
    PendingBaseline,
    Ready,
}

pub(super) struct ReadyStore {
    pub reservations: Reservations,
    pub receipt: EnrollmentReceipt,
}

pub(super) enum LoadedEnrollment {
    Unmanaged,
    Creating {
        creation: Creation,
    },
    PendingBaseline {
        creation: Creation,
        anchor: Anchor,
        reservations: Reservations,
    },
    Ready(ReadyStore),
}

pub(super) struct EnrollmentExclusion {
    lock: HeldLock,
    loaded: LoadedEnrollment,
}

impl EnrollmentExclusion {
    pub(super) fn into_parts(self) -> (HeldLock, LoadedEnrollment) {
        (self.lock, self.loaded)
    }
}

pub(super) type EnrollmentStageInfo = (EnrollmentStageKind, Option<EnrollmentReceipt>);
pub(super) type EnrolledParts = (Reservations, Creation, Anchor);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedHomeTuple {
    state_root: String,
    state_ident: (u64, u64),
    share_root: String,
    share_ident: (u64, u64),
    config_root: String,
    config_ident: (u64, u64),
    checkout_root: String,
    checkout_ident: (u64, u64),
    trail_path: String,
    trail_ident: (u64, u64),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedEnrollment {
    format: String,
    instance: String,
    home: PersistedHomeTuple,
    stage: PersistedStage,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum PersistedStage {
    Creating {
        creation_hex: String,
    },
    PendingBaseline {
        creation_hex: String,
        anchor_hex: String,
    },
    Ready {
        creation_hex: String,
        anchor_hex: String,
    },
}

pub(super) fn probe_proven_unmanaged(
    inst: &CheckedInstallation<'_>,
) -> Result<bool, PolicyOutcome> {
    let _pin = inst.try_pin_writers()?;
    inst.recheck()?;
    let state_power = open_verified_state_power(inst)?;
    if probe_flag(&state_power, ENROLLMENT_DIR)?
        || probe_flag(&state_power, LEGACY_ENROLLMENT_FILE)?
    {
        return Ok(false);
    }
    let unmanaged = match Reservations::prepare(&state_power, inst.instance()) {
        Ok(_fresh) => true,
        Err(RetireError::Rejected(_)) => false,
        Err(other) => return Err(map_u1_reopen_err(other)),
    };
    verify_state_power_identity(inst, &state_power)?;
    inst.recheck()?;
    Ok(unmanaged)
}

pub(super) fn verify_ready_receipt_readonly(
    inst: &CheckedInstallation<'_>,
    expected: &EnrollmentReceipt,
) -> Result<(), PolicyOutcome> {
    let record = read_persisted_record_readonly(inst)?;
    let PersistedStage::Ready {
        creation_hex,
        anchor_hex,
    } = record.stage
    else {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrollmentUnvalidated(
            String::from("enrollment stage is no longer Ready"),
        )));
    };
    let creation = decode_creation(&creation_hex)?;
    let anchor = decode_anchor(&anchor_hex)?;
    let actual = EnrollmentReceipt::from_parts(inst.instance(), &creation, &anchor);
    if actual != *expected {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            String::from("enrollment receipt changed under policy protection"),
        )));
    }
    Ok(())
}

pub(super) fn verify_pending_stage_readonly(
    inst: &CheckedInstallation<'_>,
    creation: &Creation,
    anchor: &Anchor,
) -> Result<(), PolicyOutcome> {
    let record = read_persisted_record_readonly(inst)?;
    let PersistedStage::PendingBaseline {
        creation_hex,
        anchor_hex,
    } = record.stage
    else {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            String::from("enrollment stage is no longer PendingBaseline"),
        )));
    };
    if creation_hex != encode_hex(&creation.to_bytes())
        || anchor_hex != encode_hex(&anchor.to_bytes())
    {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            String::from("enrollment PendingBaseline ticket or anchor changed"),
        )));
    }
    Ok(())
}

fn read_persisted_record_readonly(
    inst: &CheckedInstallation<'_>,
) -> Result<PersistedEnrollment, PolicyOutcome> {
    let state_power = open_verified_state_power(inst)?;
    if probe_flag(&state_power, LEGACY_ENROLLMENT_FILE)?
        || !probe_flag(&state_power, ENROLLMENT_DIR)?
    {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            String::from("enrollment metadata missing or legacy under policy protection"),
        )));
    }
    let meta_power = open_meta_power(inst)?;
    let raw =
        read_durable_private(&meta_power, ENROLLMENT_FILE, MAX_ENROLLMENT_BYTES).map_err(|e| {
            PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(format!(
                "unreadable enrollment metadata: {e}"
            )))
        })?;
    let record: PersistedEnrollment = serde_json::from_slice(&raw).map_err(|e| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(format!(
            "invalid enrollment metadata: {e}"
        )))
    })?;
    if record.format != ENROLLMENT_FORMAT
        || record.instance != inst.instance()
        || !home_matches_provenance(&record.home, inst.provenance())
    {
        return Err(store_mismatch(String::from(
            "persisted enrollment record no longer matches checked installation",
        )));
    }
    Ok(record)
}

pub(super) fn load_under_exclusion(
    inst: &CheckedInstallation<'_>,
) -> Result<EnrollmentExclusion, PolicyOutcome> {
    if path_guard_active() {
        return Err(PolicyOutcome::Denied(DenyReason::SeatUnderPathForbidden(
            String::from("cannot acquire installation exclusion lock under path reservation"),
        )));
    }
    inst.recheck()?;
    let state_power = open_state_power(inst)?;
    let Some(lock) = state_power
        .try_lock(ENROLLMENT_LOCK)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?
    else {
        return Err(PolicyOutcome::Deferred(DeferReason::PathContended(
            String::from("installation enrollment lock is contended"),
        )));
    };
    let loaded = read_enrollment_state(inst, &state_power)?;
    Ok(EnrollmentExclusion { lock, loaded })
}

pub(super) fn open_ready_for_operation(
    inst: &CheckedInstallation<'_>,
) -> Result<ReadyStore, PolicyOutcome> {
    let excl = load_under_exclusion(inst)?;
    match excl.loaded {
        LoadedEnrollment::Ready(ready) => Ok(ready),
        LoadedEnrollment::Unmanaged => Err(PolicyOutcome::Deferred(
            DeferReason::EnrolledStateChanged(String::from("reservations store is not enrolled")),
        )),
        LoadedEnrollment::Creating { .. } | LoadedEnrollment::PendingBaseline { .. } => {
            Err(PolicyOutcome::Deferred(DeferReason::EnrollmentUnvalidated(
                String::from("enrollment baseline revalidation has not completed"),
            )))
        }
    }
}

pub(super) fn inspect_stage(
    inst: &CheckedInstallation<'_>,
) -> Result<EnrollmentStageInfo, PolicyOutcome> {
    if probe_proven_unmanaged(inst)? {
        return Ok((EnrollmentStageKind::Unmanaged, None));
    }
    let excl = load_under_exclusion(inst)?;
    let res = match excl.loaded {
        LoadedEnrollment::Unmanaged => (EnrollmentStageKind::Unmanaged, None),
        LoadedEnrollment::Creating { .. } => (EnrollmentStageKind::Creating, None),
        LoadedEnrollment::PendingBaseline {
            creation, anchor, ..
        } => (
            EnrollmentStageKind::PendingBaseline,
            Some(EnrollmentReceipt::from_parts(
                inst.instance(),
                &creation,
                &anchor,
            )),
        ),
        LoadedEnrollment::Ready(ready) => (EnrollmentStageKind::Ready, Some(ready.receipt)),
    };
    Ok(res)
}

pub(super) fn begin_or_resume_under_exclusion(
    inst: &CheckedInstallation<'_>,
    loaded: LoadedEnrollment,
) -> Result<EnrolledParts, PolicyOutcome> {
    let state_power = open_state_power(inst)?;
    let meta_power = open_meta_power(inst)?;
    match loaded {
        LoadedEnrollment::Unmanaged => start_fresh_enrollment(inst, &state_power, &meta_power),
        LoadedEnrollment::Creating { creation } => {
            resume_creating_enrollment(inst, &state_power, &meta_power, creation)
        }
        LoadedEnrollment::PendingBaseline {
            creation,
            anchor,
            reservations,
        } => Ok((reservations, creation, anchor)),
        LoadedEnrollment::Ready(_) => Err(PolicyOutcome::Denied(DenyReason::RetireRejected(
            String::from("the reservation state already exists"),
        ))),
    }
}

pub(super) fn promote_ready_with_readback(
    inst: &CheckedInstallation<'_>,
    creation: &Creation,
    anchor: &Anchor,
) -> Result<EnrollmentReceipt, PolicyOutcome> {
    #[cfg(test)]
    if fault::take(fault::StageFault::ReadyWrite) {
        return Err(PolicyOutcome::Deferred(DeferReason::Io(String::from(
            "injected failure before Ready persistence",
        ))));
    }
    let state_power = open_state_power(inst)?;
    let meta_power = open_meta_power(inst)?;
    let expected = build_record(
        inst,
        PersistedStage::Ready {
            creation_hex: encode_hex(&creation.to_bytes()),
            anchor_hex: encode_hex(&anchor.to_bytes()),
        },
    )?;
    inst.recheck()?;
    write_and_readback_record(&meta_power, inst, &expected)?;
    let _reopened = Reservations::reopen(&state_power, inst.instance(), creation, anchor)
        .map_err(map_u1_reopen_err)?;
    Ok(EnrollmentReceipt::from_parts(
        inst.instance(),
        creation,
        anchor,
    ))
}

pub(super) fn outcome_to_enroll(outcome: PolicyOutcome) -> EnrollOutcome {
    match outcome {
        PolicyOutcome::Deferred(r) => EnrollOutcome::Deferred(r),
        PolicyOutcome::Denied(r) => EnrollOutcome::Denied(r),
    }
}

fn start_fresh_enrollment(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
    meta_power: &FilesPower,
) -> Result<EnrolledParts, PolicyOutcome> {
    let fresh = Reservations::prepare(state_power, inst.instance()).map_err(map_u1_enroll_err)?;
    let creation = fresh.creation().clone();
    let mode = Enrollment::start(fresh, |bytes| confirm_creating(meta_power, inst, bytes));
    let (reservations, anchor) =
        Reservations::enroll(state_power, inst.instance(), mode).map_err(map_u1_enroll_err)?;
    save_pending_with_faults(meta_power, inst, &creation, &anchor)?;
    Ok((reservations, creation, anchor))
}

fn resume_creating_enrollment(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
    meta_power: &FilesPower,
    creation: Creation,
) -> Result<EnrolledParts, PolicyOutcome> {
    let (reservations, anchor) =
        Reservations::enroll(state_power, inst.instance(), Enrollment::resume(&creation))
            .map_err(map_u1_enroll_err)?;
    save_pending_with_faults(meta_power, inst, &creation, &anchor)?;
    Ok((reservations, creation, anchor))
}

fn confirm_creating(
    meta_power: &FilesPower,
    inst: &CheckedInstallation<'_>,
    creation_bytes: &[u8],
) -> Result<Vec<u8>, RetireError> {
    #[cfg(test)]
    if fault::take(fault::StageFault::CreatingConfirm) {
        return Err(RetireError::Io(String::from(
            "injected failure during Creating confirm persistence",
        )));
    }
    let record = build_record(
        inst,
        PersistedStage::Creating {
            creation_hex: encode_hex(creation_bytes),
        },
    )
    .map_err(|_err| RetireError::Io(String::from("failed to build enrollment intent")))?;
    let text = serde_json::to_vec(&record)
        .map_err(|_err| RetireError::Io(String::from("failed to encode enrollment intent")))?;
    replace_private(meta_power, ENROLLMENT_FILE, &text)
        .map_err(|_err| RetireError::Io(String::from("failed to persist enrollment intent")))?;
    let raw = read_durable_private(meta_power, ENROLLMENT_FILE, MAX_ENROLLMENT_BYTES)
        .map_err(|_err| RetireError::Io(String::from("failed to read back enrollment intent")))?;
    let parsed: PersistedEnrollment = serde_json::from_slice(&raw)
        .map_err(|_err| RetireError::Io(String::from("invalid enrollment intent readback")))?;
    let PersistedStage::Creating { creation_hex } = parsed.stage else {
        return Err(RetireError::Conflict(
            "enrollment intent stage mismatch on readback",
        ));
    };
    if parsed.format != ENROLLMENT_FORMAT
        || parsed.instance != inst.instance()
        || !home_matches_provenance(&parsed.home, inst.provenance())
    {
        return Err(RetireError::Conflict(
            "enrollment intent provenance mismatch on readback",
        ));
    }
    decode_hex(&creation_hex)
        .ok_or_else(|| RetireError::Io(String::from("corrupt enrollment intent readback")))
}

fn save_pending_with_faults(
    meta_power: &FilesPower,
    inst: &CheckedInstallation<'_>,
    creation: &Creation,
    anchor: &Anchor,
) -> Result<(), PolicyOutcome> {
    #[cfg(test)]
    if fault::take(fault::StageFault::FirstPendingWrite) {
        return Err(PolicyOutcome::Deferred(DeferReason::Io(String::from(
            "injected failure before first PendingBaseline metadata write",
        ))));
    }
    let expected = build_record(
        inst,
        PersistedStage::PendingBaseline {
            creation_hex: encode_hex(&creation.to_bytes()),
            anchor_hex: encode_hex(&anchor.to_bytes()),
        },
    )?;
    write_and_readback_record(meta_power, inst, &expected)?;
    #[cfg(test)]
    if fault::take(fault::StageFault::PendingAck) {
        return Err(PolicyOutcome::Deferred(DeferReason::Io(String::from(
            "injected lost acknowledgment after PendingBaseline write",
        ))));
    }
    Ok(())
}

fn read_enrollment_state(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
) -> Result<LoadedEnrollment, PolicyOutcome> {
    if probe_flag(state_power, LEGACY_ENROLLMENT_FILE)? {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            String::from("legacy enrollment metadata cannot authorize passage"),
        )));
    }
    if !probe_flag(state_power, ENROLLMENT_DIR)? {
        return match Reservations::prepare(state_power, inst.instance()) {
            Ok(_fresh) => Ok(LoadedEnrollment::Unmanaged),
            Err(RetireError::Rejected(_)) => {
                Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
                    String::from("reservation store exists without enrollment metadata"),
                )))
            }
            Err(other) => Err(map_u1_reopen_err(other)),
        };
    }
    let meta_power = open_meta_power(inst)?;
    let raw = match read_durable_private(&meta_power, ENROLLMENT_FILE, MAX_ENROLLMENT_BYTES) {
        Ok(bytes) => bytes,
        Err(FilesError::NotFound { .. }) => {
            return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
                String::from("enrollment directory exists without enrollment record"),
            )));
        }
        Err(e) => {
            return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
                format!("unreadable enrollment metadata: {e}"),
            )));
        }
    };
    decode_loaded_record(inst, state_power, &raw)
}

fn decode_loaded_record(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
    raw: &[u8],
) -> Result<LoadedEnrollment, PolicyOutcome> {
    let record: PersistedEnrollment = serde_json::from_slice(raw).map_err(|e| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(format!(
            "invalid enrollment metadata: {e}"
        )))
    })?;
    if record.format != ENROLLMENT_FORMAT {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            format!("unsupported enrollment metadata format {:?}", record.format),
        )));
    }
    if record.instance != inst.instance()
        || !home_matches_provenance(&record.home, inst.provenance())
    {
        return Err(store_mismatch(String::from(
            "persisted enrollment record belongs to another installation",
        )));
    }
    decode_stage(inst, state_power, record.stage)
}

fn decode_stage(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
    stage: PersistedStage,
) -> Result<LoadedEnrollment, PolicyOutcome> {
    match stage {
        PersistedStage::Creating { creation_hex } => Ok(LoadedEnrollment::Creating {
            creation: decode_creation(&creation_hex)?,
        }),
        PersistedStage::PendingBaseline {
            creation_hex,
            anchor_hex,
        } => {
            let (reservations, creation, anchor) =
                reopen_stage(inst, state_power, &creation_hex, &anchor_hex)?;
            Ok(LoadedEnrollment::PendingBaseline {
                creation,
                anchor,
                reservations,
            })
        }
        PersistedStage::Ready {
            creation_hex,
            anchor_hex,
        } => {
            let (reservations, creation, anchor) =
                reopen_stage(inst, state_power, &creation_hex, &anchor_hex)?;
            let receipt = EnrollmentReceipt::from_parts(inst.instance(), &creation, &anchor);
            Ok(LoadedEnrollment::Ready(ReadyStore {
                reservations,
                receipt,
            }))
        }
    }
}

fn reopen_stage(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
    creation_hex: &str,
    anchor_hex: &str,
) -> Result<EnrolledParts, PolicyOutcome> {
    let creation = decode_creation(creation_hex)?;
    let anchor = decode_anchor(anchor_hex)?;
    let reservations = Reservations::reopen(state_power, inst.instance(), &creation, &anchor)
        .map_err(map_u1_reopen_err)?;
    Ok((reservations, creation, anchor))
}

fn path_utf8(path: &Path, label: &str) -> Result<String, PolicyOutcome> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::Io(format!("{label} path is not valid utf-8")))
    })
}

fn home_matches_provenance(home: &PersistedHomeTuple, prov: &InstallationProvenance) -> bool {
    Path::new(&home.state_root) == prov.state_root
        && home.state_ident == prov.state_ident
        && Path::new(&home.share_root) == prov.share_root
        && home.share_ident == prov.share_ident
        && Path::new(&home.config_root) == prov.config_root
        && home.config_ident == prov.config_ident
        && Path::new(&home.checkout_root) == prov.checkout_root
        && home.checkout_ident == prov.checkout_ident
        && Path::new(&home.trail_path) == prov.trail_path
        && home.trail_ident == prov.trail_ident
}

fn build_record(
    inst: &CheckedInstallation<'_>,
    stage: PersistedStage,
) -> Result<PersistedEnrollment, PolicyOutcome> {
    let prov = inst.provenance();
    let home = PersistedHomeTuple {
        state_root: path_utf8(&prov.state_root, "state root")?,
        state_ident: prov.state_ident,
        share_root: path_utf8(&prov.share_root, "share root")?,
        share_ident: prov.share_ident,
        config_root: path_utf8(&prov.config_root, "config root")?,
        config_ident: prov.config_ident,
        checkout_root: path_utf8(&prov.checkout_root, "checkout root")?,
        checkout_ident: prov.checkout_ident,
        trail_path: path_utf8(&prov.trail_path, "trail")?,
        trail_ident: prov.trail_ident,
    };
    Ok(PersistedEnrollment {
        format: String::from(ENROLLMENT_FORMAT),
        instance: inst.instance().to_owned(),
        home,
        stage,
    })
}

fn write_and_readback_record(
    meta_power: &FilesPower,
    inst: &CheckedInstallation<'_>,
    expected: &PersistedEnrollment,
) -> Result<(), PolicyOutcome> {
    let bytes = serde_json::to_vec(expected)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?;
    replace_private(meta_power, ENROLLMENT_FILE, &bytes)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?;
    let readback = read_durable_private(meta_power, ENROLLMENT_FILE, MAX_ENROLLMENT_BYTES)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?;
    if readback != bytes {
        return Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(
            format!(
                "enrollment metadata readback mismatch for {:?}",
                inst.instance()
            ),
        )));
    }
    Ok(())
}

fn decode_creation(hex: &str) -> Result<Creation, PolicyOutcome> {
    let bytes = decode_hex(hex).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(String::from(
            "corrupt persisted creation ticket hex",
        )))
    })?;
    Creation::from_bytes(&bytes).map_err(|e| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(format!(
            "invalid persisted creation ticket: {e}"
        )))
    })
}

fn decode_anchor(hex: &str) -> Result<Anchor, PolicyOutcome> {
    let bytes = decode_hex(hex).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(String::from(
            "corrupt persisted enrollment anchor hex",
        )))
    })?;
    Anchor::from_bytes(&bytes).map_err(|e| {
        PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(format!(
            "invalid persisted enrollment anchor: {e}"
        )))
    })
}

fn map_u1_enroll_err(err: RetireError) -> PolicyOutcome {
    match err {
        RetireError::Conflict(msg) => store_mismatch(msg.to_owned()),
        other @ (RetireError::Invalid(_)
        | RetireError::Rejected(_)
        | RetireError::Deferred(_)
        | RetireError::Io(_)) => map_acquire_error(other),
    }
}

fn map_u1_reopen_err(err: RetireError) -> PolicyOutcome {
    match err {
        RetireError::Conflict(msg) => store_mismatch(msg.to_owned()),
        RetireError::Rejected(msg) | RetireError::Invalid(msg) => {
            PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(msg.to_owned()))
        }
        RetireError::Deferred(msg) => {
            PolicyOutcome::Deferred(DeferReason::RetireDeferred(msg.to_owned()))
        }
        RetireError::Io(msg) => PolicyOutcome::Deferred(DeferReason::Io(msg)),
    }
}

fn probe_flag(state_power: &FilesPower, rel: &str) -> Result<bool, PolicyOutcome> {
    match state_power.probe_exists(rel) {
        Ok(flag) => Ok(flag),
        Err(FilesError::SymlinkRejected { path }) => Err(store_mismatch(format!(
            "symlink rejected in enrollment state at {path}"
        ))),
        Err(e) => Err(PolicyOutcome::Deferred(DeferReason::Io(e.to_string()))),
    }
}

fn open_verified_state_power(inst: &CheckedInstallation<'_>) -> Result<FilesPower, PolicyOutcome> {
    let state_power = open_state_power(inst)?;
    verify_state_power_identity(inst, &state_power)?;
    Ok(state_power)
}

fn verify_state_power_identity(
    inst: &CheckedInstallation<'_>,
    state_power: &FilesPower,
) -> Result<(), PolicyOutcome> {
    let real = state_power
        .real_path("")
        .map_err(|e| store_mismatch(format!("state root unavailable: {e}")))?;
    let ident = state_power
        .file_identity("")
        .map_err(|e| store_mismatch(format!("state root identity unavailable: {e}")))?;
    let prov = inst.provenance();
    if real != prov.state_root || ident.parts() != prov.state_ident {
        return Err(store_mismatch(format!(
            "state directory {} no longer matches checked installation root {}",
            real.display(),
            prov.state_root.display()
        )));
    }
    Ok(())
}

fn open_state_power(inst: &CheckedInstallation<'_>) -> Result<FilesPower, PolicyOutcome> {
    inst.home()
        .state_files()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))
}

fn open_meta_power(inst: &CheckedInstallation<'_>) -> Result<FilesPower, PolicyOutcome> {
    let dir = inst.provenance().state_root.join(ENROLLMENT_DIR);
    files_for_dir(&dir).map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))
}

const fn store_mismatch(detail: String) -> PolicyOutcome {
    PolicyOutcome::Denied(DenyReason::StoreMismatch(detail))
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

const fn hex_nibble(n: u8) -> char {
    match n & 0x0f {
        0 => '0',
        1 => '1',
        2 => '2',
        3 => '3',
        4 => '4',
        5 => '5',
        6 => '6',
        7 => '7',
        8 => '8',
        9 => '9',
        10 => 'a',
        11 => 'b',
        12 => 'c',
        13 => 'd',
        14 => 'e',
        _ => 'f',
    }
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let (chunks, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len());
    for pair in chunks {
        let text = str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(text, 16).ok()?);
    }
    Some(out)
}
