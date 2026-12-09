use super::exec::{
    ReplayDiff, ScenarioFailure, StepResult, data_map_value, resolve_case_alias,
    substitute_data_map,
};
use crate::loader::{
    DebtExpect, InstructionFieldExpect, InstructionsExpect, LoadedScenario, RoleDebts,
    ScenarioInput, ScenarioSeatBinding, ScenarioWaitTarget, ScriptedSeatReply, SeatDebtExpect,
    StepBind, StepExpect, ViewExpect,
};
use crate::matcher::{matches_subset, substitute_aliases};
use std::collections::BTreeMap;
use telar_core::case::{
    DebtReason, DebtSubject, Engine, EngineError, OpenCaseRequest, OpenDebt, ReplayedWorld,
    SendMessageRequest, answer_instructions,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, FactId, FieldInstruction, FieldName, MessageKindName,
    NonEmptyString, RoleName,
};
use telar_core::seat::{LEGACY_SCOPE_FIELD, SeatId, SeatKey, SeatPhase, SeatView};
use telar_core::trail::{Entry, Fact, TrailStore, WaitTarget};
use telar_core::world::ManualClock;
use telar_std::host::{RunnerReport, record_report};
use telar_store::sqlite::SqliteTrailStore;

type LiveEngine = Engine<SqliteTrailStore, ManualClock>;
type Aliases = BTreeMap<String, String>;

fn push_fail(
    failures: &mut Vec<ScenarioFailure>,
    idx: usize,
    check: String,
    msg: impl Into<String>,
) {
    failures.push(ScenarioFailure::new(idx, check, msg));
}

pub(super) fn resolve_seat_alias(alias_ref: &str, aliases: &Aliases) -> Option<SeatId> {
    SeatId::new(aliases.get(alias_ref.strip_prefix('$')?)?).ok()
}

pub(super) fn run_t5a_input(
    engine: &mut LiveEngine,
    idx: usize,
    input: &ScenarioInput,
    aliases: &mut Aliases,
) -> Option<StepResult> {
    if let Some(res) = run_case_action_input(engine, input, aliases) {
        return Some(res);
    }
    match input {
        ScenarioInput::Open { .. } => Some(run_open_t5a(engine, input, aliases)),
        ScenarioInput::BindSeat { .. } => Some(run_bind_seat(engine, input, aliases)),
        ScenarioInput::CloseSeat { seat_alias } => {
            Some(resolve_seat_alias(seat_alias, aliases).map_or_else(
                || StepResult::custom_err("UNKNOWN_SEAT", format!("unbound seat {seat_alias}")),
                |sid| StepResult::from_res(engine.close_seat(&sid)),
            ))
        }
        ScenarioInput::RunnerReport { seat_alias, report } => {
            Some(run_runner_report(engine, seat_alias, report, aliases))
        }
        ScenarioInput::RoleAvailability {
            role,
            available,
            reason,
        } => Some(StepResult::from_res(engine.set_role_availability(
            role.clone(),
            *available,
            reason.clone(),
        ))),
        ScenarioInput::Answer { .. } => Some(run_answer(engine, idx, input, aliases)),
        ScenarioInput::Read {
            seat_alias,
            message_alias,
        } => Some(run_read(engine, (seat_alias, message_alias), aliases)),
        ScenarioInput::Message { .. }
        | ScenarioInput::Wait { .. }
        | ScenarioInput::Withdraw { .. }
        | ScenarioInput::CheckEvent { .. }
        | ScenarioInput::ClockAt(_)
        | ScenarioInput::ClockAdvanceMs(_)
        | ScenarioInput::Cancel { .. }
        | ScenarioInput::Adopt { .. }
        | ScenarioInput::SourcePoll { .. }
        | ScenarioInput::Extension { .. }
        | ScenarioInput::Unsupported { .. } => None,
    }
}

