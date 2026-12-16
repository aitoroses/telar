use super::acks::{open_clock_batch, stage_record_read};
use super::adoption::{AdoptedVersion, AdoptionPlan};
use super::delivery::build_send_input;
use super::effects::{OpenDataProblem, admit_external_open_data};
use super::engine::{Engine, ForkArtifacts, NextCounters};
use super::engine_errors::{BoundSeat, EngineError, OpenCaseRequest, OpenedCase, RoleAvailability};
use super::engine_stager::{
    HookGate, WorldCheck, check_recipients, invalid_advisory_recipients, opened_fact,
    pair_send_gate,
};
use super::moves::{CaseMove, stage_move};
use super::needs::{is_waiter_advance_fact, open_slot_waiters};
use super::replay::{
    apply_replay_batches, check_and_verify_batches_since, load_replay_artifacts_with,
};
use super::reply::check_seat_input;
use super::{ActionOutcome, CasePhase, CheckOutcome, ReadScope, ReplayError, WorldReducer};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, DataMap, FactId, InstallationSpec, NamespacedName,
    NonEmptyString, ProtocolName, ProtocolSpec, RoleBinding, RoleName, RosterHash, RulesSpec,
    SchemaName, SlotLimit, SlotName, ValidatorRegistry,
};
use crate::seat::{
    Principal, SeatError, SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels, SeatPhase,
    ValidatedSeatKey,
};
use crate::trail::{
    BatchId, CheckMethod, Entry, Evidence, ExtensionObservation, Fact, MemoryTrailStore,
    OpenOrigin, Provenance, Seq, SourceEvent, StoreError, StoredEntry, TrailStore, Work,
    WorkEvidence,
};
use crate::world::{
    CheckEvaluator, Clock, GateError, SendGate, SendInput, SendSubject, SendVerdict, TimestampMs,
};
use core::cell::RefCell;
use std::collections::BTreeMap;

pub(super) struct Synced {
    reducer: WorldReducer,
    cases: CasesSpec,
    counters: NextCounters,
    entries: Vec<Entry>,
}

