use super::lib::{case_title, iso};
use super::status::format_missing_need_scoped;
use crate::doc::{
    Child, ShowBindingDoc, ShowBriefFieldDoc, ShowCaseDoc, ShowDebtDoc, ShowDoc, ShowMessageDoc,
    ShowOptionalStepDoc, ShowReplyDoc, ShowSeatDoc, ShowSeatLabelDoc, ShowWaitingDoc, ViewDoc,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{
    BriefCaseGuide, CasePhase, CaseProgress, CaseSnapshot, DebtSubject, OpenDebt, OptionalStep,
    ReplayedWorld, SeatDelivery, SeatMessage, answer_instructions,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, ExactJson, FieldName, Instructions, LabelValue, NeedSpec, RoleName,
    canonicalize_json, sha256_hex,
};
use telar_core::seat::{SeatId, SeatKey, SeatPhase, SeatRecord, SeatView};
use telar_core::world::TimestampMs;

const WHAT_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowMode {
    Compact,
    Full,
}

#[derive(Debug)]
pub struct ShowInputs<'a> {
    pub instance: String,
    pub world: &'a ReplayedWorld,
    pub seat_id: &'a SeatId,
    pub sections: BTreeMap<CaseId, Vec<ViewDoc>>,
    pub stranded: BTreeMap<CaseId, String>,
    pub now: TimestampMs,
    pub mode: ShowMode,
}

#[must_use]
pub fn show(inputs: &ShowInputs<'_>) -> Option<ShowDoc> {
    let seat = inputs.world.seats().get(inputs.seat_id)?;
    let full = inputs.mode == ShowMode::Full;
    let role_guide = role_guide_text(inputs.world, inputs.seat_id);
    let seat_doc = build_seat_doc(seat, role_guide.as_deref().map_or(0, str::len));
    let raw_debts = inputs.world.seat_debts(inputs.seat_id);
    let debts: Vec<ShowDebtDoc> = raw_debts
        .iter()
        .filter_map(|debt| build_debt_doc(inputs, seat, debt))
        .collect();
    let optional_steps: Vec<ShowOptionalStepDoc> = inputs
        .world
        .seat_optional_steps(inputs.seat_id)
        .iter()
        .map(build_optional_step)
        .collect();
    let unread: Vec<ShowMessageDoc> = inputs
        .world
        .seat_messages(inputs.seat_id)
        .iter()
        .filter(|m| m.is_actionable_unread())
        .map(build_unread_message)
        .collect();
    let replies: Vec<ShowReplyDoc> = (inputs.world.seat_replies(inputs.seat_id).iter())
        .map(|r| ShowReplyDoc {
            id: r.id.as_str().to_owned(),
            ask_id: r.ask_id.as_str().to_owned(),
            question: r.question.clone(),
            answer: r.answer.clone(),
        })
        .collect();
    let digest = compute_show_digest(inputs.seat_id, raw_debts, (&unread, &replies));
    let debt_cases: BTreeSet<&CaseId> = raw_debts.iter().map(OpenDebt::case_id).collect();
    let waiting = build_waiting_cases(inputs, seat, &debt_cases);
    let cases = full.then(|| build_visible_cases(inputs.world, inputs.seat_id));
    Some(ShowDoc {
        format: ShowDoc::FORMAT,
        instance: inputs.instance.clone(),
        digest,
        seat: seat_doc,
        debts,
        waiting,
        optional_steps,
        unread,
        replies,
        guide: full.then_some(role_guide).flatten(),
        cases,
    })
}