fn run_case_action_input(
    engine: &mut LiveEngine,
    input: &ScenarioInput,
    aliases: &Aliases,
) -> Option<StepResult> {
    if let ScenarioInput::Message {
        case_alias,
        seat_alias,
        to_role,
        message_kind,
        payload,
    } = input
    {
        return Some(run_message(
            engine,
            (case_alias, seat_alias),
            (to_role, message_kind, payload),
            aliases,
        ));
    }
    if let ScenarioInput::Wait {
        case_alias,
        seat_alias,
        targets,
        reason,
    } = input
    {
        return Some(run_wait(
            engine,
            (case_alias, seat_alias),
            (targets, reason.as_ref()),
            aliases,
        ));
    }
    if let ScenarioInput::Withdraw {
        case_alias,
        seat_alias,
        reason,
    } = input
    {
        return Some(run_withdraw(
            engine,
            (case_alias, seat_alias),
            reason.as_ref(),
            aliases,
        ));
    }
    None
}

fn run_open_t5a(
    engine: &mut LiveEngine,
    input: &ScenarioInput,
    aliases: &mut Aliases,
) -> StepResult {
    let ScenarioInput::Open {
        protocol,
        parent,
        for_role,
        scope,
        data,
        alias,
    } = input
    else {
        return StepResult::custom_err("UNSUPPORTED", "expected open input");
    };
    let parent_id = match parent {
        None => None,
        Some(p) => match resolve_case_alias(p, aliases) {
            Some(id) => Some(id),
            None => return StepResult::custom_err("UNKNOWN_CASE", format!("unbound parent {p}")),
        },
    };
    let req = OpenCaseRequest {
        protocol: protocol.clone(),
        parent: parent_id,
        for_role: for_role.clone(),
        scope: scope.clone(),
        data: substitute_data_map(data, aliases),
    };
    match engine.open_case_with(req) {
        Ok(opened) => {
            if let Some(name) = alias {
                aliases.insert(name.clone(), opened.case_id.as_str().to_owned());
            }
            StepResult::ok(opened.entries)
        }
        Err(err) => StepResult::err(&err),
    }
}

fn run_runner_report(
    engine: &mut LiveEngine,
    seat_alias: &str,
    report: &RunnerReport,
    aliases: &Aliases,
) -> StepResult {
    resolve_seat_alias(seat_alias, aliases).map_or_else(
        || StepResult::custom_err("UNKNOWN_SEAT", format!("unbound seat {seat_alias}")),
        |sid| {
            StepResult::from_res(
                record_report(engine, &sid, report).map(|recorded| recorded.entries),
            )
        },
    )
}

fn run_bind_seat(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    input: &ScenarioInput,
    aliases: &mut BTreeMap<String, String>,
) -> StepResult {
    let ScenarioInput::BindSeat {
        role,
        binding,
        labels,
        alias,
    } = input
    else {
        return StepResult::custom_err("INTERNAL", "not a bind-seat input");
    };
    let resolved = match binding {
        ScenarioSeatBinding::Case { case_alias } => {
            let Some(case_id) = resolve_case_alias(case_alias, aliases) else {
                return StepResult::custom_err("UNKNOWN_CASE", format!("unbound {case_alias}"));
            };
            SeatKey::Case { case_id }
        }
        ScenarioSeatBinding::All => SeatKey::All,
        ScenarioSeatBinding::Field { field, value } => {
            let Ok(field) = FieldName::new(field.as_str()) else {
                return StepResult::custom_err("INVALID_FIELD", format!("bad field {field}"));
            };
            SeatKey::Field {
                field,
                value: value.clone(),
            }
        }
        ScenarioSeatBinding::Ancestor {
            protocol,
            case_alias,
        } => {
            let Some(case_id) = resolve_case_alias(case_alias, aliases) else {
                return StepResult::custom_err("UNKNOWN_CASE", format!("unbound {case_alias}"));
            };
            SeatKey::Ancestor {
                protocol: protocol.clone(),
                case_id,
            }
        }
    };
    match engine.bind_seat_with_labels(role.clone(), resolved, labels.clone()) {
        Ok(bound) => {
            aliases.insert(alias.to_owned(), bound.seat_id.as_str().to_owned());
            StepResult::ok(bound.entries)
        }
        Err(err) => StepResult::err(&err),
    }
}