pub(super) fn sync_from_store<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    known_specs: &[CasesSpec],
    send_gate: impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
) -> Result<Option<TimestampMs>, EngineError> {
    let after =
        Seq::new(engine.last_seq).ok_or(EngineError::Replay(ReplayError::InvalidSequence))?;
    let stored = engine.store.read_since(after)?;
    if stored.is_empty() {
        return Ok(None);
    }
    let synced = fold_stored(engine, stored, Some(known_specs))?;
    if synced.cases.hooks().send != engine.cases.hooks().send {
        let gate = send_gate(synced.cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
        engine.send_gate = pair_send_gate(&synced.cases, gate)?;
    }
    let at = synced.entries.last().map(Entry::at);
    apply_synced_state(engine, synced);
    Ok(at)
}

impl<C: Clock> Engine<MemoryTrailStore, C> {
    pub fn fork(
        &self,
        (suffix, known_specs): (Vec<StoredEntry>, &[CasesSpec]),
        clock: C,
        validators: ValidatorRegistry,
        (evaluators, send_gate): (
            Box<dyn CheckEvaluator>,
            impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
        ),
    ) -> Result<Self, EngineError> {
        let mut engine = Self {
            cases: self.cases.clone(),
            bindings: BTreeMap::new(),
            store: self.store.clone(),
            clock,
            validators,
            evaluators: RefCell::new(evaluators),
            send_gate: None,
            reducer: self.reducer.clone(),
            next_case: self.next_case,
            next_seat: self.next_seat,
            next_batch: self.next_batch,
            next_fact: self.next_fact,
            next_hook_step: self.next_hook_step,
            last_seq: self.last_seq,
            last_at: self.last_at,
            facts_replayed: 0,
            seen_batches: self.seen_batches.clone(),
            fork_artifacts: self.fork_artifacts,
            rehearsing: false,
        };
        if !suffix.is_empty() {
            fold_onto_store(&mut engine, suffix, known_specs)?;
        }
        let gate = send_gate(engine.cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
        engine.send_gate = pair_send_gate(&engine.cases, gate)?;
        Ok(engine)
    }
}

fn fold_onto_store<C: Clock>(
    engine: &mut Engine<MemoryTrailStore, C>,
    suffix: Vec<StoredEntry>,
    known_specs: &[CasesSpec],
) -> Result<(), EngineError> {
    let load = match engine.fork_artifacts {
        ForkArtifacts::LoadFromStore => Some(known_specs),
        ForkArtifacts::InReducer => None,
    };
    let synced = fold_stored(engine, suffix, load)?;
    engine.fork_artifacts = ForkArtifacts::InReducer;
    for batch in synced.entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
        let seqs = engine.store.append_batch(batch)?;
        if !seqs.into_iter().map(Some).eq(batch.iter().map(Entry::seq)) {
            return Err(ReplayError::InvalidSequence.into());
        }
    }
    apply_synced_state(engine, synced);
    Ok(())
}

fn fold_stored<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    stored: Vec<StoredEntry>,
    load: Option<&[CasesSpec]>,
) -> Result<Synced, EngineError> {
    let entries = check_and_verify_batches_since(
        stored,
        (engine.last_seq > 0).then_some(engine.last_seq),
        &engine.seen_batches,
    )?;
    let mut reducer = engine.reducer.clone();
    if let Some(known_specs) = load {
        load_replay_artifacts_with(&engine.store, &mut reducer, known_specs)?;
    }
    let mut counters = NextCounters {
        case: engine.next_case,
        seat: engine.next_seat,
        batch: engine.next_batch,
        fact: engine.next_fact,
        hook_step: engine.next_hook_step,
    };
    apply_replay_batches(
        &mut reducer,
        &mut counters,
        &entries,
        (&engine.validators, &mut **engine.evaluators.borrow_mut()),
        Some(engine.cases.cases_hash().clone()),
    )?;
    let cases = active_cases_spec(&reducer, &entries)?;
    Ok(Synced {
        reducer,
        cases,
        counters,
        entries,
    })
}

pub(super) fn apply_synced_state<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    synced: Synced,
) {
    let Synced {
        reducer,
        cases,
        counters,
        entries,
    } = synced;
    engine.reducer = reducer;
    engine.cases = cases;
    engine.next_case = counters.case;
    engine.next_seat = counters.seat;
    engine.next_batch = counters.batch;
    engine.next_fact = counters.fact;
    engine.next_hook_step = counters.hook_step;
    for entry in &entries {
        engine.seen_batches.insert(entry.batch_id().clone());
    }
    if let Some(last) = entries.last() {
        if let Some(seq) = last.seq() {
            engine.last_seq = engine.last_seq.max(seq.as_u64());
        }
        engine.last_at = Some(last.at());
    }
    engine.facts_replayed = engine
        .facts_replayed
        .saturating_add(u64::try_from(entries.len()).unwrap_or(u64::MAX));
}

pub(super) type InitialAdoption = (RosterHash, BTreeMap<SlotName, SlotLimit>, RulesSpec);

pub(super) fn adopt_initial<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (roster_hash, slots, rules): InitialAdoption,
    now: TimestampMs,
) -> Result<(), EngineError> {
    let has_slots = !slots.is_empty();
    let has_rules = !rules.data().is_empty();
    if !has_slots && !has_rules {
        return Ok(());
    }
    let version = engine.cases.cases_hash().clone();
    let mut facts = Vec::new();
    if has_slots {
        facts.push(Fact::SpecAdopted {
            previous: version.clone(),
            roster: roster_hash.clone(),
            slots: slots.clone(),
        });
    }
    if has_rules {
        engine.store.put_rules_artifact(&rules, now)?;
        facts.push(Fact::RulesAdopted {
            rules: rules.hash().clone(),
        });
    }
    append_adoption(engine, facts, &version, now)?;
    if has_slots {
        engine.reducer.record_adoption(AdoptedVersion {
            cases: version,
            roster: roster_hash,
        });
        engine.reducer.set_slot_limits(slots);
    }
    if has_rules {
        engine.reducer.rules.adopt(rules);
    }
    Ok(())
}