fn build_waiting_cases(
    inputs: &ShowInputs<'_>,
    seat: &SeatRecord,
    debt_cases: &BTreeSet<&CaseId>,
) -> Vec<ShowWaitingDoc> {
    let world = inputs.world;
    let Some(view) = world.seat_view(inputs.seat_id) else {
        return Vec::new();
    };
    let visible: BTreeSet<CaseId> = view.case_data().keys().cloned().collect();
    let mut out = Vec::new();
    for cid in &visible {
        let Some(snap) = world.cases().get(cid) else {
            continue;
        };
        if snap.phase() != CasePhase::Open
            || !waiting_case_matches_seat(world, inputs.seat_id, seat, snap)
        {
            continue;
        }
        let (missing, stuck) = if let Some(reason) = inputs.stranded.get(cid) {
            if debt_cases.contains(cid) {
                continue;
            }
            (reason.clone(), true)
        } else if let Some(CaseProgress::Waiting { missing, .. }) = world.case_progress(cid) {
            (
                format_missing_need_scoped(missing, Some(world), Some(&visible)),
                false,
            )
        } else {
            continue;
        };
        let (title, _) = case_title(world, snap);
        out.push(ShowWaitingDoc {
            case: snap.id().as_str().to_owned(),
            protocol: snap.protocol().as_str().to_owned(),
            state: snap.state().as_str().to_owned(),
            title,
            missing,
            stuck,
        });
    }
    out
}

fn waiting_case_matches_seat(
    world: &ReplayedWorld,
    seat_id: &SeatId,
    seat: &SeatRecord,
    snap: &CaseSnapshot,
) -> bool {
    let cid = snap.id();
    if world
        .active_wait(cid)
        .is_some_and(|w| &w.by_seat == seat_id)
    {
        return true;
    }
    let matches_binding = match seat.binding() {
        SeatKey::Case { case_id } => return case_id == cid,
        SeatKey::Field { field, value } => {
            snap.data().get(field.as_str()).and_then(ExactJson::as_str) == Some(value.as_str())
        }
        SeatKey::Ancestor { case_id, .. } => is_self_or_descendant(world, cid, case_id),
        SeatKey::All => true,
    };
    if !matches_binding {
        return false;
    }
    world.debts(cid).iter().any(|d| d.role() == seat.role())
        || outgoing_steps_mention_role(world, snap, seat.role())
}

fn is_self_or_descendant(world: &ReplayedWorld, start: &CaseId, ancestor: &CaseId) -> bool {
    let mut cur = Some(start);
    let mut hops = 0_usize;
    while let Some(cid) = cur {
        if cid == ancestor {
            return true;
        }
        hops = hops.saturating_add(1);
        if hops > world.cases().len() {
            return false;
        }
        cur = world.cases().get(cid).and_then(CaseSnapshot::parent);
    }
    false
}

fn outgoing_steps_mention_role(
    world: &ReplayedWorld,
    snap: &CaseSnapshot,
    role: &RoleName,
) -> bool {
    let Some(proto) = world
        .spec(snap.spec_version())
        .and_then(|s| s.protocols().get(snap.protocol()))
    else {
        return false;
    };
    proto
        .steps
        .iter()
        .filter(|s| &s.from == snap.state())
        .any(|s| s.needs.iter().any(|n| need_mentions_role(n, role)))
}

