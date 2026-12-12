use super::acks::verify_miss_open;
use super::computed::CaseSeams;
use super::delivery::{
    MessageMeta, queue_seat_bound_deliveries, record_message_and_queue_deliveries,
};
use super::effects::{
    OpenDataProblem, admit_external_open_data, resolve_effective_bounds,
    verify_recorded_authorization,
};
use super::needs::{NeedInputs, PeerEval};
use super::rule_version::{OpenRules, RuleVersion, recorded_open};
use super::steps::{
    apply_action_completed, apply_action_requested, apply_bound_limit, apply_bound_resolved,
    apply_child_ended, apply_data_recorded, select_message_step, step_bound_blocked,
    verify_child_effect_open, verify_step_effect_message,
};
use super::table_apply::{join_display, proto_for, require_pinned_case};
use super::{
    AnswerEvidence, BatchAnswer, BatchAuthorization, BatchMessage, CasePhase, CaseRecord,
    CaseSnapshot, CaseTable, DeliveryRule, ReplayError, SourceRecord,
};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, ExactJson, FactId, JsonInteger, MessageKindName,
    ProtocolName, ProtocolSpec, RoleName, ValidatorRegistry, validate_data_map,
};
use crate::seat::{
    EligibleSeat, SeatId, SeatKey, SeatPhase, SeatRecord, ValidatedSeatKey, ViewKind,
    seat_eligible_for_case,
};
use crate::trail::{
    AnswerShape, BoundResolution, Fact, MessageOrigin, OpenOrigin, ReadingsScope, SourceEvent,
    Work, WorkOutcome,
};
use crate::world::{SendOrigin, TimestampMs};
use core::iter::once;
use std::collections::{BTreeMap, BTreeSet};

