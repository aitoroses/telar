use super::inbox::record_withholding;
use super::{CasePhase, CaseRecord, CaseTable, DeliveryRule, HookArgs, ReplayError, TrackedRule};
use crate::protocol::{
    AckDecl, CaseId, CasesSpec, ExactJson, FactId, MessageKindName, NamespacedName, RoleName,
};
use crate::seat::{SeatId, seat_eligible_for_case};
use crate::trail::{Attempt, ExtensionObservation, ExtensionPoint, Fact, InputDigest};
use crate::world::{
    CaseSummary, SeatSummary, SendInput, SendOrigin, SendSubject, SendVerdict, TimestampMs,
};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckStatus {
    None,
    Open,
    Withheld,
    Met,
    Exhausted,
}

impl AckStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Open => "open",
            Self::Withheld => "withheld",
            Self::Met => "met",
            Self::Exhausted => "exhausted",
        }
    }
}

#[derive(Debug, Clone)]
pub(in crate::case) struct RecordedMessage {
    pub fact_id: FactId,
    pub to_role: RoleName,
    pub message_kind: MessageKindName,
    pub rendered: String,
    pub origin: SendOrigin,
    pub delivered_seats: BTreeSet<SeatId>,
    pub withheld_seats: BTreeSet<SeatId>,
    pub read_seats: BTreeSet<SeatId>,
    pub withheld_from: BTreeSet<SeatId>,
    pub current_attempt: Attempt,
    pub deadline_base_at: TimestampMs,
    pub ack_status: AckStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::case) struct PendingDelivery {
    pub case_id: CaseId,
    pub message: FactId,
    pub seat_id: SeatId,
    pub attempt: Attempt,
}

fn inv_del(case_id: &str, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidDelivery {
        case_id: case_id.to_owned(),
        reason: reason.into(),
    }
}

#[derive(Clone, Copy)]
pub(super) struct MessageMeta<'a> {
    pub fact_id: &'a FactId,
    pub case_id: &'a CaseId,
    pub to_role: &'a RoleName,
    pub message_kind: &'a MessageKindName,
    pub rendered: &'a str,
    pub origin: &'a SendOrigin,
    pub at: TimestampMs,
}

pub(super) fn record_message_and_queue_deliveries(
    table: &mut CaseTable,
    spec: &CasesSpec,
    meta: MessageMeta<'_>,
) {
    {
        let Some(rec) = table.cases.get_mut(meta.case_id) else {
            return;
        };
        if !matches!(rec.rules.version.delivery_rule(), DeliveryRule::Tracked(_)) {
            return;
        }
        let ack_status = match spec.effective_ack(rec.snapshot.protocol(), meta.message_kind) {
            AckDecl::None => AckStatus::None,
            AckDecl::Read { .. } | AckDecl::Answer { .. } => AckStatus::Open,
        };
        rec.messages.push(RecordedMessage {
            fact_id: meta.fact_id.clone(),
            to_role: meta.to_role.clone(),
            message_kind: meta.message_kind.clone(),
            rendered: meta.rendered.to_owned(),
            origin: meta.origin.clone(),
            delivered_seats: BTreeSet::new(),
            withheld_seats: BTreeSet::new(),
            read_seats: BTreeSet::new(),
            withheld_from: BTreeSet::new(),
            current_attempt: Attempt::FIRST,
            deadline_base_at: meta.at,
            ack_status,
        });
    }
    table.sync_open_acks(meta.case_id);
    let target = (meta.case_id, meta.fact_id);
    queue_message_deliveries(table, target, meta.to_role, Attempt::FIRST);
}

pub(super) fn queue_message_deliveries(
    table: &mut CaseTable,
    (case_id, message): (&CaseId, &FactId),
    to_role: &RoleName,
    attempt: Attempt,
) {
    let Some(case) = table.cases.get(case_id).map(CaseRecord::seating) else {
        return;
    };
    for (seat_id, seat) in &table.seats {
        if seat.role() != to_role {
            continue;
        }
        let eligible = seat
            .as_active()
            .and_then(|active| seat_eligible_for_case(active, case))
            .is_some();
        if eligible {
            table.pending_deliveries.push_back(PendingDelivery {
                case_id: case_id.clone(),
                message: message.clone(),
                seat_id: seat_id.clone(),
                attempt,
            });
        }
    }
}