type CaseSeatRes = Result<(CaseId, SeatId), Box<StepResult>>;

fn resolve_case_seat(
    case_alias: &str,
    seat_alias: &str,
    aliases: &BTreeMap<String, String>,
) -> CaseSeatRes {
    let cid = resolve_case_alias(case_alias, aliases).ok_or_else(|| {
        Box::new(StepResult::custom_err(
            "UNKNOWN_CASE",
            format!("unbound {case_alias}"),
        ))
    })?;
    let sid = resolve_seat_alias(seat_alias, aliases).ok_or_else(|| {
        Box::new(StepResult::custom_err(
            "UNKNOWN_SEAT",
            format!("unbound {seat_alias}"),
        ))
    })?;
    Ok((cid, sid))
}

fn resolve_message(alias_ref: &str, aliases: &Aliases) -> Result<FactId, Box<StepResult>> {
    alias_ref
        .strip_prefix('$')
        .and_then(|name| aliases.get(name))
        .and_then(|raw| FactId::new(raw).ok())
        .ok_or_else(|| {
            Box::new(StepResult::custom_err(
                "UNKNOWN_MESSAGE",
                format!("unbound {alias_ref}"),
            ))
        })
}

fn message_case(engine: &LiveEngine, message: &FactId) -> Option<CaseId> {
    let stored = engine.store().read_all().ok()?;
    stored.into_iter().find_map(|row| {
        let entry = row.check().ok()?;
        let recorded = matches!(entry.fact(), Fact::MessageRecorded { .. });
        (recorded && entry.id() == message)
            .then(|| entry.fact().case_id().cloned())
            .flatten()
    })
}

fn run_read(
    engine: &mut LiveEngine,
    (seat_alias, message_alias): (&str, &str),
    aliases: &Aliases,
) -> StepResult {
    let Some(sid) = resolve_seat_alias(seat_alias, aliases) else {
        return StepResult::custom_err("UNKNOWN_SEAT", format!("unbound {seat_alias}"));
    };
    let mid = match resolve_message(message_alias, aliases) {
        Ok(mid) => mid,
        Err(unbound) => return *unbound,
    };
    message_case(engine, &mid).map_or_else(
        || StepResult::custom_err("UNKNOWN_MESSAGE", format!("{mid} was never recorded")),
        |cid| StepResult::from_res(engine.record_read(&cid, &sid, &mid)),
    )
}

fn run_answer(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    idx: usize,
    input: &ScenarioInput,
    aliases: &BTreeMap<String, String>,
) -> StepResult {
    let ScenarioInput::Answer {
        case_alias,
        seat_alias,
        message_alias,
        payload,
    } = input
    else {
        return StepResult::custom_err("INTERNAL", "not an answer input");
    };
    let subject = message_alias
        .as_deref()
        .map_or(Ok(DebtSubject::State), |m| {
            resolve_message(m, aliases).map(DebtSubject::Message)
        });
    match (resolve_case_seat(case_alias, seat_alias, aliases), subject) {
        (Ok((cid, sid)), Ok(subject)) => {
            match engine
                .admit_answer(&cid, &sid, subject, &substitute_data_map(payload, aliases))
                .and_then(|admitted| engine.submit_answer(&sid, admitted))
            {
                Ok(entries) => StepResult::ok(entries),
                Err(ref err @ EngineError::InvalidAnswerShape { ref problems, .. }) => {
                    StepResult::custom_err_with_fields(
                        err.code(),
                        format!("steps[{idx}].input.payload: {err}"),
                        problems.iter().cloned().collect(),
                    )
                }
                Err(err) => StepResult::err(&err),
            }
        }
        (Err(e), _) | (_, Err(e)) => *e,
    }
}