fn inv_ans(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidAnswer {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn unj_auth(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::UnjustifiedAuthorization {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn inv_msg(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidMessage {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

pub(super) fn apply_open_t5a(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    fact: &Fact,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin,
        data,
        ..
    } = fact
    else {
        return Ok(());
    };
    if table.cases.contains_key(case_id) {
        return Err(ReplayError::DuplicateCaseOpen {
            case_id: case_id.as_str().to_owned(),
        });
    }
    if let Some(role) = for_role
        && !spec.roles().contains_key(role)
    {
        return Err(ReplayError::UnknownRole {
            role: role.as_str().to_owned(),
        });
    }
    let proto = proto_for(spec, protocol)?;
    let rules = open_rules(spec, proto, fact)?;
    verify_open_origin(table, proto, fact, spec, validators)?;
    if let Some(pid) = parent {
        verify_and_link_parent(artifacts, table, spec, (case_id, protocol, pid), origin)?;
    }
    let snapshot = CaseSnapshot {
        id: case_id.clone(),
        protocol: protocol.clone(),
        spec_version: spec.cases_hash().clone(),
        parent: parent.clone(),
        for_role: for_role.clone(),
        scope: scope.clone(),
        state: proto.start.clone(),
        phase: CasePhase::Open,
        visit: JsonInteger::ONE,
        data: data.clone(),
        cancel_reason: None,
    };
    insert_open(table, snapshot, proto, rules, at);
    Ok(())
}

pub(super) fn apply_open_projected(
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        case_id: id,
        protocol: p,
        parent: pa,
        for_role: fr,
        scope: sc,
        data: d,
        ..
    } = fact
    else {
        return Ok(());
    };
    let proto = proto_for(spec, p)?;
    let rules = open_rules(spec, proto, fact)?;
    if let Some(prec) = pa.as_ref().and_then(|pid| table.cases.get_mut(pid)) {
        prec.children.insert(id.clone());
    }
    let snap = CaseSnapshot {
        id: id.clone(),
        protocol: p.clone(),
        spec_version: spec.cases_hash().clone(),
        parent: pa.clone(),
        for_role: fr.clone(),
        scope: sc.clone(),
        state: proto.start.clone(),
        phase: CasePhase::Open,
        visit: JsonInteger::ONE,
        data: d.clone(),
        cancel_reason: None,
    };
    insert_open(table, snap, proto, rules, at);
    Ok(())
}

fn insert_open(
    table: &mut CaseTable,
    snapshot: CaseSnapshot,
    proto: &ProtocolSpec,
    rules: OpenRules,
    at: TimestampMs,
) {
    let bounds = resolve_effective_bounds(proto, &snapshot.data);
    let inherited = snapshot
        .parent
        .as_ref()
        .and_then(|pid| table.cases.get(pid));
    let lineage = once((snapshot.protocol.clone(), snapshot.id.clone()))
        .chain(
            inherited
                .into_iter()
                .flat_map(|p| p.lineage.iter().cloned()),
        )
        .collect();
    let id = snapshot.id.clone();
    table.state_seq = table.state_seq.saturating_add(1);
    let mut rec = CaseRecord::new_open(snapshot, bounds, rules, lineage);
    rec.state_entered_order = table.state_seq;
    rec.state_entered_at = at;
    rec.state_since = at;
    rec.opened_at = at;
    rec.last_activity_at = at;
    for (slot, states) in &proto.slots {
        if states.contains(&rec.snapshot.state) {
            rec.slot_visits.insert(slot.clone(), 1);
        }
    }
    table.cases.insert(id, rec);
}

fn open_rules(
    spec: &CasesSpec,
    proto: &ProtocolSpec,
    fact: &Fact,
) -> Result<OpenRules, ReplayError> {
    let Some(open) = recorded_open(fact) else {
        return Ok(OpenRules::UNMARKED);
    };
    let version = RuleVersion::read(&open, proto)?;
    if version.delivery_rule() == DeliveryRule::PreT6a && spec.hooks().send.is_some() {
        return Err(ReplayError::InvalidDelivery {
            case_id: open.case_id.as_str().to_owned(),
            reason: String::from("a case pinning hooks.send must track delivery"),
        });
    }
    let case_bound_roles = if version.binds_blind_cases() {
        blind_roles(spec, open.protocol)
    } else {
        BTreeSet::new()
    };
    Ok(OpenRules {
        version,
        bound_rule: version.bound_rule(proto),
        case_bound_roles,
    })
}

fn blind_roles(spec: &CasesSpec, protocol: &ProtocolName) -> BTreeSet<RoleName> {
    let blind = |role: &&RoleName| {
        let view = spec.effective_role_view(protocol, role);
        view.is_some_and(|view| view.kind() == ViewKind::Blind)
    };
    spec.roles().keys().filter(blind).cloned().collect()
}

fn verify_and_link_parent(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    spec: &CasesSpec,
    (case_id, protocol, pid): (&CaseId, &ProtocolName, &CaseId),
    origin: &OpenOrigin,
) -> Result<(), ReplayError> {
    let prec = table
        .cases
        .get_mut(pid)
        .ok_or_else(|| ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: format!("unknown parent {pid}"),
        })?;
    let phase_ok = match origin {
        OpenOrigin::External | OpenOrigin::Source(_) => prec.snapshot.phase == CasePhase::Open,
        OpenOrigin::ChildEffect { .. } => matches!(
            prec.snapshot.phase,
            CasePhase::Open | CasePhase::FinalPendingEffects
        ),
        OpenOrigin::AckMissed { .. } => true,
    };
    if !phase_ok {
        return Err(ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: format!("parent {pid} is not open"),
        });
    }
    let parent_spec = artifacts.get(&prec.snapshot.spec_version).unwrap_or(spec);
    let parent_proto = proto_for(parent_spec, &prec.snapshot.protocol)?;
    if !parent_proto.children.contains(protocol) {
        return Err(ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: format!(
                "{protocol} is not a declared child of {}",
                prec.snapshot.protocol
            ),
        });
    }
    prec.children.insert(case_id.clone());
    Ok(())
}

fn record_source_event(table: &mut CaseTable, event: &SourceEvent) -> Result<(), ReplayError> {
    let record = table
        .sources
        .entry(event.instance.clone())
        .or_insert_with(|| SourceRecord {
            keys: BTreeSet::new(),
            last: event.clone(),
        });
    if !record.keys.insert(event.key.clone()) {
        return Err(ReplayError::DuplicateSourceEvent {
            instance: event.instance.as_str().to_owned(),
            key: event.key.as_str().to_owned(),
        });
    }
    record.last = event.clone();
    Ok(())
}

fn verify_open_origin(
    table: &mut CaseTable,
    proto: &ProtocolSpec,
    fact: &Fact,
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        case_id,
        origin,
        data,
        ..
    } = fact
    else {
        return Ok(());
    };
    if let OpenOrigin::Source(event) = origin {
        record_source_event(table, event)?;
    }
    match origin {
        OpenOrigin::External | OpenOrigin::Source(_) => {
            let mut caller_data = data.clone();
            for field in proto.engine_managed_fields.keys() {
                caller_data.remove(field);
            }
            let expected =
                admit_external_open_data(proto, caller_data, &table.cases, (spec, validators))
                    .map_err(|err| map_open_data_problem(case_id, err))?
                    .into_inner();
            for field in proto.engine_managed_fields.keys() {
                if data.get(field) != expected.get(field) {
                    return Err(ReplayError::ForbiddenInitialField {
                        case_id: case_id.as_str().to_owned(),
                        field: field.clone(),
                    });
                }
            }
            if expected != *data {
                return Err(ReplayError::InvalidCaseData {
                    case_id: case_id.as_str().to_owned(),
                    message: String::from("external open data does not match admitted data"),
                });
            }
            Ok(())
        }
        OpenOrigin::ChildEffect { .. } => verify_child_effect_open(table, spec, fact),
        OpenOrigin::AckMissed { .. } => verify_miss_open(table, spec, proto, fact),
    }
}

