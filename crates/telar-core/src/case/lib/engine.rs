use super::effects::{OpenDataProblem, admit_external_open_data};
use super::{
    AwaitedCheck, CasePhase, CaseSnapshot, CaseTable, CheckArgProblem, CheckOutcome, ReplayError,
    WorldReducer, apply_entry_to_table, canonical_data_map, case_listens_for_check,
    find_enabled_step, validate_check_observation,
};
use crate::protocol::{
    CaseId, CheckId, DataMap, InstallationSpec, NonEmptyString, ProtocolName, StateName,
    ValidatorRegistry,
};
use crate::trail::{
    BatchId, Entry, ExtensionObservation, Fact, FactId, OpenOrigin, Provenance, StepIndex,
    StoreError, TrailStore,
};
use crate::world::{Clock, TimestampMs};
use core::slice;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    #[error("trail store error: {0}")]
    Store(#[from] StoreError),
    #[error("replay error: {0}")]
    Replay(#[from] ReplayError),
    #[error("unknown protocol: {protocol}")]
    UnknownProtocol { protocol: String },
    #[error("invalid case data: {message}")]
    InvalidCaseData { message: String },
    #[error("unknown check: {check}")]
    UnknownCheck { check: String },
    #[error("invalid check args for {check}: {message}")]
    InvalidCheckArgs { check: String, message: String },
    #[error("unknown case: {case_id}")]
    UnknownCase { case_id: String },
    #[error("invalid cancel on {case_id}: {reason}")]
    InvalidCancel { case_id: String, reason: String },
    #[error("step loop limit exceeded on {case_id}")]
    StepLoopLimit { case_id: String },
}

impl EngineError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Store(_) => "STORE_ERROR",
            Self::Replay(_) => "REPLAY_ERROR",
            Self::UnknownProtocol { .. } => "UNKNOWN_PROTOCOL",
            Self::InvalidCaseData { .. } => "INVALID_CASE_DATA",
            Self::UnknownCheck { .. } => "UNKNOWN_CHECK",
            Self::InvalidCheckArgs { .. } => "INVALID_CHECK_ARGS",
            Self::UnknownCase { .. } => "UNKNOWN_CASE",
            Self::InvalidCancel { .. } => "INVALID_CANCEL",
            Self::StepLoopLimit { .. } => "STEP_LOOP_LIMIT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedCase {
    pub case_id: CaseId,
    pub entries: Vec<Entry>,
}

struct StagedBatch {
    batch_id: BatchId,
    at: TimestampMs,
    next_fact: u64,
    table: CaseTable,
    entries: Vec<Entry>,
}

struct NextStep {
    case_id: CaseId,
    fact: Fact,
    close_state: Option<StateName>,
}