pub(super) fn adopt_spec<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    spec: InstallationSpec,
    gate: Option<Box<dyn SendGate>>,
) -> Result<Vec<Entry>, EngineError> {
    let plan = engine.plan_adoption(&spec)?;
    let version_changed =
        plan.previous != plan.next || plan.previous_roster.as_ref() != Some(&plan.roster);
    let facts = adoption_facts(&plan);
    if facts.is_empty() {
        return Ok(Vec::new());
    }
    let next_gate = if gate.is_none() && spec.cases().hooks().send == engine.cases.hooks().send {
        None
    } else {
        Some(pair_send_gate(spec.cases(), gate)?)
    };
    let rules = spec.rules().clone();
    let bindings = spec.roster().bindings.clone();
    let cases = spec.into_cases();
    let at = engine.clock.now_utc_ms();
    engine.fork_artifacts = ForkArtifacts::LoadFromStore;
    engine
        .store
        .put_spec_artifact(cases.cases_hash(), cases.canonical_cases_json(), at)?;
    if plan.previous_rules != plan.rules {
        engine.store.put_rules_artifact(&rules, at)?;
    }
    let entries = append_adoption(engine, facts, &plan.next, at)?;
    engine.reducer.register_artifact(cases.clone());
    engine.reducer.record_adoption(AdoptedVersion {
        cases: plan.next,
        roster: plan.roster,
    });
    if version_changed {
        engine.reducer.set_slot_limits(plan.slots);
    }
    if plan.previous_rules != plan.rules {
        engine.reducer.rules.adopt(rules);
    }
    engine.cases = cases;
    engine.bindings = bindings;
    if let Some(updated_gate) = next_gate {
        engine.send_gate = updated_gate;
    }
    Ok(entries)
}

pub(super) fn advance_slot_waiters<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
) -> Result<Vec<Entry>, EngineError> {
    if open_slot_waiters(engine.reducer.artifacts(), engine.reducer.table()).is_empty() {
        return Ok(Vec::new());
    }
    let mut staged = engine.begin_batch()?;
    let before = staged.entries.len();
    let waiters = open_slot_waiters(engine.reducer.artifacts(), &staged.table);
    if waiters.is_empty() {
        return Ok(Vec::new());
    }
    staged.table.batch_touched.extend(waiters.iter().cloned());
    engine.stager().stage_cascade_and_deliveries(&mut staged)?;
    let added = staged.entries.get(before..).unwrap_or_default();
    let starts_with_waiter = added
        .first()
        .is_some_and(|e| is_waiter_advance_fact(e.fact(), &waiters));
    let has_waiter_step = added
        .iter()
        .any(|e| matches!(e.fact(), Fact::StepTaken { case_id, .. } if waiters.contains(case_id)));
    if !starts_with_waiter || !has_waiter_step {
        return Ok(Vec::new());
    }
    engine.finalize_staged_batch(staged)
}

pub(super) fn move_cases<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    cases: &[CaseMove],
) -> Result<Vec<Entry>, EngineError> {
    let Some(first) = cases.first() else {
        return Ok(Vec::new());
    };
    if engine.reducer.adopted().map(|adopted| &adopted.cases) != Some(engine.cases.cases_hash()) {
        return Err(EngineError::CaseMoveRefused {
            case_id: first.case.as_str().to_owned(),
            reason: String::from("the trail has adopted no version to move to"),
        });
    }
    let mut staged = engine.begin_batch()?;
    for mv in cases {
        stage_move(&mut engine.stager(), &mut staged, mv)?;
    }
    engine.commit_batch(staged)
}