pub(super) fn map_open_data_problem(case_id: &CaseId, err: OpenDataProblem) -> ReplayError {
    let cid = case_id.as_str().to_owned();
    match err {
        OpenDataProblem::ForbiddenField(field) => ReplayError::ForbiddenInitialField {
            case_id: cid,
            field,
        },
        OpenDataProblem::InvalidData(message) => ReplayError::InvalidCaseData {
            case_id: cid,
            message,
        },
        OpenDataProblem::UnknownCase(predecessor) => ReplayError::UnknownPredecessor {
            case_id: cid,
            predecessor,
        },
        OpenDataProblem::PredecessorNotClosed(predecessor) => ReplayError::PredecessorNotClosed {
            case_id: cid,
            predecessor,
        },
        OpenDataProblem::PredecessorProtocolMismatch {
            case_id: predecessor,
            expected,
            actual,
        } => ReplayError::PredecessorProtocolMismatch {
            case_id: cid,
            predecessor,
            expected,
            actual,
        },
        OpenDataProblem::PredecessorFieldMissing {
            case_id: predecessor,
            field,
        } => ReplayError::PredecessorFieldMissing {
            case_id: cid,
            predecessor,
            field,
        },
    }
}

pub(super) fn apply_t5a_fact(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    (fact, fact_id): (&Fact, &FactId),
    seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    match fact {
        Fact::SeatBound { .. } => apply_seat_bound(table, spec, fact),
        Fact::SeatClosed { seat_id } => apply_seat_closed(table, seat_id),
        Fact::RoleAvailabilityChanged {
            role, available, ..
        } => {
            if !spec.roles().contains_key(role) {
                return Err(ReplayError::UnknownRole {
                    role: role.as_str().to_owned(),
                });
            }
            table.role_availability.insert(role.clone(), *available);
            Ok(())
        }
        Fact::AnswerRecorded { .. } => apply_answer_recorded(table, spec, (fact, fact_id), seams.0),
        Fact::AuthorizationRecorded { .. } => apply_auth_recorded(table, spec, fact),
        Fact::MessageRecorded { .. } => {
            apply_message_recorded((artifacts, table), (spec, at), (fact_id, fact), seams)
        }
        Fact::BoundLimitReached { .. } => apply_bound_limit(artifacts, table, spec, fact, seams),
        Fact::BoundResolved { .. } => apply_bound_resolved(table, spec, fact),
        Fact::ChildEnded { .. } => apply_child_ended(table, spec, fact),
        Fact::CaseDataRecorded { .. } => apply_data_recorded(table, spec, fact, seams.0),
        Fact::ActionRequested { .. } => apply_action_requested(table, spec, (fact, fact_id)),
        Fact::ActionCompleted { .. } => apply_action_completed(table, spec, fact),
        Fact::WorkRecorded { seat_id, work } => apply_work_recorded(table, seat_id, work),
        Fact::CaseOpened { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::ExtensionObserved(_)
        | Fact::ClockAdvanced { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::SpecAdopted { .. }
        | Fact::CaseMoved { .. }
        | Fact::RulesAdopted { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. } => Ok(()),
    }
}

fn apply_seat_bound(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::SeatBound {
        seat_id,
        role,
        binding,
        labels,
        holder,
        identity,
    } = fact
    else {
        return Ok(());
    };
    let identity = identity.as_ref();
    if let Some(seat) = table.seats.get_mut(seat_id) {
        let same_seat = seat.phase() == SeatPhase::Active
            && seat.role() == role
            && seat.binding() == binding
            && seat.labels() == labels;
        if !same_seat || (seat.holder() == holder && seat.identity() == identity) {
            return Err(ReplayError::DuplicateSeat {
                seat_id: seat_id.as_str().to_owned(),
            });
        }
        seat.set_holder(holder.clone());
        seat.set_identity(identity.cloned());
        return Ok(());
    }
    if let SeatKey::Case { case_id } = binding
        && !table.cases.contains_key(case_id)
    {
        return Err(ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let validated =
        ValidatedSeatKey::new(role, binding.clone(), labels.clone(), spec).map_err(|err| {
            ReplayError::InvalidSeat {
                seat_id: seat_id.as_str().to_owned(),
                reason: err.to_string(),
            }
        })?;
    let mut record = SeatRecord::new(seat_id.clone(), role.clone(), validated);
    record.set_holder(holder.clone());
    record.set_identity(identity.cloned());
    table.seats.insert(seat_id.clone(), record);
    queue_seat_bound_deliveries(table, seat_id);
    Ok(())
}

fn apply_work_recorded(
    table: &mut CaseTable,
    seat_id: &SeatId,
    work: &Work,
) -> Result<(), ReplayError> {
    for cid in &work.cases {
        if !table.cases.contains_key(cid) {
            return Err(ReplayError::UnknownCase {
                case_id: cid.as_str().to_owned(),
            });
        }
    }
    let Some(seat) = table.seats.get_mut(seat_id) else {
        return Err(ReplayError::InvalidSeat {
            seat_id: seat_id.as_str().to_owned(),
            reason: String::from("unknown seat"),
        });
    };
    if !seat.record_work(work.id.clone()) {
        return Err(ReplayError::DuplicateWork {
            seat_id: seat_id.as_str().to_owned(),
            work_id: work.id.as_str().to_owned(),
        });
    }
    let usd = work.evidence.as_ref().and_then(|ev| {
        let ok = ev.readings_scope == Some(ReadingsScope::Work);
        ok.then(|| ev.readings.iter().find(|(k, _)| k.as_str() == "usd"))
            .flatten()
            .map(|(_, n)| n.as_str().to_owned())
    });
    let span = [work.started_at.clone(), work.ended_at.clone()];
    let row = (seat_id.clone(), span, work.cases.clone(), usd);
    table.recorded_work.push(row);
    if work.outcome != Some(WorkOutcome::Asked) {
        table.open_asks.remove(seat_id.as_str());
    }
    Ok(())
}

fn apply_seat_closed(table: &mut CaseTable, seat_id: &SeatId) -> Result<(), ReplayError> {
    let Some(seat) = table.seats.get_mut(seat_id) else {
        return Err(ReplayError::InvalidSeat {
            seat_id: seat_id.as_str().to_owned(),
            reason: String::from("unknown seat"),
        });
    };
    if seat.phase() != SeatPhase::Active {
        return Err(ReplayError::InvalidSeat {
            seat_id: seat_id.as_str().to_owned(),
            reason: String::from("seat already closed"),
        });
    }
    seat.close();
    table.open_asks.remove(seat_id.as_str());
    Ok(())
}

fn require_eligible_seat<'a>(
    table: &'a CaseTable,
    seat_id: &SeatId,
    case_id: &CaseId,
) -> Result<EligibleSeat<'a>, String> {
    let case = (table.cases)
        .get(case_id)
        .map(CaseRecord::seating)
        .ok_or_else(|| format!("case {case_id} is unknown"))?;
    let active = (table.seats)
        .get(seat_id)
        .and_then(SeatRecord::as_active)
        .ok_or_else(|| format!("seat {seat_id} is unknown or closed"))?;
    seat_eligible_for_case(active, case)
        .ok_or_else(|| format!("seat {seat_id} is not eligible for case {case_id}"))
}

fn apply_answer_recorded(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, fact_id): (&Fact, &FactId),
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::AnswerRecorded {
        case_id,
        seat_id,
        role,
        shape,
        payload,
    } = fact
    else {
        return Ok(());
    };
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    if rec.snapshot.phase != CasePhase::Open {
        return Err(inv_ans(case_id, "case is not open"));
    }
    let eligible =
        require_eligible_seat(table, seat_id, case_id).map_err(|r| inv_ans(case_id, r))?;
    if eligible.role() != role {
        return Err(inv_ans(
            case_id,
            format!("seat role {} != {role}", eligible.role()),
        ));
    }
    validate_answer_payload(case_id, shape, payload, spec, validators)?;
    if table.batch_answers.contains_key(case_id) {
        return Err(inv_ans(case_id, "duplicate unconsumed answer in batch"));
    }
    let labels = eligible.labels().clone();
    table.batch_answers.insert(
        case_id.clone(),
        BatchAnswer {
            fact: fact_id.clone(),
            evidence: AnswerEvidence {
                seat_id: seat_id.clone(),
                role: role.clone(),
                labels,
                shape: shape.clone(),
                payload: payload.clone(),
            },
        },
    );
    Ok(())
}

fn validate_answer_payload(
    case_id: &CaseId,
    shape: &AnswerShape,
    payload: &DataMap,
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    if let Some(schema) = shape.as_schema() {
        let errs = validate_data_map(schema, payload, spec.schemas(), validators);
        if !errs.is_empty() {
            return Err(inv_ans(case_id, join_display(errs)));
        }
    } else if shape.is_bound_resolution() {
        BoundResolution::from_exact(&ExactJson::Object(payload.clone()))
            .map_err(|e| inv_ans(case_id, e.to_string()))?;
    } else {
        return Err(inv_ans(
            case_id,
            "built-in ack shape requires message-acked",
        ));
    }
    Ok(())
}

fn apply_auth_recorded(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::AuthorizationRecorded {
        case_id,
        class,
        by_seat,
        by_role,
        on_behalf_of,
        evidence,
    } = fact
    else {
        return Ok(());
    };
    require_pinned_case(table, case_id, spec.cases_hash())?;
    let seat = require_eligible_seat(table, by_seat, case_id).map_err(|r| unj_auth(case_id, r))?;
    if seat.role() != by_role {
        return Err(unj_auth(
            case_id,
            format!("by_role {by_role} != {}", seat.role()),
        ));
    }
    let answer_payload = table
        .batch_answers
        .get(case_id)
        .filter(|b| b.evidence.seat_id == *seat.id() && b.evidence.role == *seat.role())
        .map(|b| &b.evidence.payload);
    let proof = verify_recorded_authorization(
        seat,
        class,
        (on_behalf_of, evidence),
        answer_payload,
        (table, spec),
    )
    .map_err(|r| unj_auth(case_id, r))?;
    if table.batch_authorizations.contains_key(case_id) {
        return Err(unj_auth(case_id, "duplicate authorization"));
    }
    table.batch_authorizations.insert(
        case_id.clone(),
        BatchAuthorization {
            class: proof.class,
            by_seat: proof.by_seat,
            by_role: proof.by_role,
            on_behalf_of: proof.on_behalf_of,
        },
    );
    Ok(())
}

fn apply_message_recorded(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    (spec, at): (&CasesSpec, TimestampMs),
    (fact_id, fact): (&FactId, &Fact),
    seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = fact
    else {
        return Ok(());
    };
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    let phase = rec.snapshot.phase;
    let origin = match origin {
        MessageOrigin::StepEffect { step } => {
            verify_step_effect_message(table, fact)?;
            SendOrigin::Step { step: step.clone() }
        }
        MessageOrigin::DirectSeat { from_seat } => SendOrigin::Seat {
            seat: from_seat.clone(),
            role: verify_direct_message_recorded(
                (artifacts, table),
                spec,
                (case_id, from_seat, phase),
                (from_role.as_ref(), to_role, message_kind, payload, rendered),
                seams,
            )?,
        },
        MessageOrigin::System => {
            verify_system_message_recorded(spec, (case_id, phase), (from_role.as_ref(), to_role))?;
            SendOrigin::System
        }
    };
    record_message_and_queue_deliveries(
        table,
        spec,
        MessageMeta {
            fact_id,
            case_id,
            to_role,
            message_kind,
            rendered,
            origin: &origin,
            at,
        },
    );
    Ok(())
}

fn verify_system_message_recorded(
    spec: &CasesSpec,
    (case_id, phase): (&CaseId, CasePhase),
    (from_role, to_role): (Option<&RoleName>, &RoleName),
) -> Result<(), ReplayError> {
    if phase != CasePhase::Open {
        return Err(inv_msg(case_id, "case is not open"));
    }
    if from_role.is_some() {
        return Err(inv_msg(case_id, "system notice must not name from_role"));
    }
    if !spec.roles().contains_key(to_role) {
        return Err(inv_msg(case_id, format!("unknown role {to_role}")));
    }
    Ok(())
}

type DirectMsgTarget<'a> = (&'a CaseId, &'a SeatId, CasePhase);
type DirectMsgFields<'a> = (
    Option<&'a RoleName>,
    &'a RoleName,
    &'a MessageKindName,
    &'a DataMap,
    &'a str,
);

