use super::acks::verify_miss_open;
use super::delivery::{
    MessageMeta, queue_seat_bound_deliveries, record_message_and_queue_deliveries,
};
use super::effects::{
    OpenDataProblem, admit_external_open_data, authorize_seat, resolve_effective_bounds,
};
use super::queries::role_view;
use super::steps::{
    NeedInputs, apply_bound_limit, apply_bound_resolved, apply_child_ended, apply_data_recorded,
    select_message_step, step_bound_blocked, verify_child_effect_open, verify_step_effect_message,
};
use super::{
    AnswerEvidence, BatchAnswer, BatchAuthorization, BatchMessage, BoundRule, CasePhase,
    CaseRecord, CaseSnapshot, CaseTable, DeliveryRule, OpenRules, ReplayError, TrackedRule,
    join_display, proto_for, require_pinned_case,
};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, ExactJson, FactId, JsonInteger, MessageKindName,
    ProtocolName, ProtocolSpec, RoleName, ValidatorRegistry, validate_data_map,
};
use crate::seat::{
    EligibleSeat, SeatBinding, SeatId, SeatLabels, SeatPhase, SeatRecord, ValidatedSeatBinding,
    ViewKind, seat_eligible_for_case,
};
use crate::trail::{AnswerShape, BoundResolution, Fact, MessageOrigin, OpenOrigin};
use crate::world::{SendOrigin, TimestampMs};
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
    spec: &CasesSpec,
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
    table.cases.insert(
        case_id.clone(),
        CaseRecord::new_open(snapshot, resolve_effective_bounds(proto, data), rules),
    );
    Ok(())
}

fn open_rules(
    spec: &CasesSpec,
    proto: &ProtocolSpec,
    fact: &Fact,
) -> Result<OpenRules, ReplayError> {
    let Fact::CaseOpened {
        case_id,
        links_bounds,
        tracks_delivery,
        send_origin,
        blind_case_bound,
        ..
    } = fact
    else {
        return Ok((BoundRule::PreT8a, DeliveryRule::PreT6a, BTreeSet::new()));
    };
    let bound_rule = match (*links_bounds, proto.links_bounds()) {
        (true, true) => BoundRule::Linked,
        (false, _) => BoundRule::PreT8a,
        (true, false) => {
            return Err(ReplayError::InvalidBound {
                case_id: case_id.as_str().to_owned(),
                reason: String::from("links_bounds on a protocol without linked bounds"),
            });
        }
    };
    let refuse = |reason: &str| ReplayError::InvalidDelivery {
        case_id: case_id.as_str().to_owned(),
        reason: reason.to_owned(),
    };
    let delivery_rule = match (*tracks_delivery, *send_origin, spec.hooks().send.is_some()) {
        (true, false, _) => DeliveryRule::Tracked(TrackedRule::PRE_ORIGIN),
        (true, true, _) => DeliveryRule::Tracked(TrackedRule::SEND_ORIGIN),
        (false, false, false) => DeliveryRule::PreT6a,
        (false, false, true) => {
            return Err(refuse("a case pinning hooks.send must track delivery"));
        }
        (false, true, _) => return Err(refuse("send_origin requires tracks_delivery")),
    };
    let case_bound_roles = if *blind_case_bound {
        blind_roles(spec, proto)
    } else {
        BTreeSet::new()
    };
    Ok((bound_rule, delivery_rule, case_bound_roles))
}