#[derive(Debug)]
pub struct Engine<S: TrailStore, C: Clock> {
    spec: InstallationSpec,
    store: S,
    clock: C,
    validators: ValidatorRegistry,
    reducer: WorldReducer,
    next_case: u64,
    next_batch: u64,
    next_fact: u64,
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
            next_case: 1,
            next_batch: 1,
            next_fact: 1,
        })
    }

    #[must_use]
    pub const fn store(&self) -> &S {
        &self.store
    }

    #[must_use]
    pub const fn validators(&self) -> &ValidatorRegistry {
        &self.validators
    }

    #[must_use]
    pub fn into_validators(self) -> ValidatorRegistry {
        self.validators
    }

    #[must_use]
    pub const fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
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

    #[must_use]
    pub const fn extension_observations(&self) -> &BTreeMap<StepIndex, ExtensionObservation> {
        self.reducer.extension_observations()
    }

    pub fn record_extension_observation(
        &mut self,
        observation: ExtensionObservation,
        provenance_ref: Option<String>,
    ) -> Result<Entry, EngineError> {
        let provenance = Provenance::new("engine", provenance_ref, "extension-observed")
            .map_err(ReplayError::InvalidTrailEntry)?;
        let spec_hash = self.spec.cases().cases_hash();
        self.reducer
            .check_extension_observation(spec_hash, &observation)?;
        let entry = Entry::from_engine(
            (
                BatchId::from_counter(self.next_batch),
                FactId::from_counter(self.next_fact),
            ),
            self.clock.now_utc_ms(),
            spec_hash.clone(),
            provenance,
            Fact::ExtensionObserved(observation.clone()),
        );
        let seq = self
            .store
            .append_batch(slice::from_ref(&entry))?
            .into_iter()
            .next()
            .ok_or_else(|| {
                EngineError::Store(StoreError::Backend {
                    message: String::from("extension observation commit returned no entry"),
                })
            })?;
        self.reducer
            .apply_extension_observation(spec_hash, observation)?;
        self.next_batch = self.next_batch.saturating_add(1);
        self.next_fact = self.next_fact.saturating_add(1);
        Ok(entry.with_seq(seq))
    }

    pub fn open_case(
        &mut self,
        protocol: &ProtocolName,
        data: DataMap,
    ) -> Result<OpenedCase, EngineError> {
        let Some(proto) = self.spec.cases().protocols().get(protocol) else {
            return Err(EngineError::UnknownProtocol {
                protocol: protocol.as_str().to_owned(),
            });
        };
        let admitted = admit_external_open_data(proto, data, self.spec.cases(), &self.validators)
            .map_err(|err| match err {
                OpenDataProblem::ForbiddenField(f) => EngineError::InvalidCaseData {
                    message: format!("forbidden initial field {f:?}"),
                },
                OpenDataProblem::InvalidData(message) => EngineError::InvalidCaseData { message },
            })?
            .into_inner();
        let case_id = CaseId::from_counter(self.next_case);
        let mut staged = self.begin_batch();
        let fact = Fact::CaseOpened {
            case_id: case_id.clone(),
            protocol: protocol.clone(),
            parent: None,
            for_role: None,
            scope: None,
            origin: OpenOrigin::External,
            data: admitted,
        };
        if let Err(err) = self.stage(&mut staged, "open", fact) {
            return Err(if let ReplayError::InvalidCaseData { message, .. } = err {
                EngineError::InvalidCaseData { message }
            } else {
                EngineError::Replay(err)
            });
        }
        self.advance_ready_steps(&mut staged)?;
        let entries = self.commit_batch(staged)?;
        self.next_case = self.next_case.saturating_add(1);
        Ok(OpenedCase { case_id, entries })
    }

    pub fn observe_check(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        hint: Option<&str>,
    ) -> Result<Vec<Entry>, EngineError> {
        validate_check_observation(self.spec.cases(), check, args, &self.validators).map_err(
            |err| match err {
                CheckArgProblem::UnknownCheck => EngineError::UnknownCheck {
                    check: check.as_str().to_owned(),
                },
                CheckArgProblem::InvalidArgs(message) => EngineError::InvalidCheckArgs {
                    check: check.as_str().to_owned(),
                    message,
                },
            },
        )?;
        let target_key = canonical_data_map(args);
        let matching_cases = self.find_listening_cases(check, &target_key);
        if matching_cases.is_empty() {
            return Ok(Vec::new());
        }
        let mut staged = self.begin_batch();
        for case_id in matching_cases {
            let fact = Fact::CheckObserved {
                case_id,
                check: check.clone(),
                args: args.clone(),
                ok: outcome.is_ok(),
                hint: hint.map(ToOwned::to_owned),
            };
            self.stage(&mut staged, "world-event:check", fact)?;
        }
        self.advance_ready_steps(&mut staged)?;
        self.commit_batch(staged)
    }

    pub fn cancel_case(
        &mut self,
        case_id: &CaseId,
        reason: String,
    ) -> Result<Vec<Entry>, EngineError> {
        let Ok(reason) = NonEmptyString::new(reason) else {
            return Err(EngineError::InvalidCancel {
                case_id: case_id.as_str().to_owned(),
                reason: String::from("cancel reason must not be empty"),
            });
        };
        if !self.reducer.table().cases.contains_key(case_id) {
            return Err(EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            });
        }
        let mut staged = self.begin_batch();
        let fact = Fact::CaseCancelled {
            case_id: case_id.clone(),
            reason,
        };
        if let Err(err) = self.stage(&mut staged, "cancel", fact) {
            return Err(
                if let ReplayError::InvalidCancel { case_id, reason } = err {
                    EngineError::InvalidCancel { case_id, reason }
                } else {
                    EngineError::Replay(err)
                },
            );
        }
        self.commit_batch(staged)
    }

    fn begin_batch(&self) -> StagedBatch {
        StagedBatch {
            batch_id: BatchId::from_counter(self.next_batch),
            at: self.clock.now_utc_ms(),
            next_fact: self.next_fact,
            table: self.reducer.table().clone(),
            entries: Vec::new(),
        }
    }

    fn find_listening_cases(&self, check: &CheckId, target_key: &str) -> Vec<CaseId> {
        let mut ids = Vec::new();
        for (id, rec) in &self.reducer.table().cases {
            if rec.snapshot.phase() != CasePhase::Open {
                continue;
            }
            if let Some(proto) = self
                .reducer
                .artifacts()
                .get(rec.snapshot.spec_version())
                .and_then(|spec| spec.protocols().get(rec.snapshot.protocol()))
                && case_listens_for_check(proto, rec, check, target_key)
            {
                ids.push(id.clone());
            }
        }
        ids
    }

    fn advance_ready_steps(&self, staged: &mut StagedBatch) -> Result<(), EngineError> {
        let mut iterations = 0_usize;
        while let Some(next) = self.find_next_step(&staged.table) {
            iterations = iterations.saturating_add(1);
            if iterations > 1_024 {
                return Err(EngineError::StepLoopLimit {
                    case_id: next.case_id.as_str().to_owned(),
                });
            }
            self.stage(staged, "step", next.fact)?;
            if let Some(state) = next.close_state {
                let close = Fact::CaseClosed {
                    case_id: next.case_id,
                    state,
                };
                self.stage(staged, "close", close)?;
            }
        }
        Ok(())
    }

    fn find_next_step(&self, table: &CaseTable) -> Option<NextStep> {
        for (case_id, rec) in &table.cases {
            let Some((proto, step)) = find_enabled_step(self.reducer.artifacts(), table, case_id)
            else {
                continue;
            };
            return Some(NextStep {
                case_id: case_id.clone(),
                close_state: proto.is_final(&step.to).then(|| step.to.clone()),
                fact: Fact::StepTaken {
                    case_id: case_id.clone(),
                    step: step.name.clone(),
                    from: step.from.clone(),
                    to: step.to.clone(),
                    visit: rec.snapshot.visit(),
                },
            });
        }
        None
    }

    fn stage(&self, staged: &mut StagedBatch, method: &str, fact: Fact) -> Result<(), ReplayError> {
        let id = FactId::from_counter(staged.next_fact);
        staged.next_fact = staged.next_fact.saturating_add(1);
        let entry = Entry::from_engine(
            (staged.batch_id.clone(), id),
            staged.at,
            self.spec.cases().cases_hash().clone(),
            Provenance::engine(method),
            fact,
        );
        apply_entry_to_table(
            self.reducer.artifacts(),
            &mut staged.table,
            &entry,
            &self.validators,
        )?;
        staged.entries.push(entry);
        Ok(())
    }

    fn commit_batch(&mut self, staged: StagedBatch) -> Result<Vec<Entry>, EngineError> {
        let seqs = self.store.append_batch(&staged.entries)?;
        let committed = staged
            .entries
            .into_iter()
            .zip(seqs)
            .map(|(entry, seq)| entry.with_seq(seq))
            .collect();
        self.reducer.replace_table(staged.table);
        self.next_batch = self.next_batch.saturating_add(1);
        self.next_fact = staged.next_fact;
        Ok(committed)
    }
}
