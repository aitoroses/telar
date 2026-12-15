use super::super::census::{Ident, Node};
use super::codec::Enc;
use super::enroll::{ControlPhase, derive_nonce, encode_control};
use super::state::State;
use super::store::STOP;
use super::{Anchor, Creation, Enrollment, Reservations};
use crate::files::{FilesPower, RetireError};
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use telar_core::protocol::sha256_bytes_hex;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::scratch;

type Listing = Vec<(String, u64, u32, Vec<u8>)>;

fn power(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

fn dir(state: &Path) -> PathBuf {
    state.join("reserve")
}

fn snap_tree(state: &Path) -> Option<Listing> {
    if !dir(state).exists() {
        return None;
    }
    let mut rows: Listing = fs::read_dir(dir(state))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            let bytes = fs::read(entry.path()).unwrap_or_default();
            let name = entry.file_name().into_string().unwrap();
            (name, meta.ino(), meta.mode(), bytes)
        })
        .collect();
    rows.sort();
    Some(rows)
}

fn stopped_start(state: &Path, point: &'static str) -> (Vec<u8>, RetireError) {
    let p = power(state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let ticket = fresh.creation().to_bytes();
    STOP.set(point);
    let res = Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec())));
    STOP.set("");
    (ticket, res.unwrap_err())
}

fn control_ino(state: &Path) -> u64 {
    fs::metadata(dir(state).join("control")).unwrap().ino()
}

#[test]
fn interrupt_before_prepared_defers_and_preserves_every_byte() {
    let points = [
        "creation-confirmed",
        "mkdir-created",
        "dir-chmod",
        "control-created",
        "slot-0-created",
        "slot-1-created",
        "init-slot-written",
        "init-slot-synced",
    ];
    for point in points {
        let state = scratch(&format!("enroll-pre-{point}")).unwrap();
        let (ticket, err) = stopped_start(&state, point);
        assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
        let before = snap_tree(&state);
        if point == "creation-confirmed" {
            assert!(before.is_none(), "{point}: reserve must not exist");
        }
        let creation = Creation::from_bytes(&ticket).unwrap();
        let resumed = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
        assert!(
            matches!(resumed, Err(RetireError::Deferred(_))),
            "{point}: expected Deferred on resume, got {resumed:?}"
        );
        assert_eq!(snap_tree(&state), before, "{point}: resume mutated state");
        if point != "creation-confirmed" {
            let again = Reservations::prepare(&power(&state), "inst").unwrap_err();
            assert!(
                matches!(again, RetireError::Rejected(_)),
                "{point}: {again:?}"
            );
            assert_eq!(snap_tree(&state), before, "{point}: prepare mutated state");
        }
    }
}

fn synthetic_anchor(state: &Path, creation: &Creation) -> Anchor {
    let id = |p: PathBuf| Node::of(fs::File::open(p).unwrap()).unwrap().ident;
    let d = dir(state);
    let files = [
        id(d.clone()),
        id(d.join("control")),
        id(d.join("slot-0")),
        id(d.join("slot-1")),
    ];
    let nonce = derive_nonce(creation, &files);
    Anchor::from_parts(creation, files, nonce)
}