fn run_wait(
    engine: &mut LiveEngine,
    (case_alias, seat_alias): (&str, &str),
    (targets, reason): (&[ScenarioWaitTarget], Option<&NonEmptyString>),
    aliases: &Aliases,
) -> StepResult {
    let (case_id, seat_id) = match resolve_case_seat(case_alias, seat_alias, aliases) {
        Ok(pair) => pair,
        Err(err) => return *err,
    };
    let mut resolved = Vec::with_capacity(targets.len());
    for target in targets {
        match target {
            ScenarioWaitTarget::Case { case_alias: alias } => {
                let Some(target_id) = resolve_case_alias(alias, aliases) else {
                    return StepResult::custom_err("UNKNOWN_CASE", format!("unbound {alias}"));
                };
                resolved.push(WaitTarget::Case { case_id: target_id });
            }
            ScenarioWaitTarget::Check { check, args } => {
                resolved.push(WaitTarget::Check {
                    check: check.clone(),
                    args: substitute_data_map(args, aliases),
                });
            }
        }
    }
    StepResult::from_res(engine.record_wait(&case_id, &seat_id, resolved, reason.cloned()))
}

fn run_withdraw(
    engine: &mut LiveEngine,
    (case_alias, seat_alias): (&str, &str),
    reason: Option<&NonEmptyString>,
    aliases: &Aliases,
) -> StepResult {
    match resolve_case_seat(case_alias, seat_alias, aliases) {
        Ok((case_id, seat_id)) => {
            StepResult::from_res(engine.withdraw_case(&case_id, &seat_id, reason.cloned()))
        }
        Err(err) => *err,
    }
}

fn run_message(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    (case_alias, seat_alias): (&str, &str),
    (to_role, message_kind, payload): (&RoleName, &MessageKindName, &DataMap),
    aliases: &BTreeMap<String, String>,
) -> StepResult {
    match resolve_case_seat(case_alias, seat_alias, aliases) {
        Ok((case_id, seat_id)) => StepResult::from_res(engine.send_message(SendMessageRequest {
            case_id,
            seat_id,
            to_role: to_role.clone(),
            message_kind: message_kind.clone(),
            payload: substitute_data_map(payload, aliases),
        })),
        Err(e) => *e,
    }
}

pub(super) fn resolve_step_binds(
    binds: &BTreeMap<String, StepBind>,
    entries: &[Entry],
    aliases: &mut BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut pending: Vec<(&String, &StepBind)> = binds
        .iter()
        .filter(|(name, _)| !aliases.contains_key(*name))
        .collect();
    loop {
        let mut progressed = false;
        let mut remaining = Vec::new();
        for (name, bind) in pending {
            if let Some(id) = match_step_bind(bind, entries, aliases) {
                aliases.insert(name.clone(), id);
                progressed = true;
            } else {
                remaining.push((name, bind));
            }
        }
        if !progressed || remaining.is_empty() {
            return remaining
                .into_iter()
                .map(|(n, b)| (n.clone(), format!("bind {n} matched no entry: {b:?}")))
                .collect();
        }
        pending = remaining;
    }
}

enum CaseFilter {
    Any,
    Match(CaseId),
}

impl CaseFilter {
    fn from_opt(opt: Option<&str>, aliases: &BTreeMap<String, String>) -> Option<Self> {
        match opt {
            None => Some(Self::Any),
            Some(a) => Some(Self::Match(resolve_case_alias(a, aliases)?)),
        }
    }

    fn matches(&self, actual: Option<&CaseId>) -> bool {
        match self {
            Self::Any => true,
            Self::Match(w) => actual == Some(w),
        }
    }
}

fn match_step_bind(
    bind: &StepBind,
    entries: &[Entry],
    aliases: &BTreeMap<String, String>,
) -> Option<String> {
    match bind {
        StepBind::Case { .. } => match_case_bind(bind, entries, aliases),
        StepBind::Seat { .. } => match_seat_bind(bind, entries, aliases),
        StepBind::Message { .. } => match_message_bind(bind, entries, aliases),
    }
}