fn verify_direct_message_recorded(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    spec: &CasesSpec,
    (case_id, from_seat, phase): DirectMsgTarget<'_>,
    (from_role, to_role, message_kind, payload, rendered): DirectMsgFields<'_>,
    seams: CaseSeams<'_>,
) -> Result<RoleName, ReplayError> {
    if phase != CasePhase::Open {
        return Err(inv_msg(case_id, "case is not open"));
    }
    let seat = require_eligible_seat(table, from_seat, case_id).map_err(|r| inv_msg(case_id, r))?;
    if from_role != Some(seat.role()) {
        return Err(inv_msg(case_id, "from_role mismatch"));
    }
    let role = seat.role().clone();
    verify_message_decl(
        case_id,
        (to_role, message_kind, payload, rendered),
        spec,
        seams.0,
    )?;
    if table.batch_messages.contains_key(case_id) {
        return Err(inv_msg(case_id, "duplicate unconsumed message in batch"));
    }
    let batch_msg = BatchMessage {
        from_role: from_role.cloned(),
        message_kind: message_kind.clone(),
    };
    verify_message_not_bound_blocked((artifacts, table), (spec, case_id), &batch_msg, seams)?;
    table.batch_messages.insert(case_id.clone(), batch_msg);
    Ok(role)
}