fn verify_prepared_point(point: &'static str) {
    let state = scratch(&format!("enroll-prep-{point}")).unwrap();
    let other_root = scratch(&format!("enroll-prep-comp-{point}")).unwrap();
    let competing = Reservations::prepare(&power(&other_root), "inst")
        .unwrap()
        .creation()
        .clone();
    let (ticket, err) = stopped_start(&state, point);
    assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
    let before = snap_tree(&state);
    let ctrl_ino = control_ino(&state);
    let creation = Creation::from_bytes(&ticket).unwrap();
    let forged_anchor = synthetic_anchor(&state, &creation);
    let reopened = Reservations::reopen(&power(&state), "inst", &creation, &forged_anchor);
    assert!(
        matches!(reopened, Err(RetireError::Rejected(msg)) if msg.contains("not committed")),
        "{point}: reopen on Prepared must reject as not committed, got {reopened:?}"
    );
    assert_eq!(
        snap_tree(&state),
        before,
        "{point}: reopen mutated Prepared"
    );
    let rival = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&competing));
    assert!(
        matches!(rival, Err(RetireError::Conflict(_))),
        "{point}: {rival:?}"
    );
    assert_eq!(snap_tree(&state), before, "{point}: rival mutated Prepared");
    let (owner, anchor) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(
        control_ino(&state),
        ctrl_ino,
        "{point}: control inode changed"
    );
    assert_eq!(anchor.to_bytes(), forged_anchor.to_bytes(), "{point}");
    let seen = owner.observe().unwrap();
    assert_eq!(
        (seen.revision(), seen.uses(), seen.pending()),
        (1, &[][..], &[][..])
    );
    let after = snap_tree(&state);
    let (_, anchor2) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(anchor2.to_bytes(), anchor.to_bytes(), "{point}");
    assert_eq!(
        snap_tree(&state),
        after,
        "{point}: second resume mutated state"
    );
}

#[test]
fn interrupt_after_prepared_resumes_to_same_anchor_and_rejects_reopen() {
    for point in [
        "prepared-written",
        "prepared-synced",
        "prepared-dir-synced",
        "prepared-parent-synced",
    ] {
        verify_prepared_point(point);
    }
}

#[test]
fn interrupt_after_committed_and_during_resume_recovers_identical_anchor() {
    let points = [
        "committed-written",
        "committed-synced",
        "committed-dir-synced",
        "committed-parent-synced",
    ];
    for point in points {
        let state = scratch(&format!("enroll-comm-{point}")).unwrap();
        let (ticket, err) = stopped_start(&state, point);
        assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
        let before = snap_tree(&state);
        let creation = Creation::from_bytes(&ticket).unwrap();
        let (owner, anchor) =
            Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(snap_tree(&state), before, "{point}: recovery rewrote store");
        assert_eq!(owner.observe().unwrap().revision(), 1);
        let (_, anchor2) =
            Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(anchor2.to_bytes(), anchor.to_bytes(), "{point}");
        assert_eq!(
            snap_tree(&state),
            before,
            "{point}: second recovery rewrote store"
        );
        let reopened = Reservations::reopen(&power(&state), "inst", &creation, &anchor).unwrap();
        assert_eq!(reopened.observe().unwrap().revision(), 1);
    }
    let state = scratch("enroll-interrupt-during-resume").unwrap();
    let (ticket, err) = stopped_start(&state, "prepared-synced");
    assert_eq!(err, RetireError::Io("prepared-synced".to_owned()));
    let creation = Creation::from_bytes(&ticket).unwrap();
    STOP.set("committed-written");
    let mid = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
    STOP.set("");
    assert_eq!(
        mid.unwrap_err(),
        RetireError::Io("committed-written".to_owned())
    );
    let before = snap_tree(&state);
    let (owner, anchor) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(snap_tree(&state), before);
    assert_eq!(owner.observe().unwrap().revision(), 1);
    let (_, anchor2) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(anchor2.to_bytes(), anchor.to_bytes());
}

fn check_prepared_tamper(name: &str, mutate: impl FnOnce(&Path, &Creation)) {
    let state = scratch(&format!("enroll-bad-prep-{name}")).unwrap();
    let (ticket, err) = stopped_start(&state, "prepared-synced");
    assert_eq!(err, RetireError::Io("prepared-synced".to_owned()));
    let creation = Creation::from_bytes(&ticket).unwrap();
    mutate(&state, &creation);
    let before = snap_tree(&state);
    let res = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
    assert!(
        matches!(res, Err(RetireError::Rejected(_))),
        "{name}: expected Rejected, got {res:?}"
    );
    assert_eq!(snap_tree(&state), before, "{name}: mutated on refusal");
}