fn match_message_bind(
    bind: &StepBind,
    entries: &[Entry],
    aliases: &BTreeMap<String, String>,
) -> Option<String> {
    let StepBind::Message { kind, case, index } = bind else {
        return None;
    };
    let want_case = CaseFilter::from_opt(case.as_deref(), aliases)?;
    let matches: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            let Fact::MessageRecorded {
                case_id,
                message_kind,
                ..
            } = e.fact()
            else {
                return None;
            };
            (message_kind == kind && want_case.matches(Some(case_id)))
                .then(|| e.id().as_str().to_owned())
        })
        .collect();
    pick_signed_index(&matches, *index)
}

fn match_case_bind(
    bind: &StepBind,
    entries: &[Entry],
    aliases: &BTreeMap<String, String>,
) -> Option<String> {
    let StepBind::Case {
        protocol,
        parent,
        for_role,
        scope,
        index,
    } = bind
    else {
        return None;
    };
    let want_parent = CaseFilter::from_opt(parent.as_deref(), aliases)?;
    let matches: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            let Fact::CaseOpened {
                case_id,
                protocol: fp,
                parent: fpar,
                for_role: frole,
                scope: fscope,
                ..
            } = e.fact()
            else {
                return None;
            };
            let ok = fp == protocol
                && want_parent.matches(fpar.as_ref())
                && for_role.as_ref().is_none_or(|w| frole.as_ref() == Some(w))
                && scope.as_ref().is_none_or(|w| fscope.as_ref() == Some(w));
            ok.then(|| case_id.as_str().to_owned())
        })
        .collect();
    pick_signed_index(&matches, *index)
}

fn match_seat_bind(
    bind: &StepBind,
    entries: &[Entry],
    aliases: &BTreeMap<String, String>,
) -> Option<String> {
    let StepBind::Seat {
        role,
        case,
        scope,
        index,
    } = bind
    else {
        return None;
    };
    let want_case = CaseFilter::from_opt(case.as_deref(), aliases)?;
    let matches: Vec<String> = entries
        .iter()
        .filter_map(|e| {
            let Fact::SeatBound {
                seat_id,
                role: fr,
                binding,
                ..
            } = e.fact()
            else {
                return None;
            };
            let case_ok = match &want_case {
                CaseFilter::Any => true,
                CaseFilter::Match(w) => {
                    matches!(binding, SeatKey::Case { case_id } if case_id == w)
                }
            };
            let scope_ok = scope
                .as_ref()
                .is_none_or(|ws| matches!(binding, SeatKey::Field { field, value } if field.as_str() == LEGACY_SCOPE_FIELD && value == ws));
            (fr == role && case_ok && scope_ok).then(|| seat_id.as_str().to_owned())
        })
        .collect();
    pick_signed_index(&matches, *index)
}

fn pick_signed_index(items: &[String], index: i64) -> Option<String> {
    let len = i64::try_from(items.len()).ok()?;
    let pos = if index < 0 {
        len.checked_add(index)?
    } else {
        index
    };
    items.get(usize::try_from(pos).ok()?).cloned()
}

struct ScriptedReplyPick {
    seat_id: SeatId,
    role: RoleName,
    reply_idx: usize,
    case_id: CaseId,
    subject: DebtSubject,
    payload: DataMap,
}

