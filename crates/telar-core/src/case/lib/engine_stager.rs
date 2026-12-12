use super::computed::{
    BatchEvaluator, CaseSeams, Decision, LiveEvaluator, Memo, RecordedPlugins, Selector,
    select_step,
};
use super::delivery::build_message_send_input;
use super::effects::{ChildOpenPolicy, PendingEffect};
use super::engine_errors::EngineError;
use super::needs::{PeerEval, case_slot_sort_key};
use super::reducer::has_open_children;
use super::rule_version::{Marker, RuleVersion};
use super::table_apply::{
    apply_entry_to_table, case_awaits_invalid_advisory, case_listens_for_check,
    validate_check_observation, verify_table_batch_complete,
};
use super::{CasePhase, CaseTable, CheckArgProblem, ReadScope};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, FactId, JsonInteger, NamespacedName,
    NonEmptyString, ProtocolName, ProtocolSpec, RoleName, StateName, ValidatorRegistry,
    validate_data_map,
};
use crate::seat::{Principal, SeatKey};
use crate::trail::{
    BatchId, CheckMethod, ChildEndOutcome, Entry, Evidence, ExtensionObservation, ExtensionPoint,
    Fact, InputDigest, MessageDelivery, MessageOrigin, OpenOrigin, Provenance, StepIndex,
    WaitClearCause,
};
use crate::world::{CheckEvaluator, SendGate, SendInput, SendVerdict, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct StagedBatch {
    pub batch_id: BatchId,
    pub at: TimestampMs,
    pub next_case: u64,
    pub next_fact: u64,
    pub next_hook_step: u64,
    pub table: CaseTable,
    pub entries: Vec<Entry>,
    pub memo: Memo,
    pub rule_version: RuleVersion,
}

struct NextStep {
    case_id: CaseId,
    observed: Vec<Fact>,
    fact: Fact,
    close_state: Option<StateName>,
}

pub(super) struct HookGate {
    pub(super) hook: NamespacedName,
    pub(super) gate: Box<dyn SendGate>,
}

pub(super) fn pair_send_gate(
    cases: &CasesSpec,
    gate: Option<Box<dyn SendGate>>,
) -> Result<Option<HookGate>, EngineError> {
    match (cases.hooks().send.clone(), gate) {
        (Some(hook), Some(gate)) => Ok(Some(HookGate { hook, gate })),
        (None, None) => Ok(None),
        (Some(hook), None) => Err(EngineError::SendGateRequired {
            hook: hook.to_string(),
        }),
        (None, Some(_)) => Err(EngineError::SendGateUndeclared),
    }
}

pub(super) struct WorldCheck<'a> {
    pub(super) check: &'a CheckId,
    pub(super) args: &'a DataMap,
    pub(super) ok: bool,
    pub(super) hint: Option<&'a str>,
    pub(super) evidence: Option<&'a Evidence>,
    pub(super) method: CheckMethod,
}

fn validate_observed_check(
    spec: &CasesSpec,
    check: &CheckId,
    args: &DataMap,
    validators: &ValidatorRegistry,
) -> Result<(), EngineError> {
    if matches!(
        spec.checks().get(check).map(|decl| &decl.kind),
        Some(CheckKind::Computed(_))
    ) {
        return Err(EngineError::ComputedCheckNotObservable {
            check: check.as_str().to_owned(),
        });
    }
    validate_check_observation(spec, check, args, validators).map_err(|err| match err {
        CheckArgProblem::UnknownCheck => EngineError::UnknownCheck {
            check: check.as_str().to_owned(),
        },
        CheckArgProblem::InvalidArgs(message) => EngineError::InvalidCheckArgs {
            check: check.as_str().to_owned(),
            message,
        },
    })
}

fn is_invalid_advisory_check(
    spec: &CasesSpec,
    check: &CheckId,
    args: &DataMap,
    validators: &ValidatorRegistry,
) -> bool {
    spec.checks()
        .get(check)
        .filter(|d| d.advisory && d.kind == CheckKind::Observed)
        .is_some_and(|decl| {
            !validate_data_map(&decl.input_schema, args, spec.schemas(), validators).is_empty()
        })
}