#[test]
fn prepared_with_tampered_slot_extra_entry_or_torn_control_refuses_resume() {
    check_prepared_tamper("nonempty-slot1", |state, _| {
        fs::write(dir(state).join("slot-1"), b"stale").unwrap();
    });
    check_prepared_tamper("corrupt-slot0", |state, _| {
        let mut bytes = fs::read(dir(state).join("slot-0")).unwrap();
        bytes[20] ^= 1;
        fs::write(dir(state).join("slot-0"), bytes).unwrap();
    });
    check_prepared_tamper("extra-entry", |state, _| {
        let p = dir(state).join("path-stray");
        fs::write(&p, b"x").unwrap();
        fs::set_permissions(&p, Permissions::from_mode(0o600)).unwrap();
    });
    check_prepared_tamper("missing-slot1", |state, _| {
        fs::remove_file(dir(state).join("slot-1")).unwrap();
    });
    check_prepared_tamper("torn-transition", |state, _| {
        let mut ctrl = fs::read(dir(state).join("control")).unwrap();
        ctrl[34] ^= 1;
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
    check_prepared_tamper("truncated-control", |state, _| {
        let mut ctrl = fs::read(dir(state).join("control")).unwrap();
        ctrl.truncate(40);
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
    check_prepared_tamper("wrong-revision-prepared", |state, creation| {
        let anchor = synthetic_anchor(state, creation);
        let raw = State::default().encode(&anchor, 2);
        let digest = sha256_bytes_hex(&raw);
        let ctrl = encode_control(ControlPhase::Prepared, &anchor, 0, 2, &digest);
        fs::write(dir(state).join("slot-0"), raw).unwrap();
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
}

#[test]
fn legacy_v1_control_and_anchor_are_rejected_without_mutation() {
    let state = scratch("enroll-legacy-v1").unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let creation = fresh.creation().clone();
    drop(fresh);
    let mut v1_anchor_enc = Enc::new("telar.reserve.anchor/1");
    v1_anchor_enc
        .text("inst")
        .text(state.to_str().unwrap())
        .bytes(&[9_u8; 32]);
    for n in 1..=4 {
        v1_anchor_enc.ident(Ident(1, n));
    }
    let v1_anchor = v1_anchor_enc.seal();
    let decoded = Anchor::from_bytes(&v1_anchor).unwrap_err();
    assert!(
        matches!(decoded, RetireError::Rejected(msg) if msg.contains("legacy v1")),
        "{decoded:?}"
    );
    fs::create_dir(dir(&state)).unwrap();
    fs::set_permissions(dir(&state), Permissions::from_mode(0o700)).unwrap();
    for name in ["control", "slot-0", "slot-1"] {
        let path = dir(&state).join(name);
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    }
    let mut v1_ctrl = Enc::new("telar.reserve.control/1");
    v1_ctrl
        .bytes(&[9_u8; 32])
        .len(0)
        .num(1)
        .text(&sha256_bytes_hex(b""));
    fs::write(dir(&state).join("control"), v1_ctrl.seal()).unwrap();
    let before = snap_tree(&state);
    let resumed = Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap_err();
    assert!(
        matches!(resumed, RetireError::Rejected(msg) if msg.contains("legacy v1")),
        "{resumed:?}"
    );
    assert_eq!(snap_tree(&state), before);
    let prep = Reservations::prepare(&p, "inst").unwrap_err();
    assert!(matches!(prep, RetireError::Rejected(_)), "{prep:?}");
    assert_eq!(snap_tree(&state), before);
}

#[test]
fn prepared_and_committed_control_records_share_exact_encoded_width() {
    let state = scratch("enroll-ctrl-width").unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let creation = fresh.creation().clone();
    let (_, anchor) =
        Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
    let digest = sha256_bytes_hex(&State::default().encode(&anchor, 1));
    let prep = encode_control(ControlPhase::Prepared, &anchor, 0, 1, &digest);
    let comm = encode_control(ControlPhase::Committed, &anchor, 0, 1, &digest);
    assert_eq!(prep.len(), comm.len());
    assert!(comm.len() <= 512);
    assert_ne!(prep, comm);
    assert!(Reservations::reopen(&p, "inst", &creation, &anchor).is_ok());
}