pub(super) fn drain_world_seats(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut LiveEngine,
    aliases: &Aliases,
    consumed: &mut BTreeMap<RoleName, Vec<bool>>,
) -> Result<Vec<Entry>, ScenarioFailure> {
    if scenario.world.seats.is_empty() {
        return Ok(Vec::new());
    }
    let max_replies: usize = scenario.world.seats.values().map(Vec::len).sum();
    let mut emitted = Vec::new();
    for _ in 0..=max_replies {
        let Some(pick) = next_scripted_reply(scenario, engine, aliases, consumed) else {
            return Ok(emitted);
        };
        match engine
            .admit_answer(
                &pick.case_id,
                &pick.seat_id,
                pick.subject.clone(),
                &pick.payload,
            )
            .and_then(|admitted| engine.submit_answer(&pick.seat_id, admitted))
        {
            Ok(entries) => emitted.extend(entries),
            Err(err) => {
                let path = format!("world.seats.{}[{}].payload", pick.role, pick.reply_idx);
                return Err(ScenarioFailure::new(
                    idx,
                    path.clone(),
                    format!(
                        "{path}: scripted {} on {} refused ({}): {err}",
                        pick.seat_id,
                        pick.case_id,
                        err.code()
                    ),
                ));
            }
        }
    }
    Err(ScenarioFailure::new(
        idx,
        "world.seats",
        format!("scripted seat drain loop exceeded {max_replies} scripted replies"),
    ))
}

fn next_scripted_reply(
    scenario: &LoadedScenario,
    engine: &LiveEngine,
    aliases: &Aliases,
    consumed: &mut BTreeMap<RoleName, Vec<bool>>,
) -> Option<ScriptedReplyPick> {
    let active: Vec<(SeatId, RoleName)> = engine
        .seats()
        .iter()
        .filter(|(_, s)| s.phase() == SeatPhase::Active)
        .map(|(id, s)| (id.clone(), s.role().clone()))
        .collect();
    for (seat_id, role) in active {
        let Some(replies) = scenario.world.seats.get(&role) else {
            continue;
        };
        let flags = consumed
            .entry(role.clone())
            .or_insert_with(|| vec![false; replies.len()]);
        for debt in engine.seat_answerable(&seat_id) {
            let Some(pos) = find_matching_reply(replies, flags, &debt, aliases) else {
                continue;
            };
            if let Some(slot) = flags.get_mut(pos) {
                *slot = true;
            }
            let reply = replies.get(pos)?;
            return Some(ScriptedReplyPick {
                seat_id,
                role,
                reply_idx: pos,
                case_id: debt.case_id().clone(),
                subject: debt.subject().clone(),
                payload: substitute_data_map(&reply.payload, aliases),
            });
        }
    }
    None
}

fn find_matching_reply(
    replies: &[ScriptedSeatReply],
    flags: &[bool],
    debt: &OpenDebt,
    aliases: &Aliases,
) -> Option<usize> {
    replies.iter().enumerate().position(|(i, r)| {
        !flags.get(i).copied().unwrap_or(true)
            && r.on_case
                .as_deref()
                .is_none_or(|c| resolve_case_alias(c, aliases).as_ref() == Some(debt.case_id()))
            && r.on_shape
                .as_deref()
                .is_none_or(|s| s == debt.shape().as_str())
    })
}

pub(super) fn check_t5a_expects(
    idx: usize,
    expect: &StepExpect,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    check_debts_expect(idx, &expect.debts, engine, aliases, failures);
    check_seat_debts_expect(idx, &expect.seat_debts, engine, aliases, failures);
    check_views_expect(idx, &expect.views, engine, aliases, failures);
}

const fn debt_reason_str(reason: Option<&DebtReason>) -> Option<&'static str> {
    match reason {
        Some(DebtReason::BoundReached { .. }) => Some("bound-reached"),
        None => None,
    }
}

fn check_debts_expect(
    idx: usize,
    expected: &BTreeMap<String, RoleDebts>,
    engine: &LiveEngine,
    aliases: &Aliases,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (alias, want_roles) in expected {
        let Some(cid) = resolve_case_alias(alias, aliases) else {
            push_fail(failures, idx, format!("debts.{alias}"), "case not found");
            continue;
        };
        let scope = engine.snapshot(&cid).and_then(|s| s.scope());
        let spec = engine
            .spec_for_case(&cid)
            .unwrap_or_else(|| engine.cases_spec());
        let actual = engine.debts(&cid);
        let want_count: usize = want_roles.values().map(Vec::len).sum();
        if actual.len() != want_count {
            push_fail(
                failures,
                idx,
                format!("debts.{alias}"),
                format!("expected {want_count} debts, got {actual:?}"),
            );
            continue;
        }
        let wants = want_roles
            .iter()
            .flat_map(|(role, list)| list.iter().map(move |want| (role, want)));
        for (role, want) in wants {
            let subject = want_subject(want, aliases);
            let found = actual.iter().any(|a| {
                a.role() == role
                    && Some(a.subject()) == subject.as_ref()
                    && debt_matches(spec, a, scope, want)
            });
            if !found {
                let msg = format!("expected {want:?} on {subject:?}, got {actual:?}");
                push_fail(failures, idx, format!("debts.{alias}.{role}"), msg);
            }
        }
    }
}