pub(super) fn append_adoption<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    facts: Vec<Fact>,
    version: &CasesHash,
    at: TimestampMs,
) -> Result<Vec<Entry>, EngineError> {
    let provenance =
        Provenance::new("engine", None, "adopt").map_err(ReplayError::InvalidTrailEntry)?;
    let batch = BatchId::from_counter(engine.next_batch);
    let entries: Vec<Entry> = (engine.next_fact..)
        .zip(facts)
        .map(|(fact_id, fact)| {
            let ids = (batch.clone(), FactId::from_counter(fact_id));
            Entry::from_engine(ids, at, version.clone(), provenance.clone(), fact)
        })
        .collect();
    let seqs = engine.store.append_batch(&entries)?;
    let last = seqs.last().ok_or_else(|| StoreError::Backend {
        message: String::from("adoption returned no sequence"),
    })?;
    engine.next_batch = engine.next_batch.saturating_add(1);
    for _ in &entries {
        engine.next_fact = engine.next_fact.saturating_add(1);
    }
    engine.last_seq = engine.last_seq.max(last.as_u64());
    engine.last_at = Some(at);
    engine.seen_batches.insert(batch);
    Ok(entries
        .into_iter()
        .zip(seqs)
        .map(|(e, seq)| e.with_seq(seq))
        .collect())
}

fn adoption_facts(plan: &AdoptionPlan) -> Vec<Fact> {
    let version_changed =
        plan.previous != plan.next || plan.previous_roster.as_ref() != Some(&plan.roster);
    let spec = version_changed.then(|| Fact::SpecAdopted {
        previous: plan.previous.clone(),
        roster: plan.roster.clone(),
        slots: plan.slots.clone(),
    });
    let rules = (plan.previous_rules != plan.rules).then(|| Fact::RulesAdopted {
        rules: plan.rules.clone(),
    });
    spec.into_iter().chain(rules).collect()
}

pub(super) fn record_action_result<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    request: &FactId,
    outcome: ActionOutcome,
) -> Result<Vec<Entry>, EngineError> {
    let Some(pending) = engine.reducer.table().pending_actions.get(request) else {
        return Err(EngineError::UnknownPendingAction {
            case_id: case_id.as_str().to_owned(),
            request: request.as_str().to_owned(),
        });
    };
    if pending.case_id() != case_id {
        return Err(EngineError::UnknownPendingAction {
            case_id: case_id.as_str().to_owned(),
            request: request.as_str().to_owned(),
        });
    }
    let action = pending.action().clone();
    let (ok, code, output, evidence) = match outcome {
        ActionOutcome::Succeeded { output, evidence } => (true, None, output, evidence),
        ActionOutcome::Failed {
            code,
            output,
            evidence,
        } => (false, Some(code), output, evidence),
    };
    if evidence
        .as_ref()
        .is_some_and(Evidence::has_duration_ms_reading)
    {
        return Err(EngineError::InvalidEvidence {
            message: String::from(
                "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
            ),
        });
    }
    let mut staged = engine.begin_batch()?;
    let fact = Fact::ActionCompleted {
        case_id: case_id.clone(),
        request: request.clone(),
        action,
        ok,
        code,
        output,
        evidence: evidence.and_then(Evidence::into_non_empty),
    };
    engine.stage(&mut staged, "action-completed", fact)?;
    engine.commit_batch(staged)
}

pub(super) fn record_extension_observation<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    observation: ExtensionObservation,
    provenance_ref: Option<String>,
) -> Result<Entry, EngineError> {
    let provenance = Provenance::new("engine", provenance_ref, "extension-observed")
        .map_err(ReplayError::InvalidTrailEntry)?;
    let spec_hash = engine.cases.cases_hash().clone();
    engine
        .reducer
        .check_extension_observation(&spec_hash, &observation)?;
    check_seat_input(engine.reducer.table(), &observation, provenance.reference())?;
    let mut staged = engine.begin_batch()?;
    engine.stager().stage_with(
        &mut staged,
        provenance,
        Fact::ExtensionObserved(observation.clone()),
    )?;
    let own = staged.entries.len().saturating_sub(1);
    let entry = engine
        .commit_batch(staged)?
        .into_iter()
        .nth(own)
        .ok_or_else(|| {
            EngineError::Store(StoreError::Backend {
                message: String::from("extension observation commit returned no entry"),
            })
        })?;
    engine
        .reducer
        .apply_extension_observation(&entry, observation)?;
    Ok(entry)
}