pub(super) fn queue_seat_bound_deliveries(table: &mut CaseTable, seat_id: &SeatId) {
    let Some(seat) = table.seats.get(seat_id) else {
        return;
    };
    let Some(active) = seat.as_active() else {
        return;
    };
    let mut queued = Vec::new();
    for (case_id, rec) in &table.cases {
        if !matches!(rec.rules.version.delivery_rule(), DeliveryRule::Tracked(_)) {
            continue;
        }
        if seat_eligible_for_case(active, rec.seating()).is_none() {
            continue;
        }
        let open_case = rec.snapshot.phase() == CasePhase::Open;
        for msg in &rec.messages {
            let settled =
                msg.delivered_seats.contains(seat_id) || msg.withheld_seats.contains(seat_id);
            let owed = open_case || msg.ack_status == AckStatus::Open;
            if &msg.to_role == seat.role() && !settled && owed {
                queued.push(PendingDelivery {
                    case_id: case_id.clone(),
                    message: msg.fact_id.clone(),
                    seat_id: seat_id.clone(),
                    attempt: msg.current_attempt,
                });
            }
        }
    }
    table.pending_deliveries.extend(queued);
}

pub(super) fn build_message_send_input(
    table: &CaseTable,
    pending: &PendingDelivery,
) -> Option<SendInput> {
    let rec = table.cases.get(&pending.case_id)?;
    let msg = rec.messages.iter().find(|m| m.fact_id == pending.message)?;
    let origin = matches!(
        rec.rules.version.delivery_rule(),
        DeliveryRule::Tracked(TrackedRule {
            hook_args: HookArgs::WithOrigin,
            ..
        })
    )
    .then(|| msg.origin.clone());
    let subject = SendSubject::Message {
        message: msg.fact_id.clone(),
        message_kind: msg.message_kind.clone(),
        origin,
    };
    let to = (&pending.seat_id, &msg.to_role);
    build_send_input(table, &pending.case_id, to, subject, msg.rendered.clone())
}

pub(super) fn build_send_input(
    table: &CaseTable,
    case_id: &CaseId,
    (seat_id, to_role): (&SeatId, &RoleName),
    subject: SendSubject,
    rendered: String,
) -> Option<SendInput> {
    let rec = table.cases.get(case_id)?;
    let seat = table.seats.get(seat_id)?;
    let project = rec
        .snapshot
        .data()
        .get("project")
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    Some(SendInput {
        subject,
        case: CaseSummary {
            id: case_id.clone(),
            protocol: rec.snapshot.protocol().clone(),
            project,
            scope: rec.snapshot.scope().map(ToOwned::to_owned),
        },
        to_role: to_role.clone(),
        seat: SeatSummary {
            id: seat.id().clone(),
            role: seat.role().clone(),
            labels: seat
                .labels()
                .iter()
                .map(|(key, value)| (key.as_str().to_owned(), value.as_str().to_owned()))
                .collect(),
        },
        rendered,
    })
}

pub(super) fn apply_hook_observed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    obs: &ExtensionObservation,
) -> Result<(), ReplayError> {
    let ExtensionPoint::Hook(hook_name) = obs.point() else {
        return Ok(());
    };
    if spec.hooks().send.as_ref() != Some(hook_name) {
        return Err(inv_del(
            "",
            format!("unexpected send hook observation for {hook_name}"),
        ));
    }
    if table.pending_hook_observation.is_some() {
        return Err(inv_del("", "duplicate unconsumed send hook observation"));
    }
    table.pending_hook_observation = Some(obs.clone());
    Ok(())
}

pub(super) fn checked_hook_verdict(
    hook: &NamespacedName,
    obs: &ExtensionObservation,
    input: &SendInput,
) -> Result<SendVerdict, ReplayError> {
    let refuse = |reason: String| inv_del(input.case.id.as_str(), reason);
    let ExtensionPoint::Hook(name) = obs.point() else {
        return Err(refuse(String::from("not a send hook observation")));
    };
    if name != hook {
        return Err(refuse(format!(
            "unexpected send hook observation for {name}"
        )));
    }
    let digest = InputDigest::from_hook_args(&input.to_hook_args())
        .map_err(|err| refuse(err.to_string()))?;
    if obs.input_digest() != &digest {
        return Err(refuse(String::from(
            "hook input digest differs from the recorded one",
        )));
    }
    let wire = (obs.extensions().and_then(|ext| ext.entries().get(hook)))
        .ok_or_else(|| refuse(format!("hook observation missing verdict for {hook}")))?;
    SendVerdict::from_wire_value(wire).map_err(|err| refuse(err.to_string()))
}

type DeliveryParts<'a> = (&'a CaseId, &'a FactId, &'a SeatId, Attempt, SendVerdict);