fn want_subject(want: &DebtExpect, aliases: &Aliases) -> Option<DebtSubject> {
    let Some(alias) = want.message.as_deref() else {
        return Some(DebtSubject::State);
    };
    resolve_message(alias, aliases)
        .ok()
        .map(DebtSubject::Message)
}

fn debt_matches(
    spec: &CasesSpec,
    actual: &OpenDebt,
    scope: Option<&str>,
    want: &DebtExpect,
) -> bool {
    if actual.shape().as_str() != want.shape
        || (want.scope.is_some() && scope != want.scope.as_deref())
    {
        return false;
    }
    if let Some(want_vars) = &want.variants {
        let mut sorted = want_vars.clone();
        sorted.sort();
        if actual.variants() != Some(sorted.as_slice()) {
            return false;
        }
    }
    if want.reason.is_some() && debt_reason_str(actual.reason()) != want.reason.as_deref() {
        return false;
    }
    want.instructions
        .as_ref()
        .is_none_or(|inst| instructions_match_subset(spec, actual, inst))
}

fn instructions_match_subset(spec: &CasesSpec, debt: &OpenDebt, want: &InstructionsExpect) -> bool {
    let actual = answer_instructions(spec, debt);
    want.fields.iter().all(|wf| {
        actual
            .fields
            .iter()
            .any(|af| one_inst_field_matches(wf, af))
    })
}

fn one_inst_field_matches(want: &InstructionFieldExpect, actual: &FieldInstruction) -> bool {
    want.path == actual.path.as_str()
        && want
            .description
            .as_deref()
            .is_none_or(|d| actual.description.as_ref().map(NonEmptyString::as_str) == Some(d))
        && want.kind.as_deref().is_none_or(|k| actual.kind == k)
        && want.required.is_none_or(|r| actual.required == r)
        && want.audience.is_none_or(|a| actual.audience == Some(a))
}

type SeatDebtKey = (String, String, Option<String>);

fn check_seat_debts_expect(
    idx: usize,
    expected: &BTreeMap<String, Vec<SeatDebtExpect>>,
    engine: &LiveEngine,
    aliases: &Aliases,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (alias, want_list) in expected {
        let Some(sid) = resolve_seat_alias(alias, aliases) else {
            push_fail(
                failures,
                idx,
                format!("seatDebts.{alias}"),
                "seat not found",
            );
            continue;
        };
        let mut act: Vec<SeatDebtKey> = engine
            .seat_debts(&sid)
            .into_iter()
            .map(|d| {
                (
                    d.case_id().as_str().to_owned(),
                    d.shape().as_str().to_owned(),
                    debt_reason_str(d.reason()).map(ToOwned::to_owned),
                )
            })
            .collect();
        act.sort();
        let mut exp: Vec<SeatDebtKey> = want_list
            .iter()
            .map(|w| {
                (
                    resolve_case_alias(&w.case_alias, aliases)
                        .map_or_else(|| w.case_alias.clone(), |id| id.as_str().to_owned()),
                    w.shape.clone(),
                    w.reason.clone(),
                )
            })
            .collect();
        exp.sort();
        if act != exp {
            push_fail(
                failures,
                idx,
                format!("seatDebts.{alias}"),
                format!("expected {exp:?}, got {act:?}"),
            );
        }
    }
}

