use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, CheckId, DataMap, InstallationSpec, NeedSpec,
    ProtocolName, ProtocolSpec, StateName, StepName, StepSpec, ValidatorRegistry, ValueError,
    canonicalize_json, validate_data_map,
};
use crate::trail::{
    BatchId, Entry, EntryParts, Fact, FactId, Provenance, StoreError, StoredEntry, TrailError,
    TrailStore,
};
use crate::world::{Clock, TimestampMs};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasePhase {
    Open,
    FinalPendingEffects,
    Closed,
    Cancelled,
}

impl CasePhase {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::FinalPendingEffects => "final-pending-effects",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseSnapshot {
    id: CaseId,
    protocol: ProtocolName,
    spec_version: CasesHash,
    state: StateName,
    phase: CasePhase,
    data: DataMap,
    visit: u64,
    rounds: BTreeMap<StepName, u32>,
}

impl CaseSnapshot {
    #[must_use]
    pub const fn id(&self) -> &CaseId {
        &self.id
    }

    #[must_use]
    pub const fn protocol(&self) -> &ProtocolName {
        &self.protocol
    }

    #[must_use]
    pub const fn spec_version(&self) -> &CasesHash {
        &self.spec_version
    }

    #[must_use]
    pub const fn state(&self) -> &StateName {
        &self.state
    }

    #[must_use]
    pub const fn phase(&self) -> CasePhase {
        self.phase
    }

    #[must_use]
    pub const fn data(&self) -> &DataMap {
        &self.data
    }

    #[must_use]
    pub const fn visit(&self) -> u64 {
        self.visit
    }