pub(super) fn active_cases_spec(
    reducer: &WorldReducer,
    entries: &[Entry],
) -> Result<CasesSpec, EngineError> {
    let active = reducer
        .adopted()
        .map(|version| &version.cases)
        .or_else(|| entries.last().map(Entry::spec_version));
    let chosen = active
        .and_then(|cases| reducer.artifacts().get(cases))
        .or_else(|| reducer.artifacts().values().next());
    chosen.cloned().ok_or_else(|| {
        EngineError::Replay(ReplayError::MissingSpecArtifact {
            cases_hash: String::from("<none>"),
        })
    })
}

pub(super) fn open_case<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    protocol: &ProtocolName,
    data: DataMap,
) -> Result<OpenedCase, EngineError> {
    open_external(
        engine,
        OpenCaseRequest {
            protocol: protocol.clone(),
            parent: None,
            for_role: None,
            scope: None,
            data,
        },
        OpenOrigin::External,
    )
}

pub(super) fn open_case_from_source<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    req: OpenCaseRequest,
    event: SourceEvent,
) -> Result<Option<OpenedCase>, EngineError> {
    let known = engine
        .reducer
        .table()
        .sources
        .get(&event.instance)
        .is_some_and(|record| record.keys.contains(&event.key));
    if known {
        return Ok(None);
    }
    open_external(engine, req, OpenOrigin::Source(event)).map(Some)
}

pub(super) fn open_external<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    req: OpenCaseRequest,
    origin: OpenOrigin,
) -> Result<OpenedCase, EngineError> {
    let proto = validate_open_request(engine, &req)?;
    let admitted = admit_external_open_data(
        proto,
        req.data,
        &engine.reducer.table().cases,
        (&engine.cases, &engine.validators),
    )
    .map_err(|err| match err {
        OpenDataProblem::ForbiddenField(field) => EngineError::ForbiddenInitialField { field },
        OpenDataProblem::InvalidData(message) => EngineError::InvalidCaseData { message },
        OpenDataProblem::UnknownCase(case_id) => EngineError::UnknownCase { case_id },
        OpenDataProblem::PredecessorNotClosed(case_id) => {
            EngineError::PredecessorNotClosed { case_id }
        }
        OpenDataProblem::PredecessorProtocolMismatch {
            case_id,
            expected,
            actual,
        } => EngineError::PredecessorProtocolMismatch {
            case_id,
            expected,
            actual,
        },
        OpenDataProblem::PredecessorFieldMissing { case_id, field } => {
            EngineError::PredecessorFieldMissing { case_id, field }
        }
    })?
    .into_inner();
    let mut staged = engine.begin_batch()?;
    let case_id = CaseId::from_counter(staged.next_case);
    let open = (req.protocol, req.for_role, origin, admitted);
    let fact = opened_fact(&mut staged, &engine.cases, open, (req.parent, req.scope));
    engine.stage(&mut staged, "open", fact)?;
    let entries = engine.commit_batch(staged)?;
    Ok(OpenedCase { case_id, entries })
}