fn blind_roles(spec: &CasesSpec, proto: &ProtocolSpec) -> BTreeSet<RoleName> {
    let blind = |role: &&RoleName| {
        role_view(spec, proto, role).is_some_and(|view| view.kind() == ViewKind::Blind)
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
        OpenOrigin::External => prec.snapshot.phase == CasePhase::Open,
        OpenOrigin::ChildEffect { .. } => matches!(
            prec.snapshot.phase,
            CasePhase::Open | CasePhase::FinalPendingEffects
        ),
        OpenOrigin::AckMissed { .. } => false,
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
    match origin {
        OpenOrigin::External => {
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
        OpenOrigin::ChildEffect { .. } => verify_child_effect_open(table, fact),
        OpenOrigin::AckMissed { .. } => verify_miss_open(table, proto, fact),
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
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    (fact, fact_id): (&Fact, &FactId),
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    match fact {
        Fact::SeatBound {
            seat_id,
            role,
            binding,
            labels,
        } => apply_seat_bound(table, spec, (seat_id, role), (binding, labels)),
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
        Fact::AnswerRecorded { .. } => {
            apply_answer_recorded(table, spec, (fact, fact_id), validators)
        }
        Fact::AuthorizationRecorded { .. } => apply_auth_recorded(table, spec, fact),
        Fact::MessageRecorded { .. } => {
            apply_message_recorded(table, (spec, at), fact_id, fact, validators)
        }
        Fact::BoundLimitReached { .. } => apply_bound_limit(table, spec, fact),
        Fact::BoundResolved { .. } => apply_bound_resolved(table, spec, fact),
        Fact::ChildEnded { .. } => apply_child_ended(table, spec, fact),
        Fact::CaseDataRecorded { .. } => apply_data_recorded(table, spec, fact, validators),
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
        | Fact::AckMissOpenRefused { .. } => Ok(()),
    }
}

fn apply_seat_bound(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (seat_id, role): (&SeatId, &RoleName),
    (binding, labels): (&SeatBinding, &SeatLabels),
) -> Result<(), ReplayError> {
    if table.seats.contains_key(seat_id) {
        return Err(ReplayError::DuplicateSeat {
            seat_id: seat_id.as_str().to_owned(),
        });
    }
    if let SeatBinding::Case { case_id } = binding
        && !table.cases.contains_key(case_id)
    {
        return Err(ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let validated = ValidatedSeatBinding::new(role, binding.clone(), labels.clone(), spec)
        .map_err(|err| ReplayError::InvalidSeat {
            seat_id: seat_id.as_str().to_owned(),
            reason: err.to_string(),
        })?;
    table.seats.insert(
        seat_id.clone(),
        SeatRecord::new(seat_id.clone(), role.clone(), validated),
    );
    queue_seat_bound_deliveries(table, seat_id);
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
    Ok(())
}

type SeatsAndCases<'a, 'b> = (
    &'a BTreeMap<SeatId, SeatRecord>,
    &'b BTreeMap<CaseId, CaseRecord>,
);

fn require_eligible_seat<'a>(
    (seats, cases): SeatsAndCases<'a, '_>,
    seat_id: &SeatId,
    case_id: &CaseId,
) -> Result<EligibleSeat<'a>, String> {
    let case = cases
        .get(case_id)
        .map(CaseRecord::seating)
        .ok_or_else(|| format!("case {case_id} is unknown"))?;
    let active = seats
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
    let eligible = require_eligible_seat((&table.seats, &table.cases), seat_id, case_id)
        .map_err(|r| inv_ans(case_id, r))?;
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
    } = fact
    else {
        return Ok(());
    };
    require_pinned_case(table, case_id, spec.cases_hash())?;
    let seat = require_eligible_seat((&table.seats, &table.cases), by_seat, case_id)
        .map_err(|r| unj_auth(case_id, r))?;
    if seat.role() != by_role {
        return Err(unj_auth(
            case_id,
            format!("by_role {by_role} != {}", seat.role()),
        ));
    }
    let proof = authorize_seat(seat, class, &table.role_availability, spec)
        .map_err(|r| unj_auth(case_id, r))?;
    if proof.on_behalf_of != *on_behalf_of || table.batch_authorizations.contains_key(case_id) {
        return Err(unj_auth(
            case_id,
            "on_behalf_of mismatch or duplicate authorization",
        ));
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
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    fact_id: &FactId,
    fact: &Fact,
    validators: &ValidatorRegistry,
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
                table,
                spec,
                (case_id, from_seat, phase),
                (from_role.as_ref(), to_role, message_kind, payload, rendered),
                validators,
            )?,
        },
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

type DirectMsgTarget<'a> = (&'a CaseId, &'a SeatId, CasePhase);
type DirectMsgFields<'a> = (
    Option<&'a RoleName>,
    &'a RoleName,
    &'a MessageKindName,
    &'a DataMap,
    &'a str,
);

fn verify_direct_message_recorded(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (case_id, from_seat, phase): DirectMsgTarget<'_>,
    (from_role, to_role, message_kind, payload, rendered): DirectMsgFields<'_>,
    validators: &ValidatorRegistry,
) -> Result<RoleName, ReplayError> {
    if phase != CasePhase::Open {
        return Err(inv_msg(case_id, "case is not open"));
    }
    let seat = require_eligible_seat((&table.seats, &table.cases), from_seat, case_id)
        .map_err(|r| inv_msg(case_id, r))?;
    if from_role != Some(seat.role()) {
        return Err(inv_msg(case_id, "from_role mismatch"));
    }
    let role = seat.role().clone();
    verify_message_decl(
        case_id,
        (to_role, message_kind, payload, rendered),
        spec,
        validators,
    )?;
    if table.batch_messages.contains_key(case_id) {
        return Err(inv_msg(case_id, "duplicate unconsumed message in batch"));
    }
    let batch_msg = BatchMessage {
        from_role: from_role.cloned(),
        message_kind: message_kind.clone(),
    };
    verify_message_not_bound_blocked(table, spec, case_id, &batch_msg)?;
    table.batch_messages.insert(case_id.clone(), batch_msg);
    Ok(role)
}

fn verify_message_not_bound_blocked(
    table: &CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    msg: &BatchMessage,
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
    if let Some(step) = select_message_step(table, proto, rec, inputs)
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