fn check_views_expect(
    idx: usize,
    expected: &BTreeMap<String, ViewExpect>,
    engine: &LiveEngine,
    aliases: &Aliases,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (alias, want) in expected {
        let Some((sid, view)) = resolve_seat_alias(alias, aliases)
            .and_then(|sid| engine.seat_view(&sid).map(|view| (sid, view)))
        else {
            push_fail(failures, idx, format!("views.{alias}"), "view not found");
            continue;
        };
        check_one_view((idx, alias), want, (&view, engine), aliases, failures);
        check_view_guides(
            (idx, alias),
            &want.guides,
            (&sid, engine),
            aliases,
            failures,
        );
    }
}

fn check_one_view(
    (idx, alias): (usize, &str),
    want: &ViewExpect,
    (view, engine): (&SeatView, &Engine<SqliteTrailStore, ManualClock>),
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    let mut fail = |sub: &str, msg: String| {
        failures.push(ScenarioFailure::new(
            idx,
            format!("views.{alias}.{sub}"),
            msg,
        ));
    };
    for c in want.visible_cases.iter().flatten() {
        if !resolve_case_alias(c, aliases).is_some_and(|id| view.visible_cases().contains(&id)) {
            fail("visibleCases", format!("{c} not visible"));
        }
    }
    for c in want.hidden_cases.iter().flatten() {
        if resolve_case_alias(c, aliases).is_none_or(|id| view.visible_cases().contains(&id)) {
            fail("hiddenCases", format!("{c} visible"));
        }
    }
    for (c, pat) in &want.case_data {
        let resolved = substitute_aliases(pat, aliases);
        let snap = resolve_case_alias(c, aliases)
            .filter(|id| view.visible_cases().contains(id))
            .and_then(|id| engine.snapshot(&id));
        match snap {
            Some(s) if matches_subset(&data_map_value(s.data()), &resolved) => {}
            Some(s) => fail(
                &format!("caseData.{c}"),
                format!("{} != {resolved}", data_map_value(s.data())),
            ),
            None => fail(&format!("caseData.{c}"), String::from("not visible")),
        }
    }
}

fn check_view_guides(
    (idx, alias): (usize, &str),
    want: &BTreeMap<String, Vec<String>>,
    (sid, engine): (&SeatId, &LiveEngine),
    aliases: &Aliases,
    failures: &mut Vec<ScenarioFailure>,
) {
    let guides = engine.seat_brief(sid).and_then(|b| b.guide);
    for (c, wanted) in want {
        let shown: Vec<&str> = resolve_case_alias(c, aliases)
            .and_then(|id| guides.as_ref()?.cases.iter().find(|g| g.case_id == id))
            .map_or_else(Vec::new, |g| {
                g.steps.iter().map(|s| s.guide.as_str()).collect()
            });
        for guide in wanted {
            if !shown.contains(&guide.as_str()) {
                let check = format!("views.{alias}.guides.{c}");
                let msg = format!("{guide:?} not shown, shown {shown:?}");
                failures.push(ScenarioFailure::new(idx, check, msg));
            }
        }
    }
}

pub(super) fn verify_t5a_replay(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    replayed: &ReplayedWorld,
    diffs: &mut Vec<ReplayDiff>,
) {
    let mut push = |detail: String| diffs.push(ReplayDiff { detail });
    if engine.seats() != replayed.seats() {
        push(String::from("seats mismatch after replay"));
    }
    for cid in engine.snapshots().keys() {
        if engine.debts(cid).as_slice() != replayed.debts(cid) {
            push(format!("debts mismatch for case {cid}"));
        }
    }
    for sid in engine.seats().keys() {
        if engine.seat_debts(sid).as_slice() != replayed.seat_debts(sid) {
            push(format!("seat_debts mismatch for seat {sid}"));
        }
        if engine.seat_view(sid).as_ref() != replayed.seat_view(sid) {
            push(format!("seat_view mismatch for seat {sid}"));
        }
    }
}