pub(super) fn check_recipients(
    (cases, validators): (&CasesSpec, &ValidatorRegistry),
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (check, args): (&CheckId, &DataMap),
) -> Result<Vec<CaseId>, EngineError> {
    let mut recipients = Vec::new();
    for (id, rec) in &table.cases {
        if rec.snapshot.phase() != CasePhase::Open {
            continue;
        }
        let Some(spec) = artifacts.get(rec.snapshot.spec_version()) else {
            continue;
        };
        if spec
            .protocols()
            .get(rec.snapshot.protocol())
            .is_some_and(|proto| case_listens_for_check(proto, rec, check, args))
        {
            if is_invalid_advisory_check(spec, check, args, validators) {
                continue;
            }
            validate_observed_check(spec, check, args, validators)?;
            recipients.push(id.clone());
        }
    }
    if recipients.is_empty() {
        validate_observed_check(cases, check, args, validators)?;
    }
    Ok(recipients)
}

pub(super) fn invalid_advisory_recipients(
    validators: &ValidatorRegistry,
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (check, args): (&CheckId, &DataMap),
) -> Vec<CaseId> {
    let mut recipients = Vec::new();
    for (id, rec) in &table.cases {
        if rec.snapshot.phase() != CasePhase::Open {
            continue;
        }
        let Some(spec) = artifacts.get(rec.snapshot.spec_version()) else {
            continue;
        };
        if !is_invalid_advisory_check(spec, check, args, validators) {
            continue;
        }
        if spec
            .protocols()
            .get(rec.snapshot.protocol())
            .is_some_and(|proto| case_awaits_invalid_advisory(proto, rec, check, args))
        {
            recipients.push(id.clone());
        }
    }
    recipients
}

pub(super) enum StagerEval<'a> {
    Live(&'a mut dyn CheckEvaluator),
    Recorded(&'a mut dyn CheckEvaluator),
}

pub(super) struct Stager<'a> {
    pub(super) cases: &'a CasesSpec,
    pub(super) artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    pub(super) validators: &'a ValidatorRegistry,
    pub(super) evaluators: StagerEval<'a>,
    pub(super) gate: Option<&'a mut HookGate>,
}