    #[must_use]
    pub const fn rounds(&self) -> &BTreeMap<StepName, u32> {
        &self.rounds
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedCheck {
    check: CheckId,
    args: DataMap,
}

impl AwaitedCheck {
    #[must_use]
    pub const fn new(check: CheckId, args: DataMap) -> Self {
        Self { check, args }
    }

    #[must_use]
    pub const fn check(&self) -> &CheckId {
        &self.check
    }

    #[must_use]
    pub const fn args(&self) -> &DataMap {
        &self.args
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    Passed,
    Failed,
}

impl CheckOutcome {
    #[must_use]
    pub const fn is_ok(self) -> bool {
        match self {
            Self::Passed => true,
            Self::Failed => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    #[error("unknown protocol: {protocol}")]
    UnknownProtocol { protocol: String },
    #[error("unknown check: {check}")]
    UnknownCheck { check: String },
    #[error("unknown case: {case_id}")]
    UnknownCase { case_id: String },
    #[error("invalid case data at {field}: {message}")]
    InvalidCaseData { field: String, message: String },
    #[error("invalid check args at {field}: {message}")]
    InvalidCheckArgs { field: String, message: String },
    #[error("case {case_id} is already terminal ({phase:?})")]
    CaseAlreadyTerminal { case_id: String, phase: CasePhase },
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("internal reducer error: {0}")]
    Reducer(#[from] ReplayError),
}

impl EngineError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownProtocol { .. } => "UNKNOWN_PROTOCOL",
            Self::UnknownCheck { .. } => "UNKNOWN_CHECK",
            Self::UnknownCase { .. } => "UNKNOWN_CASE",
            Self::InvalidCaseData { .. } => "INVALID_CASE_DATA",
            Self::InvalidCheckArgs { .. } => "INVALID_CHECK_ARGS",
            Self::CaseAlreadyTerminal { .. } => "CASE_ALREADY_TERMINAL",
            Self::Store(_) => "STORE_ERROR",
            Self::Reducer(_) => "REDUCER_ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReplayError {
    #[error("store read error: {0}")]
    Store(#[from] StoreError),
    #[error("trail entry check failed: {0}")]
    InvalidTrailEntry(#[from] TrailError),
    #[error("spec artifact hash mismatch: expected {expected}, computed {actual}")]
    ArtifactHashMismatch { expected: String, actual: String },
    #[error("invalid spec artifact {cases_hash}: {message}")]
    InvalidSpecArtifact { cases_hash: String, message: String },
    #[error("missing or non-monotonic sequence number")]
    InvalidSequence,
    #[error("batch {batch_id} split across non-contiguous trail entries")]
    SplitBatch { batch_id: String },
    #[error("unknown spec artifact: {cases_hash}")]
    UnknownSpecArtifact { cases_hash: String },
    #[error("duplicate case id: {case_id}")]
    DuplicateCase { case_id: String },
    #[error("unknown case id: {case_id}")]
    UnknownCase { case_id: String },
    #[error("pinned version mismatch on {case_id}: expected {expected}, got {actual}")]
    PinnedVersionMismatch {
        case_id: String,
        expected: String,
        actual: String,
    },
    #[error("unknown protocol {protocol} in spec {cases_hash}")]
    UnknownProtocol {
        protocol: String,
        cases_hash: String,
    },
    #[error("unknown check {check} in spec {cases_hash}")]
    UnknownCheck { check: String, cases_hash: String },
    #[error("invalid case data on {case_id} at {field}: {message}")]
    InvalidCaseData {
        case_id: String,
        field: String,
        message: String,
    },
    #[error("invalid check args on {case_id} at {field}: {message}")]
    InvalidCheckArgs {
        case_id: String,
        field: String,
        message: String,
    },
    #[error("case {case_id} is not open (phase {phase:?})")]
    CaseNotOpen { case_id: String, phase: CasePhase },
    #[error("case {case_id} is already terminal (phase {phase:?})")]
    CaseAlreadyTerminal { case_id: String, phase: CasePhase },
    #[error("impossible transition on {case_id}: {step} ({from} -> {to}, visit {visit})")]
    ImpossibleTransition {
        case_id: String,
        step: String,
        from: String,
        to: String,
        visit: u64,
    },
    #[error("unjustified transition on {case_id}: step {step} lacks visit-scoped evidence")]
    UnjustifiedTransition { case_id: String, step: String },
    #[error("invalid closure on {case_id} at state {state}")]
    InvalidClosure { case_id: String, state: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CaseRecord {
    snapshot: CaseSnapshot,
    observations: BTreeMap<(CheckId, String), bool>,
}

struct StepMove<'a> {
    step: &'a StepName,
    from: &'a StateName,
    to: &'a StateName,
    visit: u64,
}

#[derive(Debug, Clone)]
pub(super) struct WorldReducer {
    artifacts: BTreeMap<CasesHash, CasesSpec>,
    cases: BTreeMap<CaseId, CaseRecord>,
}

impl WorldReducer {
    pub(super) const fn new() -> Self {
        Self {
            artifacts: BTreeMap::new(),
            cases: BTreeMap::new(),
        }
    }

    pub(super) fn register_artifact(&mut self, cases_spec: CasesSpec) {
        self.artifacts
            .insert(cases_spec.cases_hash().clone(), cases_spec);
    }

    pub(super) fn snapshot(&self, case_id: &CaseId) -> Option<&CaseSnapshot> {
        self.cases.get(case_id).map(|rec| &rec.snapshot)
    }

    pub(super) fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.cases
            .iter()
            .map(|(id, rec)| (id.clone(), rec.snapshot.clone()))
            .collect()
    }

    pub(super) fn apply_entry(
        &mut self,
        entry: &Entry,
        validators: &ValidatorRegistry,
    ) -> Result<(), ReplayError> {
        let ver = entry.spec_version();
        match entry.fact() {
            Fact::CaseOpened { .. } => self.apply_case_opened(ver, entry.fact(), validators),
            Fact::CheckObserved { .. } => self.apply_check_observed(ver, entry.fact(), validators),
            Fact::StepTaken { .. } => self.apply_step_taken(ver, entry.fact()),
            Fact::CaseClosed { case_id, state } => self.apply_case_closed(ver, case_id, state),
            Fact::CaseCancelled { case_id, .. } => self.apply_case_cancelled(ver, case_id),
        }
    }

    fn apply_case_opened(
        &mut self,
        spec_version: &CasesHash,
        fact: &Fact,
        validators: &ValidatorRegistry,
    ) -> Result<(), ReplayError> {
        let Fact::CaseOpened {
            case_id,
            protocol,
            data,
            ..
        } = fact
        else {
            return Ok(());
        };
        if self.cases.contains_key(case_id) {
            return Err(ReplayError::DuplicateCase {
                case_id: case_id.as_str().to_owned(),
            });
        }
        let spec = self.spec_for(spec_version)?;
        let proto = proto_for(spec, protocol)?;
        validate_data_map(&proto.data_schema, data, spec.schemas(), validators).map_err(|err| {
            ReplayError::InvalidCaseData {
                case_id: case_id.as_str().to_owned(),
                field: err.field().to_owned(),
                message: err.to_string(),
            }
        })?;
        let snapshot = CaseSnapshot {
            id: case_id.clone(),
            protocol: protocol.clone(),
            spec_version: spec_version.clone(),
            state: proto.start.clone(),
            phase: CasePhase::Open,
            data: data.clone(),
            visit: 0,
            rounds: BTreeMap::new(),
        };
        self.cases.insert(
            case_id.clone(),
            CaseRecord {
                snapshot,
                observations: BTreeMap::new(),
            },
        );
        Ok(())
    }

    fn apply_check_observed(
        &mut self,
        spec_version: &CasesHash,
        fact: &Fact,
        validators: &ValidatorRegistry,
    ) -> Result<(), ReplayError> {
        let Fact::CheckObserved {
            case_id,
            check,
            args,
            ok,
            ..
        } = fact
        else {
            return Ok(());
        };
        let pinned = self.verify_pinned(case_id, spec_version)?;
        let spec = self.spec_for(&pinned)?;
        let check_decl = spec
            .checks()
            .get(check)
            .ok_or_else(|| ReplayError::UnknownCheck {
                check: check.as_str().to_owned(),
                cases_hash: pinned.as_str().to_owned(),
            })?;
        validate_data_map(&check_decl.input_schema, args, spec.schemas(), validators).map_err(
            |err| ReplayError::InvalidCheckArgs {
                case_id: case_id.as_str().to_owned(),
                field: err.field().to_owned(),
                message: err.to_string(),
            },
        )?;
        let args_key = canonical_data_map(args);
        let record = self.case_mut(case_id)?;
        if record.snapshot.phase != CasePhase::Open {
            return Err(ReplayError::CaseNotOpen {
                case_id: case_id.as_str().to_owned(),
                phase: record.snapshot.phase,
            });
        }
        record.observations.insert((check.clone(), args_key), *ok);
        Ok(())
    }

    fn apply_step_taken(
        &mut self,
        spec_version: &CasesHash,
        fact: &Fact,
    ) -> Result<(), ReplayError> {
        let Fact::StepTaken {
            case_id,
            step,
            from,
            to,
            visit,
        } = fact
        else {
            return Ok(());
        };
        let step_move = StepMove {
            step,
            from,
            to,
            visit: *visit,
        };
        let is_final = self.validate_step_transition(spec_version, case_id, &step_move)?;
        let rec_mut = self.case_mut(case_id)?;
        rec_mut.snapshot.state = to.clone();
        rec_mut.snapshot.visit = *visit;
        let count = rec_mut.snapshot.rounds.entry(step.clone()).or_insert(0);
        *count = count.saturating_add(1);
        rec_mut.observations.clear();
        if is_final {
            rec_mut.snapshot.phase = CasePhase::FinalPendingEffects;
        }
        Ok(())
    }

    fn validate_step_transition(
        &self,
        spec_version: &CasesHash,
        case_id: &CaseId,
        step_move: &StepMove<'_>,
    ) -> Result<bool, ReplayError> {
        let pinned = self.verify_pinned(case_id, spec_version)?;
        let record = self
            .cases
            .get(case_id)
            .ok_or_else(|| ReplayError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
        if record.snapshot.phase != CasePhase::Open {
            return Err(ReplayError::CaseNotOpen {
                case_id: case_id.as_str().to_owned(),
                phase: record.snapshot.phase,
            });
        }
        let spec = self.spec_for(&pinned)?;
        let proto = proto_for(spec, &record.snapshot.protocol)?;
        let expected_visit = record
            .snapshot
            .visit
            .checked_add(1)
            .ok_or_else(|| impossible_transition(case_id, step_move))?;
        let step_spec = proto
            .steps
            .iter()
            .find(|s| {
                &s.name == step_move.step && &s.from == step_move.from && &s.to == step_move.to
            })
            .filter(|_| {
                &record.snapshot.state == step_move.from && step_move.visit == expected_visit
            })
            .ok_or_else(|| impossible_transition(case_id, step_move))?;
        if !step_needs_met(&step_spec.needs, record) {
            return Err(ReplayError::UnjustifiedTransition {
                case_id: case_id.as_str().to_owned(),
                step: step_move.step.as_str().to_owned(),
            });
        }
        Ok(proto.is_final(step_move.to))
    }

    fn apply_case_closed(
        &mut self,
        spec_version: &CasesHash,
        case_id: &CaseId,
        state: &StateName,
    ) -> Result<(), ReplayError> {
        let pinned = self.verify_pinned(case_id, spec_version)?;
        let record = self
            .cases
            .get(case_id)
            .ok_or_else(|| ReplayError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
        let spec = self.spec_for(&pinned)?;
        let proto = proto_for(spec, &record.snapshot.protocol)?;
        let valid_phase = matches!(
            record.snapshot.phase,
            CasePhase::FinalPendingEffects | CasePhase::Open
        );
        if !valid_phase || &record.snapshot.state != state || !proto.is_final(state) {
            return Err(ReplayError::InvalidClosure {
                case_id: case_id.as_str().to_owned(),
                state: state.as_str().to_owned(),
            });
        }
        let rec_mut = self.case_mut(case_id)?;
        rec_mut.snapshot.phase = CasePhase::Closed;
        rec_mut.observations.clear();
        Ok(())
    }

    fn apply_case_cancelled(
        &mut self,
        spec_version: &CasesHash,
        case_id: &CaseId,
    ) -> Result<(), ReplayError> {
        let _pinned = self.verify_pinned(case_id, spec_version)?;
        let rec_mut = self.case_mut(case_id)?;
        if matches!(
            rec_mut.snapshot.phase,
            CasePhase::Closed | CasePhase::Cancelled
        ) {
            return Err(ReplayError::CaseAlreadyTerminal {
                case_id: case_id.as_str().to_owned(),
                phase: rec_mut.snapshot.phase,
            });
        }
        rec_mut.snapshot.phase = CasePhase::Cancelled;
        rec_mut.observations.clear();
        Ok(())
    }

    fn spec_for(&self, hash: &CasesHash) -> Result<&CasesSpec, ReplayError> {
        self.artifacts
            .get(hash)
            .ok_or_else(|| ReplayError::UnknownSpecArtifact {
                cases_hash: hash.as_str().to_owned(),
            })
    }

    fn verify_pinned(
        &self,
        case_id: &CaseId,
        entry_version: &CasesHash,
    ) -> Result<CasesHash, ReplayError> {
        let record = self
            .cases
            .get(case_id)
            .ok_or_else(|| ReplayError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
        if &record.snapshot.spec_version != entry_version {
            return Err(ReplayError::PinnedVersionMismatch {
                case_id: case_id.as_str().to_owned(),
                expected: record.snapshot.spec_version.as_str().to_owned(),
                actual: entry_version.as_str().to_owned(),
            });
        }
        Ok(record.snapshot.spec_version.clone())
    }

    fn case_mut(&mut self, case_id: &CaseId) -> Result<&mut CaseRecord, ReplayError> {
        self.cases
            .get_mut(case_id)
            .ok_or_else(|| ReplayError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })
    }

    pub(super) fn matching_cases_for_check(&self, check: &CheckId, args: &DataMap) -> Vec<CaseId> {
        let target_key = canonical_data_map(args);
        let mut out = Vec::new();
        for (case_id, record) in &self.cases {
            if record.snapshot.phase != CasePhase::Open {
                continue;
            }
            let Some(proto) = self.protocol_of(record) else {
                continue;
            };
            if case_listens_for_check(proto, record, check, &target_key) {
                out.push(case_id.clone());
            }
        }
        out
    }

    pub(super) fn next_fireable_step(&self, case_id: &CaseId) -> Option<StepSpec> {
        let record = self.cases.get(case_id)?;
        if record.snapshot.phase != CasePhase::Open {
            return None;
        }
        let proto = self.protocol_of(record)?;
        proto
            .steps
            .iter()
            .find(|s| s.from == record.snapshot.state && step_needs_met(&s.needs, record))
            .cloned()
    }

    pub(super) fn awaited_checks(&self) -> Vec<AwaitedCheck> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for record in self.cases.values() {
            if record.snapshot.phase != CasePhase::Open {
                continue;
            }
            let Some(proto) = self.protocol_of(record) else {
                continue;
            };
            collect_case_awaited_checks(proto, record, &mut seen, &mut out);
        }
        out
    }

    fn protocol_of(&self, record: &CaseRecord) -> Option<&ProtocolSpec> {
        self.artifacts
            .get(&record.snapshot.spec_version)?
            .protocols()
            .get(&record.snapshot.protocol)
    }
}

fn impossible_transition(case_id: &CaseId, step_move: &StepMove<'_>) -> ReplayError {
    ReplayError::ImpossibleTransition {
        case_id: case_id.as_str().to_owned(),
        step: step_move.step.as_str().to_owned(),
        from: step_move.from.as_str().to_owned(),
        to: step_move.to.as_str().to_owned(),
        visit: step_move.visit,
    }
}

fn proto_for<'a>(
    spec: &'a CasesSpec,
    protocol: &ProtocolName,
) -> Result<&'a ProtocolSpec, ReplayError> {
    spec.protocols()
        .get(protocol)
        .ok_or_else(|| ReplayError::UnknownProtocol {
            protocol: protocol.as_str().to_owned(),
            cases_hash: spec.cases_hash().as_str().to_owned(),
        })
}

fn resolve_args(args: &BTreeMap<String, ArgValue>, data: &DataMap) -> Option<DataMap> {
    let mut out = BTreeMap::new();
    for (k, v) in args {
        let resolved = match v {
            ArgValue::Field(field) => data.get(field)?.clone(),
            ArgValue::Literal(val) => val.clone(),
            ArgValue::Answer(_) => return None,
        };
        out.insert(k.clone(), resolved);
    }
    Some(out)
}

fn canonical_data_map(data: &DataMap) -> String {
    let mut obj = Map::new();
    for (k, v) in data {
        obj.insert(k.clone(), v.clone());
    }
    canonicalize_json(&Value::Object(obj)).unwrap_or_default()
}

fn step_needs_met(needs: &[NeedSpec], record: &CaseRecord) -> bool {
    needs.iter().all(|need| need_met(need, record))
}

fn need_met(need: &NeedSpec, record: &CaseRecord) -> bool {
    match need {
        NeedSpec::Check { check, args } => {
            resolve_args(args, &record.snapshot.data).is_some_and(|resolved| {
                let key = (check.clone(), canonical_data_map(&resolved));
                record.observations.get(&key) == Some(&true)
            })
        }
        NeedSpec::Any { of } => of.iter().any(|branch| need_met(branch, record)),
        NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => false,
    }
}

fn case_listens_for_check(
    proto: &ProtocolSpec,
    record: &CaseRecord,
    check: &CheckId,
    target_key: &str,
) -> bool {
    proto
        .steps
        .iter()
        .filter(|s| s.from == record.snapshot.state)
        .any(|s| needs_listen_for(&s.needs, &record.snapshot.data, check, target_key))
}

fn needs_listen_for(needs: &[NeedSpec], data: &DataMap, check: &CheckId, target_key: &str) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::Check { check: c, args } => {
            c == check
                && resolve_args(args, data)
                    .is_some_and(|resolved| canonical_data_map(&resolved) == target_key)
        }
        NeedSpec::Any { of } => needs_listen_for(of, data, check, target_key),
        NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => false,
    })
}

fn collect_case_awaited_checks(
    proto: &ProtocolSpec,
    record: &CaseRecord,
    seen: &mut BTreeSet<(CheckId, String)>,
    out: &mut Vec<AwaitedCheck>,
) {
    for step in proto
        .steps
        .iter()
        .filter(|s| s.from == record.snapshot.state)
    {
        collect_needs_awaited(&step.needs, record, seen, out);
    }
}

fn collect_needs_awaited(
    needs: &[NeedSpec],
    record: &CaseRecord,
    seen: &mut BTreeSet<(CheckId, String)>,
    out: &mut Vec<AwaitedCheck>,
) {
    for need in needs {
        match need {
            NeedSpec::Check { check, args } => {
                push_awaited_check(check, args, record, seen, out);
            }
            NeedSpec::Any { of } => collect_needs_awaited(of, record, seen, out),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn push_awaited_check(
    check: &CheckId,
    args: &BTreeMap<String, ArgValue>,
    record: &CaseRecord,
    seen: &mut BTreeSet<(CheckId, String)>,
    out: &mut Vec<AwaitedCheck>,
) {
    let Some(resolved) = resolve_args(args, &record.snapshot.data) else {
        return;
    };
    let key = (check.clone(), canonical_data_map(&resolved));
    if record.observations.get(&key) != Some(&true) && seen.insert(key) {
        out.push(AwaitedCheck::new(check.clone(), resolved));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedWorld {
    cases: BTreeMap<CaseId, CaseSnapshot>,
    entries: Vec<Entry>,
}

impl ReplayedWorld {
    #[must_use]
    pub const fn cases(&self) -> &BTreeMap<CaseId, CaseSnapshot> {
        &self.cases
    }

    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

pub fn replay_from_store(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
) -> Result<ReplayedWorld, ReplayError> {
    let mut reducer = WorldReducer::new();
    load_replay_artifacts(store, &mut reducer)?;
    let entries = check_and_verify_batches(store.read_all()?)?;
    for entry in &entries {
        reducer.apply_entry(entry, validators)?;
    }
    Ok(ReplayedWorld {
        cases: reducer.snapshots(),
        entries,
    })
}

fn load_replay_artifacts(
    store: &dyn TrailStore,
    reducer: &mut WorldReducer,
) -> Result<(), ReplayError> {
    for raw_artifact in store.read_spec_artifacts()? {
        let checked = raw_artifact.check().map_err(|err| match err {
            TrailError::ArtifactHashMismatch { expected, actual } => {
                ReplayError::ArtifactHashMismatch { expected, actual }
            }
            other @ (TrailError::EmptyId
            | TrailError::InvalidBatchId { .. }
            | TrailError::InvalidSpecVersion { .. }
            | TrailError::InvalidProvenance { .. }
            | TrailError::UnknownFactKind { .. }
            | TrailError::MalformedPayload { .. }
            | TrailError::CaseIdMismatch) => ReplayError::InvalidTrailEntry(other),
        })?;
        let cases_spec =
            CasesSpec::from_canonical_json(checked.canonical_json()).map_err(|errs| {
                ReplayError::InvalidSpecArtifact {
                    cases_hash: checked.cases_hash().as_str().to_owned(),
                    message: errs
                        .into_iter()
                        .map(|p| p.to_string())
                        .collect::<Vec<_>>()
                        .join("; "),
                }
            })?;
        if cases_spec.cases_hash() != checked.cases_hash() {
            return Err(ReplayError::ArtifactHashMismatch {
                expected: checked.cases_hash().as_str().to_owned(),
                actual: cases_spec.cases_hash().as_str().to_owned(),
            });
        }
        reducer.register_artifact(cases_spec);
    }
    Ok(())
}

fn check_and_verify_batches(stored: Vec<StoredEntry>) -> Result<Vec<Entry>, ReplayError> {
    let mut entries = Vec::with_capacity(stored.len());
    let mut last_seq: Option<u64> = None;
    let mut closed_batches: BTreeSet<BatchId> = BTreeSet::new();
    let mut current_batch: Option<BatchId> = None;
    for raw in stored {
        let entry = raw.check()?;
        let seq = entry.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
        if last_seq.is_some_and(|prev| seq <= prev) {
            return Err(ReplayError::InvalidSequence);
        }
        last_seq = Some(seq);
        let batch_id = entry.batch_id().clone();
        if current_batch.as_ref() != Some(&batch_id) {
            if let Some(prev) = current_batch.replace(batch_id.clone()) {
                closed_batches.insert(prev);
            }
            if closed_batches.contains(&batch_id) {
                return Err(ReplayError::SplitBatch {
                    batch_id: batch_id.as_str().to_owned(),
                });
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedCase {
    pub case_id: CaseId,
    pub entries: Vec<Entry>,
}

#[derive(Debug)]
pub struct Engine<S: TrailStore, C: Clock> {
    spec: InstallationSpec,
    store: S,
    clock: C,
    validators: ValidatorRegistry,
    reducer: WorldReducer,
    next_case_num: u64,
    next_batch_num: u64,
    next_fact_num: u64,
}

impl<S: TrailStore, C: Clock> Engine<S, C> {
    pub fn new(
        spec: InstallationSpec,
        mut store: S,
        clock: C,
        validators: ValidatorRegistry,
    ) -> Result<Self, EngineError> {
        let now = clock.now_utc_ms();
        store.put_spec_artifact(
            spec.cases().cases_hash(),
            spec.cases().canonical_cases_json(),
            now,
        )?;
        let mut reducer = WorldReducer::new();
        reducer.register_artifact(spec.cases().clone());
        Ok(Self {
            spec,
            store,
            clock,
            validators,
            reducer,
            next_case_num: 1,
            next_batch_num: 1,
            next_fact_num: 1,
        })
    }

    pub fn replay_from_store(
        store: &dyn TrailStore,
        validators: &ValidatorRegistry,
    ) -> Result<ReplayedWorld, ReplayError> {
        replay_from_store(store, validators)
    }

    #[must_use]
    pub const fn spec(&self) -> &InstallationSpec {
        &self.spec
    }

    #[must_use]
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    pub const fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
    }

    #[must_use]
    pub const fn store(&self) -> &S {
        &self.store
    }

    #[must_use]
    pub fn snapshot(&self, case_id: &CaseId) -> Option<&CaseSnapshot> {
        self.reducer.snapshot(case_id)
    }

    #[must_use]
    pub fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.reducer.snapshots()
    }

    #[must_use]
    pub fn awaited_checks(&self) -> Vec<AwaitedCheck> {
        self.reducer.awaited_checks()
    }

    pub fn open_case(
        &mut self,
        protocol: &ProtocolName,
        data: DataMap,
    ) -> Result<OpenedCase, EngineError> {
        let proto = self.spec.cases().protocols().get(protocol).ok_or_else(|| {
            EngineError::UnknownProtocol {
                protocol: protocol.as_str().to_owned(),
            }
        })?;
        validate_data_map(
            &proto.data_schema,
            &data,
            self.spec.cases().schemas(),
            &self.validators,
        )
        .map_err(|err| map_case_data_err(&err))?;
        let mut staged = self.reducer.clone();
        let mut counters = self.counters();
        let case_id = counters.next_case_id();
        let ctx = BatchCtx::new(
            counters.next_batch_id(),
            self.clock.now_utc_ms(),
            Provenance::engine("open"),
            self.spec.cases().cases_hash().clone(),
        );
        let open_entry = ctx.make_entry(
            counters.next_fact_id(),
            Fact::CaseOpened {
                case_id: case_id.clone(),
                protocol: protocol.clone(),
                parent: None,
                data,
            },
        );
        staged.apply_entry(&open_entry, &self.validators)?;
        let mut batch = vec![open_entry];
        let mut advance = AdvanceState {
            staged: &mut staged,
            counters: &mut counters,
            batch: &mut batch,
        };
        self.advance_case(&mut advance, &case_id, &ctx)?;
        let entries = self.commit_batch(staged, counters, batch)?;
        Ok(OpenedCase { case_id, entries })
    }

    pub fn observe_check(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        hint: Option<&str>,
    ) -> Result<Vec<Entry>, EngineError> {
        let check_decl =
            self.spec
                .cases()
                .checks()
                .get(check)
                .ok_or_else(|| EngineError::UnknownCheck {
                    check: check.as_str().to_owned(),
                })?;
        validate_data_map(
            &check_decl.input_schema,
            args,
            self.spec.cases().schemas(),
            &self.validators,
        )
        .map_err(|err| map_check_args_err(&err))?;
        let matching = self.reducer.matching_cases_for_check(check, args);
        if matching.is_empty() {
            return Ok(Vec::new());
        }
        let mut staged = self.reducer.clone();
        let mut counters = self.counters();
        let ctx = BatchCtx::new(
            counters.next_batch_id(),
            self.clock.now_utc_ms(),
            Provenance::engine("world-event"),
            self.spec.cases().cases_hash().clone(),
        );
        let mut batch = Vec::new();
        for case_id in matching {
            let obs_entry = ctx.make_entry(
                counters.next_fact_id(),
                Fact::CheckObserved {
                    case_id: case_id.clone(),
                    check: check.clone(),
                    args: args.clone(),
                    ok: outcome.is_ok(),
                    hint: hint.map(ToOwned::to_owned),
                },
            );
            staged.apply_entry(&obs_entry, &self.validators)?;
            batch.push(obs_entry);
            let mut advance = AdvanceState {
                staged: &mut staged,
                counters: &mut counters,
                batch: &mut batch,
            };
            self.advance_case(&mut advance, &case_id, &ctx)?;
        }
        self.commit_batch(staged, counters, batch)
    }

    pub fn cancel_case(
        &mut self,
        case_id: &CaseId,
        reason: String,
    ) -> Result<Vec<Entry>, EngineError> {
        let snapshot = self
            .reducer
            .snapshot(case_id)
            .ok_or_else(|| EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
        if matches!(snapshot.phase(), CasePhase::Closed | CasePhase::Cancelled) {
            return Err(EngineError::CaseAlreadyTerminal {
                case_id: case_id.as_str().to_owned(),
                phase: snapshot.phase(),
            });
        }
        let mut staged = self.reducer.clone();
        let mut counters = self.counters();
        let ctx = BatchCtx::new(
            counters.next_batch_id(),
            self.clock.now_utc_ms(),
            Provenance::engine("cancel"),
            self.spec.cases().cases_hash().clone(),
        );
        let entry = ctx.make_entry(
            counters.next_fact_id(),
            Fact::CaseCancelled {
                case_id: case_id.clone(),
                reason,
            },
        );
        staged.apply_entry(&entry, &self.validators)?;
        self.commit_batch(staged, counters, vec![entry])
    }

    fn advance_case(
        &self,
        state: &mut AdvanceState<'_>,
        case_id: &CaseId,
        ctx: &BatchCtx,
    ) -> Result<(), EngineError> {
        while let Some(step) = state.staged.next_fireable_step(case_id) {
            let next_visit = state
                .staged
                .snapshot(case_id)
                .map_or(1, |s| s.visit().saturating_add(1));
            let step_entry = ctx.make_entry(
                state.counters.next_fact_id(),
                Fact::StepTaken {
                    case_id: case_id.clone(),
                    step: step.name,
                    from: step.from,
                    to: step.to.clone(),
                    visit: next_visit,
                },
            );
            state.staged.apply_entry(&step_entry, &self.validators)?;
            state.batch.push(step_entry);
            if state
                .staged
                .snapshot(case_id)
                .is_some_and(|s| s.phase() == CasePhase::FinalPendingEffects)
            {
                let close_entry = ctx.make_entry(
                    state.counters.next_fact_id(),
                    Fact::CaseClosed {
                        case_id: case_id.clone(),
                        state: step.to,
                    },
                );
                state.staged.apply_entry(&close_entry, &self.validators)?;
                state.batch.push(close_entry);
                break;
            }
        }
        Ok(())
    }

    fn commit_batch(
        &mut self,
        staged: WorldReducer,
        counters: Counters,
        batch: Vec<Entry>,
    ) -> Result<Vec<Entry>, EngineError> {
        let seqs = self.store.append_batch(&batch)?;
        self.reducer = staged;
        self.next_case_num = counters.case;
        self.next_batch_num = counters.batch;
        self.next_fact_num = counters.fact;
        Ok(batch
            .into_iter()
            .zip(seqs)
            .map(|(entry, seq)| entry.with_seq(seq))
            .collect())
    }

    const fn counters(&self) -> Counters {
        Counters {
            case: self.next_case_num,
            batch: self.next_batch_num,
            fact: self.next_fact_num,
        }
    }
}

struct AdvanceState<'a> {
    staged: &'a mut WorldReducer,
    counters: &'a mut Counters,
    batch: &'a mut Vec<Entry>,
}

struct BatchCtx {
    batch_id: BatchId,
    now: TimestampMs,
    provenance: Provenance,
    spec_version: CasesHash,
}

impl BatchCtx {
    const fn new(
        batch_id: BatchId,
        now: TimestampMs,
        provenance: Provenance,
        spec_version: CasesHash,
    ) -> Self {
        Self {
            batch_id,
            now,
            provenance,
            spec_version,
        }
    }

    fn make_entry(&self, id: FactId, fact: Fact) -> Entry {
        Entry::new(EntryParts {
            seq: None,
            batch_id: self.batch_id.clone(),
            id,
            at: self.now,
            spec_version: self.spec_version.clone(),
            provenance: self.provenance.clone(),
            fact,
        })
    }
}

#[derive(Clone, Copy)]
struct Counters {
    case: u64,
    batch: u64,
    fact: u64,
}

impl Counters {
    fn next_case_id(&mut self) -> CaseId {
        let id = CaseId::from_counter(self.case);
        self.case = self.case.saturating_add(1);
        id
    }

    fn next_batch_id(&mut self) -> BatchId {
        let id = BatchId::from_counter(self.batch);
        self.batch = self.batch.saturating_add(1);
        id
    }

    fn next_fact_id(&mut self) -> FactId {
        let id = FactId::from_counter(self.fact);
        self.fact = self.fact.saturating_add(1);
        id
    }
}

fn map_case_data_err(err: &ValueError) -> EngineError {
    EngineError::InvalidCaseData {
        field: err.field().to_owned(),
        message: err.to_string(),
    }
}

fn map_check_args_err(err: &ValueError) -> EngineError {
    EngineError::InvalidCheckArgs {
        field: err.field().to_owned(),
        message: err.to_string(),
    }
}