fn validate_open_request<'a, S: TrailStore, C: Clock>(
    engine: &'a Engine<S, C>,
    req: &OpenCaseRequest,
) -> Result<&'a ProtocolSpec, EngineError> {
    let Some(proto) = engine.cases.protocols().get(&req.protocol) else {
        return Err(EngineError::UnknownProtocol {
            protocol: req.protocol.as_str().to_owned(),
        });
    };
    if let Some(pid) = &req.parent {
        let Some(prec) = engine.reducer.table().cases.get(pid) else {
            return Err(EngineError::UnknownCase {
                case_id: pid.as_str().to_owned(),
            });
        };
        if prec.snapshot.phase() != CasePhase::Open {
            return Err(EngineError::CaseNotOpen {
                case_id: pid.as_str().to_owned(),
            });
        }
        let parent_spec = engine.spec_for_case(pid).unwrap_or(&engine.cases);
        let allowed = parent_spec
            .protocols()
            .get(&prec.snapshot.protocol)
            .is_some_and(|pp| pp.children.contains(&req.protocol));
        if !allowed {
            return Err(EngineError::InvalidCaseData {
                message: format!(
                    "protocol {} is not a declared child of {}",
                    req.protocol, prec.snapshot.protocol
                ),
            });
        }
    }
    if let Some(role) = &req.for_role
        && !engine.cases.roles().contains_key(role)
    {
        return Err(EngineError::UnknownRole {
            role: role.as_str().to_owned(),
        });
    }
    Ok(proto)
}

fn role_binding<'a, S: TrailStore, C: Clock>(
    engine: &'a Engine<S, C>,
    role: &RoleName,
) -> &'a RoleBinding {
    const BY_CASE: &RoleBinding = &RoleBinding::Case;
    engine.bindings.get(role).unwrap_or(BY_CASE)
}

pub(super) fn seat_key_for<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    role: &RoleName,
    case_id: &CaseId,
) -> Result<SeatKey, EngineError> {
    let record =
        engine
            .reducer
            .table()
            .cases
            .get(case_id)
            .ok_or_else(|| EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
    let binding = role_binding(engine, role);
    record
        .seating()
        .key_for(role, binding)
        .ok_or_else(|| EngineError::SeatKeyUnresolved {
            role: role.as_str().to_owned(),
            case_id: case_id.as_str().to_owned(),
            binding: binding.clone(),
        })
}

pub(super) fn check_key_kind<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    role: &RoleName,
    key: &SeatKey,
) -> Result<(), EngineError> {
    let binding = role_binding(engine, role);
    let blind_case = matches!(key, SeatKey::Case { case_id }
        if engine.reducer.table().cases.get(case_id)
            .is_some_and(|r| r.seating().case_bound_roles.contains(role)));
    if key.is_of(binding) || blind_case {
        return Ok(());
    }
    Err(EngineError::BindingKindMismatch {
        role: role.as_str().to_owned(),
        binding: binding.to_string(),
    })
}

pub(super) fn bind_seat_with_labels<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    role: RoleName,
    binding: SeatKey,
    labels: SeatLabels,
) -> Result<BoundSeat, EngineError> {
    if let SeatKey::Case { case_id } = &binding
        && !engine.reducer.table().cases.contains_key(case_id)
    {
        return Err(EngineError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        });
    }
    check_key_kind(engine, &role, &binding)?;
    let seat_spec = match &binding {
        SeatKey::Case { case_id } => engine.spec_for_case(case_id).unwrap_or(&engine.cases),
        SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => &engine.cases,
    };
    let validated =
        ValidatedSeatKey::new(&role, binding, labels, seat_spec).map_err(|e| match e {
            SeatError::UnknownRole { role } => EngineError::UnknownRole { role },
            SeatError::InvalidId { .. }
            | SeatError::UnknownLabel { .. }
            | SeatError::LabelValueNotAdmitted { .. } => EngineError::InvalidSeatBinding {
                reason: e.to_string(),
            },
        })?;
    let seat_id = SeatId::from_counter(engine.next_seat);
    let mut staged = engine.begin_batch()?;
    let (binding, labels) = validated.into_parts();
    let fact = Fact::SeatBound {
        seat_id: seat_id.clone(),
        role,
        binding,
        labels,
        holder: SeatHolder::new(),
        identity: None,
    };
    engine.stage(&mut staged, "bind-seat", fact)?;
    let entries = engine.commit_batch(staged)?;
    engine.next_seat = engine.next_seat.saturating_add(1);
    Ok(BoundSeat { seat_id, entries })
}