impl<'a> Stager<'a> {
    pub(super) fn stage_cascading_cancel(
        &mut self,
        staged: &mut StagedBatch,
        root: &CaseId,
        reason: &NonEmptyString,
    ) -> Result<(), EngineError> {
        let order = collect_cancel_order(&staged.table, root);
        for cid in order {
            let meta = staged
                .table
                .cases
                .get(&cid)
                .map(|r| (r.snapshot.parent().cloned(), r.snapshot.protocol().clone()));
            self.stage(
                staged,
                "cancel",
                Fact::CaseCancelled {
                    case_id: cid.clone(),
                    reason: reason.clone(),
                },
            )?;
            if let Some((Some(pid), protocol)) = meta {
                self.stage(
                    staged,
                    "child-ended",
                    Fact::ChildEnded {
                        parent_case_id: pid,
                        child_case_id: cid,
                        protocol,
                        outcome: ChildEndOutcome::Cancelled,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn drain_pending_effects(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        while let Some(effect) = staged.table.pending_effects.front().cloned() {
            let effect_cases = match &effect {
                PendingEffect::OpenChild { spec_version, .. }
                | PendingEffect::OpenForMiss { spec_version, .. } => {
                    self.artifacts.get(spec_version).unwrap_or(self.cases)
                }
                PendingEffect::RecordData { .. }
                | PendingEffect::EmitMessage { .. }
                | PendingEffect::MissOpenRefused { .. }
                | PendingEffect::CallAction { .. }
                | PendingEffect::CancelChild { .. }
                | PendingEffect::CancelChildEnded { .. } => staged
                    .table
                    .cases
                    .get(effect.owner_case_id())
                    .and_then(|rec| self.artifacts.get(rec.snapshot.spec_version()))
                    .unwrap_or(self.cases),
            };
            let (method, fact) = pending_effect_to_fact(effect, staged, effect_cases);
            self.stage(staged, method, fact)?;
        }
        Ok(())
    }

    pub(super) fn drain_pending_wait_clears(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        let clears: Vec<(CaseId, WaitClearCause)> = staged
            .table
            .pending_wait_clears
            .iter()
            .map(|(cid, cause)| (cid.clone(), *cause))
            .collect();
        for (case_id, cause) in clears {
            if staged.table.pending_wait_clears.get(&case_id) == Some(&cause) {
                self.stage(
                    staged,
                    "wait-clear",
                    Fact::CaseWaitCleared { case_id, cause },
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn close_case_and_notify(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
        state: StateName,
    ) -> Result<(), EngineError> {
        let meta = staged.table.cases.get(case_id).map(|r| {
            (
                r.snapshot.parent().cloned(),
                r.snapshot.protocol().clone(),
                has_open_children(&staged.table, r),
            )
        });
        if meta.as_ref().is_some_and(|m| m.2) {
            return Err(EngineError::OpenChildrenRemain {
                case_id: case_id.as_str().to_owned(),
                guide: None,
            });
        }
        self.stage(
            staged,
            "close",
            Fact::CaseClosed {
                case_id: case_id.clone(),
                state,
            },
        )?;
        if let Some((Some(pid), protocol, _)) = meta {
            self.stage(
                staged,
                "child-ended",
                Fact::ChildEnded {
                    parent_case_id: pid,
                    child_case_id: case_id.clone(),
                    protocol,
                    outcome: ChildEndOutcome::Closed,
                },
            )?;
        }
        Ok(())
    }

    fn advance_ready_steps(&mut self, staged: &mut StagedBatch) -> Result<(), EngineError> {
        self.drain_pending_wait_clears(staged)?;
        let mut iterations = 0_usize;
        while let Some(next) = self.find_next_step(staged)? {
            iterations = iterations.saturating_add(1);
            if iterations > 1_024 {
                return Err(EngineError::StepLoopLimit {
                    case_id: next.case_id.as_str().to_owned(),
                });
            }
            for fact in next.observed {
                self.stage(staged, "computed-check", fact)?;
            }
            self.stage(staged, "step", next.fact)?;
            self.drain_pending_effects(staged)?;
            self.drain_pending_wait_clears(staged)?;
            if let Some(state) = next.close_state {
                self.close_case_and_notify(staged, &next.case_id, state)?;
                self.drain_pending_wait_clears(staged)?;
            }
        }
        Ok(())
    }

    fn find_next_step(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<Option<NextStep>, EngineError> {
        let mut ids: Vec<CaseId> = staged.table.batch_touched.iter().cloned().collect();
        let artifacts = self.artifacts;
        let cases = &staged.table.cases;
        ids.sort_by(|a, b| {
            let ka = cases.get(a).map_or((1, usize::MAX, false, 0, a), |rec| {
                case_slot_sort_key((artifacts, &staged.table), rec)
            });
            let kb = cases.get(b).map_or((1, usize::MAX, false, 0, b), |rec| {
                case_slot_sort_key((artifacts, &staged.table), rec)
            });
            ka.cmp(&kb)
        });
        for case_id in &ids {
            if let Some(next) = self.next_step_for(staged, case_id)? {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    fn decide(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
    ) -> Result<Option<Decided<'a>>, EngineError> {
        let artifacts = self.artifacts;
        let Some(rec) = staged.table.cases.get(case_id) else {
            return Ok(None);
        };
        let snap = &rec.snapshot;
        let Some(spec) = artifacts.get(snap.spec_version()) else {
            return Ok(None);
        };
        let Some(proto) = spec.protocols().get(snap.protocol()) else {
            return Ok(None);
        };
        let table = &staged.table;
        let decision = self.with_selector(&mut staged.memo, |sel| {
            select_step(artifacts, table, (spec, proto), case_id, sel)
        })?;
        Ok(Some((proto, snap.visit_int(), decision)))
    }

    fn next_step_for(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
    ) -> Result<Option<NextStep>, EngineError> {
        let Some((proto, visit, decision)) = self.decide(staged, case_id)? else {
            return Ok(None);
        };
        Ok(decision.step.map(|step| NextStep {
            case_id: case_id.clone(),
            observed: decision.facts,
            close_state: proto.is_final(&step.to).then(|| step.to.clone()),
            fact: Fact::StepTaken {
                case_id: case_id.clone(),
                step: step.name.clone(),
                from: step.from.clone(),
                to: step.to.clone(),
                visit,
            },
        }))
    }

    fn stage_stays(&mut self, staged: &mut StagedBatch) -> Result<(), EngineError> {
        let ids: Vec<CaseId> = staged.table.batch_touched.iter().cloned().collect();
        for case_id in &ids {
            let stay = match self.decide(staged, case_id)? {
                Some((_, _, decision)) if decision.step.is_none() => decision.facts,
                _ => Vec::new(),
            };
            for fact in stay {
                self.stage(staged, "computed-check", fact)?;
            }
        }
        Ok(())
    }

    pub(super) fn peer_eval(&mut self) -> PeerEval<'_> {
        match &mut self.evaluators {
            StagerEval::Live(inner) | StagerEval::Recorded(inner) => {
                PeerEval::Check(self.validators, &mut **inner)
            }
        }
    }

    pub(super) fn with_selector<R>(
        &mut self,
        memo: &mut Memo,
        f: impl FnOnce(&mut Selector<'_>) -> R,
    ) -> R {
        match &mut self.evaluators {
            StagerEval::Live(inner) => {
                let mut live = LiveEvaluator(&mut **inner);
                let mut batch = BatchEvaluator::new(&mut live, memo);
                f(&mut Selector {
                    validators: self.validators,
                    evaluators: &mut batch,
                })
            }
            StagerEval::Recorded(inner) => {
                let mut recorded = RecordedPlugins(&mut **inner);
                let mut batch = BatchEvaluator::new(&mut recorded, memo);
                f(&mut Selector {
                    validators: self.validators,
                    evaluators: &mut batch,
                })
            }
        }
    }

    pub(super) fn stage_cascade_and_deliveries(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        self.advance_ready_steps(staged)?;
        self.drain_pending_wait_clears(staged)?;
        self.stage_stays(staged)?;
        self.drain_pending_deliveries(staged)?;
        let artifacts = self.artifacts;
        self.with_recorded(&mut staged.memo, |seams| {
            verify_table_batch_complete(artifacts, &mut staged.table, &staged.batch_id, seams)
        })?;
        Ok(())
    }

    pub(super) fn with_recorded<R>(
        &mut self,
        memo: &mut Memo,
        f: impl FnOnce(CaseSeams<'_>) -> R,
    ) -> R {
        let inner = match &mut self.evaluators {
            StagerEval::Live(e) | StagerEval::Recorded(e) => &mut **e,
        };
        let mut plugins = RecordedPlugins(inner);
        f((
            self.validators,
            &mut BatchEvaluator::new(&mut plugins, memo),
        ))
    }

    pub(super) fn stage(
        &mut self,
        staged: &mut StagedBatch,
        method: &str,
        fact: Fact,
    ) -> Result<(), EngineError> {
        self.stage_with(staged, Provenance::engine(method), fact)
    }

    pub(super) fn stage_world_check(
        &mut self,
        staged: &mut StagedBatch,
        recipients: Vec<CaseId>,
        observed: &WorldCheck<'_>,
    ) -> Result<(), EngineError> {
        recipients.into_iter().try_for_each(|case_id| {
            let fact = Fact::CheckObserved {
                case_id,
                check: observed.check.clone(),
                args: observed.args.clone(),
                ok: observed.ok,
                hint: observed.hint.map(ToOwned::to_owned),
                evidence: observed.evidence.cloned(),
                method: observed.method.clone(),
            };
            self.stage(staged, "world-event:check", fact)
        })
    }

    fn open_spec_version(&self, staged: &StagedBatch, origin: &OpenOrigin) -> CasesHash {
        match origin {
            OpenOrigin::External | OpenOrigin::Source(_) => self.cases.cases_hash().clone(),
            OpenOrigin::ChildEffect { parent_case_id, .. } => {
                if let Some(PendingEffect::OpenChild { spec_version, .. }) =
                    staged.table.pending_effects.front()
                {
                    return spec_version.clone();
                }
                staged.table.cases.get(parent_case_id).map_or_else(
                    || self.cases.cases_hash().clone(),
                    |rec| rec.snapshot.spec_version().clone(),
                )
            }
            OpenOrigin::AckMissed { message, .. } => {
                if let Some(PendingEffect::OpenForMiss { spec_version, .. }) =
                    staged.table.pending_effects.front()
                {
                    return spec_version.clone();
                }
                staged
                    .table
                    .cases
                    .values()
                    .find(|rec| rec.messages.iter().any(|m| &m.fact_id == message))
                    .map_or_else(
                        || self.cases.cases_hash().clone(),
                        |rec| rec.snapshot.spec_version().clone(),
                    )
            }
        }
    }

    fn entry_spec_version(&self, staged: &StagedBatch, fact: &Fact) -> CasesHash {
        if let Fact::CaseMoved { to, .. } = fact {
            return to.clone();
        }
        if let Fact::CaseOpened { origin, .. } = fact {
            return self.open_spec_version(staged, origin);
        }
        if let Fact::SeatBound { binding, .. } = fact {
            return match binding {
                SeatKey::Case { case_id } => staged.table.cases.get(case_id).map_or_else(
                    || self.cases.cases_hash().clone(),
                    |rec| rec.snapshot.spec_version().clone(),
                ),
                SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => {
                    self.cases.cases_hash().clone()
                }
            };
        }
        fact.case_id()
            .and_then(|cid| staged.table.cases.get(cid))
            .map_or_else(
                || self.cases.cases_hash().clone(),
                |rec| rec.snapshot.spec_version().clone(),
            )
    }

    pub(super) fn entry_for(
        &self,
        staged: &mut StagedBatch,
        provenance: Provenance,
        fact: Fact,
    ) -> Entry {
        let id = FactId::from_counter(staged.next_fact);
        staged.next_fact = staged.next_fact.saturating_add(1);
        let spec_version = self.entry_spec_version(staged, &fact);
        Entry::from_engine(
            (staged.batch_id.clone(), id),
            staged.at,
            spec_version,
            provenance,
            fact,
        )
    }

    pub(super) fn stage_with(
        &mut self,
        staged: &mut StagedBatch,
        provenance: Provenance,
        fact: Fact,
    ) -> Result<(), EngineError> {
        let entry = self.entry_for(staged, provenance, fact);
        let artifacts = self.artifacts;
        let policy = ChildOpenPolicy {
            adopted: Some(self.cases),
            rule_version: staged.rule_version,
        };
        self.with_recorded(&mut staged.memo, |seams| {
            apply_entry_to_table(artifacts, &mut staged.table, &entry, seams, policy)
        })
        .map_err(EngineError::from_staged)?;
        staged.entries.push(entry);
        Ok(())
    }

    fn decide_and_stage_hook(
        &mut self,
        staged: &mut StagedBatch,
        input: &SendInput,
    ) -> Result<SendVerdict, EngineError> {
        let Some(HookGate { hook, gate }) = self.gate.as_deref_mut() else {
            return Ok(SendVerdict::Allow);
        };
        let send_hook = hook.clone();
        let principal = Principal::Seat(input.seat.id.clone());
        let read = ReadScope::new(&staged.table, self.artifacts, &principal);
        let verdict = gate.decide(input, &read).map_err(EngineError::Gate)?;
        let digest = InputDigest::from_hook_args(&input.to_hook_args()).map_err(|err| {
            EngineError::SendGate {
                message: err.to_string(),
            }
        })?;
        let step_index =
            StepIndex::new(staged.next_hook_step).ok_or_else(|| EngineError::SendGate {
                message: String::from("hook step index overflow"),
            })?;
        staged.next_hook_step = staged.next_hook_step.saturating_add(1);
        let obs = ExtensionObservation::new(
            step_index,
            ExtensionPoint::Hook(send_hook.clone()),
            digest,
            BTreeMap::from([(send_hook, verdict.to_wire_value())]),
        )
        .map_err(|err| EngineError::SendGate {
            message: err.to_string(),
        })?;
        self.stage(staged, "hook:send", Fact::ExtensionObserved(obs))?;
        Ok(verdict)
    }

    pub(super) fn drain_pending_deliveries(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        while let Some(pending) = staged.table.pending_deliveries.front().cloned() {
            let input = build_message_send_input(&staged.table, &pending).ok_or_else(|| {
                EngineError::SendGate {
                    message: String::from("missing message or seat for pending delivery"),
                }
            })?;
            let verdict = self.decide_and_stage_hook(staged, &input)?;
            match MessageDelivery::from_verdict(
                pending.case_id.clone(),
                pending.message.clone(),
                pending.seat_id.clone(),
                pending.attempt,
                &verdict,
            ) {
                Ok(delivery) => {
                    self.stage(staged, "deliver", Fact::MessageDelivered(delivery))?;
                }
                Err(reason) => {
                    self.stage(
                        staged,
                        "withhold",
                        Fact::MessageWithheld {
                            case_id: pending.case_id,
                            message: pending.message,
                            seat_id: pending.seat_id,
                            attempt: pending.attempt,
                            reason,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }
}

type Decided<'a> = (&'a ProtocolSpec, JsonInteger, Decision<'a>);

fn collect_cancel_order(table: &CaseTable, root: &CaseId) -> Vec<CaseId> {
    let mut out = Vec::new();
    collect_cancel_rec(table, root, &mut out);
    out
}

fn collect_cancel_rec(table: &CaseTable, case_id: &CaseId, out: &mut Vec<CaseId>) {
    let Some(rec) = table.cases.get(case_id) else {
        return;
    };
    if !matches!(
        rec.snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return;
    }
    for child_id in &rec.children {
        collect_cancel_rec(table, child_id, out);
    }
    out.push(case_id.clone());
}

fn pending_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    match effect {
        PendingEffect::RecordData {
            case_id,
            field,
            mode,
            value,
        } => (
            "effect:record-data",
            Fact::CaseDataRecorded {
                case_id,
                field,
                mode,
                value,
            },
        ),
        PendingEffect::OpenChild { .. } => open_child_effect_to_fact(effect, staged, cases),
        PendingEffect::OpenForMiss { .. } | PendingEffect::MissOpenRefused { .. } => {
            miss_effect_to_fact(effect, staged, cases)
        }
        PendingEffect::EmitMessage { .. } | PendingEffect::CallAction { .. } => {
            message_or_action_effect_to_fact(effect, staged, cases)
        }
        PendingEffect::CancelChild {
            child_case_id,
            reason,
            ..
        } => (
            "effect:cancel-children",
            Fact::CaseCancelled {
                case_id: child_case_id,
                reason,
            },
        ),
        PendingEffect::CancelChildEnded {
            parent_case_id,
            child_case_id,
            protocol,
            ..
        } => (
            "child-ended",
            Fact::ChildEnded {
                parent_case_id,
                child_case_id,
                protocol,
                outcome: ChildEndOutcome::Cancelled,
            },
        ),
    }
}

fn message_or_action_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::CallAction {
        case_id,
        step,
        action,
        args,
    } = effect
    {
        return (
            "effect:call-action",
            Fact::ActionRequested {
                case_id,
                step,
                action,
                args,
            },
        );
    }
    if let PendingEffect::EmitMessage {
        case_id,
        step,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = effect
    {
        return (
            "effect:emit-message",
            Fact::MessageRecorded {
                case_id,
                origin: MessageOrigin::StepEffect { step },
                from_role,
                to_role,
                message_kind,
                payload,
                rendered,
            },
        );
    }
    pending_effect_to_fact(effect, staged, cases)
}

fn open_child_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::OpenChild {
        parent_case_id,
        attach_parent_id,
        parent_step,
        protocol,
        for_role,
        scope,
        data,
        ..
    } = effect
    {
        let origin = OpenOrigin::ChildEffect {
            parent_case_id,
            parent_step,
        };
        let open = (protocol, Some(for_role), origin, data);
        let fact = opened_fact(staged, cases, open, (Some(attach_parent_id), scope));
        return ("effect:open-child", fact);
    }
    pending_effect_to_fact(effect, staged, cases)
}

fn miss_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::MissOpenRefused {
        case_id,
        message,
        attempt,
        code,
        problems,
    } = effect
    {
        let refused = Fact::AckMissOpenRefused {
            case_id,
            message,
            attempt,
            code,
            problems,
        };
        return ("effect:miss-open-refused", refused);
    }
    if let PendingEffect::OpenForMiss {
        message,
        attempt,
        parent,
        protocol,
        for_role,
        data,
        ..
    } = effect
    {
        let origin = OpenOrigin::AckMissed { message, attempt };
        let open = (protocol, Some(for_role), origin, data);
        let parent = staged.rule_version.opens_miss_as_child().then_some(parent);
        let fact = opened_fact(staged, cases, open, (parent, None));
        return ("effect:open-for-miss", fact);
    }
    pending_effect_to_fact(effect, staged, cases)
}

pub(super) fn opened_fact(
    staged: &mut StagedBatch,
    cases: &CasesSpec,
    (protocol, for_role, origin, data): (ProtocolName, Option<RoleName>, OpenOrigin, DataMap),
    (parent, scope): (Option<CaseId>, Option<NonEmptyString>),
) -> Fact {
    let case_id = CaseId::from_counter(staged.next_case);
    staged.next_case = staged.next_case.saturating_add(1);
    let markers = (cases.protocols().get(&protocol))
        .map_or_else(BTreeSet::new, |proto| staged.rule_version.markers(proto));
    Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        links_bounds: markers.contains(&Marker::LinksBounds),
        tracks_delivery: markers.contains(&Marker::TracksDelivery),
        send_origin: markers.contains(&Marker::SendOrigin),
        blind_case_bound: markers.contains(&Marker::BlindCaseBound),
        origin,
        data,
    }
}