fn need_mentions_role(need: &NeedSpec, role: &RoleName) -> bool {
    match need {
        NeedSpec::Answer { roles, .. } => roles.contains(role),
        NeedSpec::Any { of } => of.iter().any(|sub| need_mentions_role(sub, role)),
        NeedSpec::Check { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Slot { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::BoundReached { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. } => false,
    }
}

fn build_seat_doc(seat: &SeatRecord, guide_bytes: usize) -> ShowSeatDoc {
    let phase = match seat.phase() {
        SeatPhase::Active => "active",
        SeatPhase::Closed => "closed",
    };
    ShowSeatDoc {
        id: seat.id().as_str().to_owned(),
        role: seat.role().as_str().to_owned(),
        binding: build_binding_doc(seat.binding()),
        labels: seat
            .labels()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
            .collect(),
        phase: phase.to_owned(),
        guide_bytes,
    }
}

fn build_binding_doc(binding: &SeatKey) -> ShowBindingDoc {
    match binding {
        SeatKey::Case { case_id } => ShowBindingDoc {
            kind: String::from("case"),
            case: Some(case_id.as_str().to_owned()),
            field: None,
            value: None,
            protocol: None,
        },
        SeatKey::All => ShowBindingDoc {
            kind: String::from("all"),
            case: None,
            field: None,
            value: None,
            protocol: None,
        },
        SeatKey::Field { field, value } => ShowBindingDoc {
            kind: String::from("field"),
            case: None,
            field: Some(field.as_str().to_owned()),
            value: Some(value.as_str().to_owned()),
            protocol: None,
        },
        SeatKey::Ancestor { protocol, case_id } => ShowBindingDoc {
            kind: String::from("ancestor"),
            case: Some(case_id.as_str().to_owned()),
            field: None,
            value: None,
            protocol: Some(protocol.as_str().to_owned()),
        },
    }
}

fn build_debt_doc(
    inputs: &ShowInputs<'_>,
    seat: &SeatRecord,
    debt: &OpenDebt,
) -> Option<ShowDebtDoc> {
    let full = inputs.mode == ShowMode::Full;
    let snap = inputs.world.cases().get(debt.case_id())?;
    let spec = inputs.world.spec(snap.spec_version());
    let case_id = snap.id().as_str().to_owned();
    let state_since = iso(inputs
        .world
        .case_state_since(snap.id())
        .unwrap_or(inputs.now));
    let (title, _) = case_title(inputs.world, snap);
    let data = inputs
        .world
        .seat_view(inputs.seat_id)
        .and_then(|v| v.case_data().get(snap.id()))
        .unwrap_or_else(|| snap.data());
    let (message, target) = debt_subject_parts(debt, &case_id);
    let guide_text = debt_guide_text(inputs.world, inputs.seat_id, snap.id());
    let guide_bytes = guide_text.as_deref().map_or(0, str::len);
    let reply = inputs
        .world
        .seat_brief(inputs.seat_id)
        .filter(|_| matches!(debt.subject(), DebtSubject::State))
        .and_then(|b| b.child_reply.as_ref());
    let fields = build_brief_fields(spec, seat, snap, data, reply);
    Some(ShowDebtDoc {
        case: case_id,
        protocol: snap.protocol().as_str().to_owned(),
        state: snap.state().as_str().to_owned(),
        state_since,
        title,
        role: debt.role().as_str().to_owned(),
        shape: debt.shape().as_str().to_owned(),
        variants: debt.variants().map(<[String]>::to_vec),
        waiting: debt.is_waiting(),
        message,
        seat_label: build_seat_label(debt),
        fields,
        sections: inputs.sections.get(snap.id()).cloned().unwrap_or_default(),
        children: build_debt_children(inputs.world, inputs.seat_id, snap.id()),
        answer_fields: spec.map_or_else(Vec::new, |s| {
            extract_answer_fields(&answer_instructions(s, debt))
        }),
        command: format!("telar answer {target}"),
        dry_run_command: format!("telar answer {target} answer.json --dry-run"),
        guide_bytes,
        guide: full.then_some(guide_text).flatten(),
    })
}

fn debt_subject_parts(debt: &OpenDebt, case_id: &str) -> (Option<String>, String) {
    match debt.subject() {
        DebtSubject::State => (None, case_id.to_owned()),
        DebtSubject::Message(mid) => (Some(mid.as_str().to_owned()), mid.as_str().to_owned()),
    }
}

fn build_seat_label(debt: &OpenDebt) -> Option<ShowSeatLabelDoc> {
    debt.seat_label().map(|lbl| ShowSeatLabelDoc {
        key: lbl.key().as_str().to_owned(),
        values: lbl.values().iter().map(|v| v.as_str().to_owned()).collect(),
    })
}

fn build_brief_fields(
    spec: Option<&CasesSpec>,
    seat: &SeatRecord,
    snap: &CaseSnapshot,
    data: &DataMap,
    reply: Option<&ExactJson>,
) -> Vec<ShowBriefFieldDoc> {
    let field_names: &[FieldName] = spec
        .and_then(|s| s.role_protocol_brief(seat.role(), snap.protocol()))
        .map(|b| b.fields.as_slice())
        .or_else(|| {
            spec.and_then(|s| s.protocols().get(snap.protocol()))
                .and_then(|p| p.display.as_ref())
                .map(|d| d.fields.as_slice())
        })
        .unwrap_or(&[]);
    let escape_command = format!("telar case {} --data", snap.id());
    let mut out = Vec::new();
    if let Some(value) = reply {
        out.push(ShowBriefFieldDoc {
            name: "childReply".to_owned(),
            value: value.to_value(),
            escape_command: "telar show --full --json".to_owned(),
        });
    }
    for field in field_names {
        if let Some(val) = data.get(field.as_str()) {
            out.push(ShowBriefFieldDoc {
                name: field.as_str().to_owned(),
                value: val.to_value(),
                escape_command: escape_command.clone(),
            });
        }
    }
    out
}

fn build_debt_children(world: &ReplayedWorld, seat_id: &SeatId, parent: &CaseId) -> Vec<Child> {
    let visible = world.seat_view(seat_id).map(SeatView::case_data);
    world
        .cases()
        .values()
        .filter(|child| {
            child.parent() == Some(parent) && visible.is_none_or(|vis| vis.contains_key(child.id()))
        })
        .map(|child| Child {
            case: child.id().as_str().to_owned(),
            protocol: child.protocol().as_str().to_owned(),
            state: child.state().as_str().to_owned(),
            phase: child.phase().as_str(),
            waiting: match world.case_progress(child.id()) {
                Some(CaseProgress::Actionable { roles, .. }) => {
                    roles.iter().next().map(|r| r.as_str().to_owned())
                }
                Some(CaseProgress::Waiting { .. } | CaseProgress::Idle { .. }) | None => None,
            },
        })
        .collect()
}

fn extract_answer_fields(inst: &Instructions) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for field in &inst.fields {
        let raw = field.path.as_str().trim_start_matches('/');
        if raw.is_empty() {
            continue;
        }
        let (head, rest) = match raw.split_once('/') {
            Some((h, r)) => (h, Some(r)),
            None => (raw, None),
        };
        if inst.tag.as_deref() == Some(head) {
            continue;
        }
        let label = if rest.is_none() && field.kind == "array" {
            format!("{head}[]")
        } else {
            head.to_owned()
        };
        if seen.insert(head.to_owned()) {
            out.push(label);
        }
    }
    out
}

fn build_optional_step(opt: &OptionalStep) -> ShowOptionalStepDoc {
    let command = if opt.is_withdraw {
        format!("telar withdraw {}", opt.case_id)
    } else {
        format!("telar answer {}", opt.case_id)
    };
    let what = opt.guide.as_deref().map_or_else(
        || {
            if opt.is_withdraw {
                format!("withdraw {} case", opt.protocol)
            } else if let Some(to) = &opt.to {
                format!("move {} to {to}", opt.protocol)
            } else {
                opt.step.as_str().to_owned()
            }
        },
        short_guide_line,
    );
    ShowOptionalStepDoc {
        role: opt.role.as_str().to_owned(),
        case: opt.case_id.as_str().to_owned(),
        protocol: opt.protocol.as_str().to_owned(),
        state: opt.state.as_str().to_owned(),
        step: opt.step.as_str().to_owned(),
        to: opt.to.as_ref().map(|s| s.as_str().to_owned()),
        what,
        command,
    }
}

fn short_guide_line(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut chars = first.chars();
    let head: String = chars.by_ref().take(WHAT_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_unread_message(msg: &SeatMessage) -> ShowMessageDoc {
    let (delivery, text, read) = match &msg.delivery {
        SeatDelivery::Delivered { rendered, read } => ("delivered", Some(rendered.clone()), *read),
        SeatDelivery::Withheld => ("withheld", None, false),
    };
    ShowMessageDoc {
        case: msg.case_id.as_str().to_owned(),
        message: msg.message.as_str().to_owned(),
        kind: msg.message_kind.as_str().to_owned(),
        ack: msg.ack.as_str().to_owned(),
        delivery: delivery.to_owned(),
        text,
        read,
        command: format!("telar read {}", msg.message),
    }
}

fn build_visible_cases(world: &ReplayedWorld, seat_id: &SeatId) -> Vec<ShowCaseDoc> {
    let Some(view) = world.seat_view(seat_id) else {
        return Vec::new();
    };
    view.case_data()
        .keys()
        .filter_map(|cid| {
            let snap = world.cases().get(cid)?;
            let (title, _) = case_title(world, snap);
            Some(ShowCaseDoc {
                case: snap.id().as_str().to_owned(),
                protocol: snap.protocol().as_str().to_owned(),
                state: snap.state().as_str().to_owned(),
                phase: snap.phase().as_str().to_owned(),
                parent: snap.parent().map(|p| p.as_str().to_owned()),
                title,
            })
        })
        .collect()
}

fn role_guide_text(world: &ReplayedWorld, seat_id: &SeatId) -> Option<String> {
    let brief = world.seat_brief(seat_id)?;
    brief
        .you
        .as_ref()
        .and_then(|y| y.guide.clone())
        .or_else(|| brief.guide.as_ref().and_then(|g| g.role.clone()))
}

fn debt_guide_text(world: &ReplayedWorld, seat_id: &SeatId, case_id: &CaseId) -> Option<String> {
    let case_guide = world
        .seat_brief(seat_id)?
        .guide
        .as_ref()?
        .cases
        .iter()
        .find(|g| &g.case_id == case_id)?;
    join_case_guide(case_guide)
}

fn join_case_guide(g: &BriefCaseGuide) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(pg) = &g.protocol_guide {
        parts.push(pg.clone());
    }
    for s in &g.steps {
        parts.push(format!("{}: {}", s.step, s.guide));
    }
    for c in &g.conditions {
        parts.push(format!("{} {}: {}", c.step, c.detail, c.guide));
    }
    for cl in &g.classes {
        parts.push(format!("{}: {}", cl.class, cl.guide));
    }
    for ct in &g.contracts {
        parts.push(format!("{}: {}", ct.shape, ct.guide));
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

fn compute_show_digest(
    seat_id: &SeatId,
    debts: &[OpenDebt],
    (unread, replies): (&[ShowMessageDoc], &[ShowReplyDoc]),
) -> String {
    let debt_items: Vec<Value> = debts.iter().map(digest_debt_value).collect();
    let reply_items = replies.iter().map(|r| json!({"reply": r.id}));
    let msg_items: Vec<Value> = unread
        .iter()
        .map(|m| {
            json!({
                "case": m.case,
                "message": m.message,
                "kind": m.kind,
                "ack": m.ack,
            })
        })
        .chain(reply_items)
        .collect();
    let payload = json!({
        "seat": seat_id.as_str(),
        "debts": debt_items,
        "unread": msg_items,
    });
    let canon = canonicalize_json(&payload).unwrap_or_else(|_| payload.to_string());
    sha256_hex(&canon)
}

fn digest_debt_value(debt: &OpenDebt) -> Value {
    let msg = match debt.subject() {
        DebtSubject::State => Value::Null,
        DebtSubject::Message(id) => Value::String(id.as_str().to_owned()),
    };
    let label = debt.seat_label().map(|l| {
        json!({
            "key": l.key().as_str(),
            "values": l.values().iter().map(LabelValue::as_str).collect::<Vec<_>>(),
        })
    });
    json!({
        "case": debt.case_id().as_str(),
        "role": debt.role().as_str(),
        "shape": debt.shape().as_str(),
        "variants": debt.variants(),
        "waiting": debt.is_waiting(),
        "message": msg,
        "seatLabel": label,
    })
}