fn verify_message_not_bound_blocked(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (spec, case_id): (&CasesSpec, &CaseId),
    msg: &BatchMessage,
    (validators, evaluators): CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    if rec.pending_bound.is_some() {
        return Ok(());
    }
    let proto = proto_for(spec, &rec.snapshot.protocol)?;
    let inputs = NeedInputs {
        message: Some(msg),
        ..NeedInputs::default()
    };
    let mut eval = PeerEval::Case(validators, evaluators);
    if let Some(step) = select_message_step((artifacts, table), proto, rec, inputs, &mut eval)
        && step_bound_blocked(rec, step)
    {
        return Err(ReplayError::InvalidBound {
            case_id: case_id.as_str().to_owned(),
            reason: format!("message selects bound-blocked step {}", step.name),
        });
    }
    Ok(())
}

fn verify_message_decl(
    case_id: &CaseId,
    (to_role, kind, payload, rendered): (&RoleName, &MessageKindName, &DataMap, &str),
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    if !spec.roles().contains_key(to_role) {
        return Err(inv_msg(case_id, format!("unknown to_role {to_role}")));
    }
    let decl = spec
        .messages()
        .get(kind)
        .ok_or_else(|| inv_msg(case_id, format!("unknown message kind {kind}")))?;
    let errs = validate_data_map(&decl.payload_schema, payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(inv_msg(case_id, join_display(errs)));
    }
    let expected = decl
        .parsed_template
        .render_with_validators(payload, &decl.payload_schema, spec.schemas(), validators)
        .map_err(|r| inv_msg(case_id, r))?;
    if expected != rendered {
        return Err(inv_msg(case_id, "rendered text does not match template"));
    }
    Ok(())
}

pub(super) fn has_open_children(table: &CaseTable, parent: &CaseRecord) -> bool {
    parent.children.iter().any(|cid| {
        table.cases.get(cid).is_some_and(|c| {
            matches!(
                c.snapshot.phase,
                CasePhase::Open | CasePhase::FinalPendingEffects
            )
        })
    })
}