pub(super) fn record_work<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    work: Work,
) -> Result<Vec<Entry>, EngineError> {
    match engine.reducer.table().seats.get(seat_id) {
        None => {
            return Err(EngineError::UnknownSeat {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        Some(seat) if seat.has_work(&work.id) => return Ok(Vec::new()),
        Some(_) => {}
    }
    if let Some(problem) = work.evidence.as_ref().and_then(WorkEvidence::problem) {
        return Err(EngineError::InvalidEvidence {
            message: String::from(problem),
        });
    }
    for cid in &work.cases {
        if !engine.reducer.table().cases.contains_key(cid) {
            return Err(EngineError::UnknownCase {
                case_id: cid.as_str().to_owned(),
            });
        }
    }
    let fact = Fact::WorkRecorded {
        seat_id: seat_id.clone(),
        work,
    };
    let mut staged = engine.begin_batch()?;
    engine.stage(&mut staged, "record-work", fact)?;
    engine.commit_batch(staged)
}

pub(super) fn hold_seat<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    holder: SeatHolder,
    identity: Option<SeatIdentity>,
) -> Result<Vec<Entry>, EngineError> {
    let seat = match engine.reducer.table().seats.get(seat_id) {
        None => {
            return Err(EngineError::UnknownSeat {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        Some(s) if s.phase() != SeatPhase::Active => {
            return Err(EngineError::SeatClosed {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        Some(s) if s.holder() == &holder && s.identity() == identity.as_ref() => {
            return Ok(Vec::new());
        }
        Some(s) => s,
    };
    let fact = Fact::SeatBound {
        seat_id: seat_id.clone(),
        role: seat.role().clone(),
        binding: seat.binding().clone(),
        labels: seat.labels().clone(),
        holder,
        identity,
    };
    let mut staged = engine.begin_batch()?;
    engine.stage(&mut staged, "bind-seat", fact)?;
    engine.commit_batch(staged)
}

pub(super) fn close_seat<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
) -> Result<Vec<Entry>, EngineError> {
    match engine.reducer.table().seats.get(seat_id) {
        None => {
            return Err(EngineError::UnknownSeat {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        Some(s) if s.phase() != SeatPhase::Active => {
            return Err(EngineError::SeatClosed {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        Some(_) => {}
    }
    let mut staged = engine.begin_batch()?;
    engine.stage(
        &mut staged,
        "close-seat",
        Fact::SeatClosed {
            seat_id: seat_id.clone(),
        },
    )?;
    engine.commit_batch(staged)
}

pub(super) fn set_role_availability<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    role: RoleName,
    availability: RoleAvailability,
    reason: Option<NonEmptyString>,
) -> Result<Vec<Entry>, EngineError> {
    if !engine.cases.roles().contains_key(&role) {
        return Err(EngineError::UnknownRole {
            role: role.as_str().to_owned(),
        });
    }
    let mut staged = engine.begin_batch()?;
    let fact = Fact::RoleAvailabilityChanged {
        role,
        available: availability.is_available(),
        reason,
    };
    engine.stage(&mut staged, "role-availability", fact)?;
    engine.commit_batch(staged)
}

pub(super) fn observe_check_inner<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (check, args): (&CheckId, &DataMap),
    outcome: CheckOutcome,
    (hint, evidence): (Option<&str>, Option<&Evidence>),
) -> Result<Vec<Entry>, EngineError> {
    if evidence.is_some_and(Evidence::has_duration_ms_reading) {
        return Err(EngineError::InvalidEvidence {
            message: String::from(
                "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
            ),
        });
    }
    let seams = (&engine.cases, &engine.validators);
    let world = (engine.reducer.artifacts(), engine.reducer.table());
    let recipients = check_recipients(seams, world, (check, args))?;
    if recipients.is_empty() {
        return Ok(Vec::new());
    }
    let mut staged = engine.begin_batch()?;
    let observed = WorldCheck {
        check,
        args,
        ok: outcome.is_ok(),
        hint,
        evidence: evidence.filter(|ev| !ev.is_empty()),
        method: CheckMethod::Observed,
    };
    engine
        .stager()
        .stage_world_check(&mut staged, recipients, &observed)?;
    engine.commit_batch(staged)
}

pub(super) fn observe_invalid_advisory_check<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (check, args): (&CheckId, &DataMap),
    reason: &str,
) -> Result<Vec<Entry>, EngineError> {
    let world = (engine.reducer.artifacts(), engine.reducer.table());
    let recipients = invalid_advisory_recipients(&engine.validators, world, (check, args));
    if recipients.is_empty() {
        return Ok(Vec::new());
    }
    let hint = format!("invalid args: {reason}");
    let mut staged = engine.begin_batch()?;
    let observed = WorldCheck {
        check,
        args,
        ok: false,
        hint: Some(hint.as_str()),
        evidence: None,
        method: CheckMethod::ObservedInvalidArgs,
    };
    engine
        .stager()
        .stage_world_check(&mut staged, recipients, &observed)?;
    engine.commit_batch(staged)
}

pub(super) fn advance_clock<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
) -> Result<Vec<Entry>, EngineError> {
    let mut staged = engine.new_batch();
    open_clock_batch(&mut engine.stager(), &mut staged)?;
    engine.commit_batch(staged)
}

pub(super) fn record_read<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    seat_id: &SeatId,
    message: &FactId,
) -> Result<Vec<Entry>, EngineError> {
    let mut staged = engine.begin_batch()?;
    let read = Fact::MessageRead {
        case_id: case_id.clone(),
        message: message.clone(),
        seat_id: seat_id.clone(),
    };
    stage_record_read(&engine.stager(), &mut staged, &read)?;
    engine.commit_batch(staged)
}

pub(super) fn cancel_case<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    reason: String,
) -> Result<Vec<Entry>, EngineError> {
    let Ok(reason) = NonEmptyString::new(reason) else {
        return Err(EngineError::InvalidCancel {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("cancel reason must not be empty"),
        });
    };
    let Some(rec) = engine.reducer.table().cases.get(case_id) else {
        return Err(EngineError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        });
    };
    if !matches!(
        rec.snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return Err(EngineError::InvalidCancel {
            case_id: case_id.as_str().to_owned(),
            reason: format!(
                "case is already in terminal phase {}",
                rec.snapshot.phase().as_str()
            ),
        });
    }
    let mut staged = engine.begin_batch()?;
    engine
        .stager()
        .stage_cascading_cancel(&mut staged, case_id, &reason)?;
    engine.commit_batch(staged)
}

pub(super) fn draft_send_input<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    case_id: &CaseId,
    seat_id: &SeatId,
    (shape, variant): (SchemaName, Option<String>),
    rendered: String,
) -> Result<SendInput, EngineError> {
    let table = engine.reducer.table();
    let role = table
        .seats
        .get(seat_id)
        .map(|seat| seat.role().clone())
        .ok_or_else(|| EngineError::UnknownSeat {
            seat_id: seat_id.as_str().to_owned(),
        })?;
    let subject = SendSubject::Draft { shape, variant };
    build_send_input(table, case_id, (seat_id, &role), subject, rendered).ok_or_else(|| {
        EngineError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        }
    })
}

pub(super) fn decide_draft<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    input: &SendInput,
) -> Result<SendVerdict, EngineError> {
    match engine.send_gate.as_mut() {
        Some(HookGate { gate, .. }) => {
            let principal = Principal::Seat(input.seat.id.clone());
            let read = ReadScope::new(
                engine.reducer.table(),
                engine.reducer.artifacts(),
                &principal,
            );
            gate.decide(input, &read).map_err(EngineError::Gate)
        }
        None => Ok(SendVerdict::Allow),
    }
}