fn extract_delivery_parts(fact: &Fact) -> Option<DeliveryParts<'_>> {
    match fact {
        Fact::MessageDelivered(d) => Some((
            d.case_id(),
            d.message(),
            d.seat_id(),
            d.attempt(),
            SendVerdict::Allow,
        )),
        Fact::MessageWithheld { .. } => withheld_parts(fact),
        Fact::CaseOpened { .. }
        | Fact::CaseMoved { .. }
        | Fact::ClockAdvanced { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::MessageRecorded { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ChildEnded { .. }
        | Fact::ExtensionObserved(_)
        | Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. } => None,
    }
}

fn withheld_parts(fact: &Fact) -> Option<DeliveryParts<'_>> {
    let Fact::MessageWithheld {
        case_id,
        message,
        seat_id,
        attempt,
        reason,
    } = fact
    else {
        return None;
    };
    Some((
        case_id,
        message,
        seat_id,
        *attempt,
        SendVerdict::Deny {
            reason: reason.clone(),
        },
    ))
}

pub(super) fn apply_delivery_fact(
    table: &mut CaseTable,
    spec: &CasesSpec,
    at: TimestampMs,
    fact: &Fact,
) -> Result<(), ReplayError> {
    apply_delivery_inner(table, Some(spec), at, fact)
}

pub(super) fn apply_projected_delivery_fact(
    table: &mut CaseTable,
    at: TimestampMs,
    fact: &Fact,
) -> Result<(), ReplayError> {
    apply_delivery_inner(table, None, at, fact)
}

fn verify_pending_delivery(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (case_id, message, seat_id, attempt, expected_verdict): DeliveryParts<'_>,
) -> Result<(), ReplayError> {
    let expected = table.pending_deliveries.pop_front().ok_or_else(|| {
        inv_del(
            case_id.as_str(),
            "delivery fact has no matching pending delivery",
        )
    })?;
    if &expected.case_id != case_id
        || &expected.message != message
        || &expected.seat_id != seat_id
        || expected.attempt != attempt
    {
        return Err(inv_del(
            case_id.as_str(),
            format!(
                "expected delivery for ({}, {}, {}, attempt {}), got ({case_id}, {message}, {seat_id}, attempt {attempt})",
                expected.case_id, expected.message, expected.seat_id, expected.attempt
            ),
        ));
    }
    verify_hook_match(table, spec, &expected, &expected_verdict)
}

fn apply_delivery_inner(
    table: &mut CaseTable,
    spec: Option<&CasesSpec>,
    at: TimestampMs,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Some(parts @ (case_id, message, seat_id, _, _)) = extract_delivery_parts(fact) else {
        return Ok(());
    };
    if let Some(spec) = spec {
        verify_pending_delivery(table, spec, parts)?;
    }
    record_withholding(table, fact);
    if let Some(rec) = table.cases.get_mut(case_id)
        && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == message)
    {
        if matches!(fact, Fact::MessageDelivered(_)) {
            msg.withheld_seats.remove(seat_id);
            msg.delivered_seats.insert(seat_id.clone());
            if msg.ack_status == AckStatus::Withheld {
                (msg.ack_status, msg.deadline_base_at) = (AckStatus::Open, at);
            }
        } else {
            msg.withheld_seats.insert(seat_id.clone());
            let settles = matches!(
                rec.rules.version.delivery_rule(),
                DeliveryRule::Tracked(TrackedRule {
                    withheld_owes_no_receipt: true,
                    ..
                })
            );
            if settles && msg.ack_status == AckStatus::Open && msg.delivered_seats.is_empty() {
                msg.ack_status = AckStatus::Withheld;
            }
        }
    }
    table.sync_open_acks(case_id);
    Ok(())
}

fn verify_hook_match(
    table: &mut CaseTable,
    spec: &CasesSpec,
    pending: &PendingDelivery,
    actual_verdict: &SendVerdict,
) -> Result<(), ReplayError> {
    let cid = pending.case_id.as_str();
    let Some(hook) = spec.hooks().send.as_ref() else {
        if table.pending_hook_observation.is_some() {
            return Err(inv_del(cid, "hook observation present without hooks.send"));
        }
        if *actual_verdict != SendVerdict::Allow {
            return Err(inv_del(cid, "message-withheld requires hooks.send"));
        }
        return Ok(());
    };
    let obs = table
        .pending_hook_observation
        .take()
        .ok_or_else(|| inv_del(cid, "delivery fact missing preceding send hook observation"))?;
    let input = build_message_send_input(table, pending)
        .ok_or_else(|| inv_del(cid, "cannot build send input for delivery"))?;
    if &checked_hook_verdict(hook, &obs, &input)? != actual_verdict {
        return Err(inv_del(
            cid,
            "delivery fact disagrees with send hook verdict",
        ));
    }
    Ok(())
}
