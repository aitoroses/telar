use super::{CaseSeatStatus, CaseStatus, StatusCaseInput, StatusCaseKind, TrailEngine};
use super::{InstallationHome, StatusRotatedDoc, seat_case_id};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{OpenDebt, SeatMessage};
use telar_core::protocol::{CaseId, RoleName};
use telar_core::seat::{SeatId, SeatRecord};
use telar_core::world::TimestampMs;
use telar_std::host::{
    RunnerState, SeatRunnerState, TurnPhase, TurnRecord, holder_rotations, merge_seat_holder,
};
use telar_view::doc::CaseStatusDoc;

pub(super) struct Seats {
    states: BTreeMap<SeatId, SeatRunnerState>,
    manual: BTreeSet<SeatId>,
    pub(super) rotated: Vec<StatusRotatedDoc>,
}

pub(super) fn read_seats(home: &InstallationHome, engine: &TrailEngine) -> Seats {
    let mut seats = Seats {
        states: BTreeMap::new(),
        manual: BTreeSet::new(),
        rotated: Vec::new(),
    };
    for (id, rec) in engine.seats() {
        if rec.as_active().is_none() {
            continue;
        }
        let state = home.read_seat_state(id.as_str()).unwrap_or_default();
        let holder = merge_seat_holder(rec.holder(), &state.runtime_state);
        if holder
            .get("runner")
            .is_some_and(|runner| runner == "manual")
        {
            seats.manual.insert(id.clone());
        }
        if let Some(rotations) = holder_rotations(&holder) {
            seats.rotated.push(StatusRotatedDoc {
                role: rec.role().as_str().to_owned(),
                case: seat_case_id(rec),
                rotations,
            });
        }
        seats.states.insert(id.clone(), state);
    }
    seats
}

#[derive(Default)]
pub(super) struct Coverage<'a> {
    pub(super) owing: Vec<CaseSeatStatus<'a>>,
    pub(super) manual: BTreeSet<RoleName>,
    pub(super) working: Working,
}

#[derive(Default)]
pub(in super::super) struct Working {
    pub(in super::super) roles: BTreeSet<String>,
    pub(in super::super) started: Option<TimestampMs>,
}

impl Working {
    pub(in super::super) fn add(&mut self, role: &RoleName, turn: &TurnRecord) {
        self.roles.insert(role.as_str().to_owned());
        let at = turn.started_at_ms.map(TimestampMs::new);
        self.started = match (self.started, at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }

    pub(in super::super) fn promoting(&self, status: &CaseStatus) -> Option<&Self> {
        (matches!(status, CaseStatus::Idle { .. }) && !self.roles.is_empty()).then_some(self)
    }
}

pub(super) fn by_case<'a>(
    engine: &TrailEngine,
    seats: &'a Seats,
    turns: &'a BTreeMap<String, TurnRecord>,
) -> BTreeMap<CaseId, Coverage<'a>> {
    let mut cases = BTreeMap::<CaseId, Coverage<'a>>::new();
    for (id, state) in &seats.states {
        let Some(rec) = engine.seats().get(id) else {
            continue;
        };
        let turn = turns.get(id.as_str());
        let debts = engine
            .seat_debts(id)
            .into_iter()
            .filter(OpenDebt::is_waiting)
            .map(|d| d.case_id().clone());
        let messages = engine
            .seat_messages(id)
            .into_iter()
            .filter(SeatMessage::is_actionable_unread)
            .map(|m| m.case_id);
        let mut owing = debts.collect::<BTreeSet<_>>();
        owing.extend(messages);
        for cid in owing {
            let active =
                turn.filter(|t| t.cases.is_empty() || t.cases.iter().any(|c| c == cid.as_str()));
            let entry = cases.entry(cid).or_default();
            if seats.manual.contains(id) {
                entry.manual.insert(rec.role().clone());
            }
            entry.owing.push(CaseSeatStatus {
                role: rec.role().clone(),
                seat: id.as_str(),
                runner_state: state.last_state,
                turn: active,
                last_reply: state.last_reply.as_deref(),
            });
        }
        index_working(&mut cases, state, turn, rec.role());
    }
    cases
}

fn index_working(
    cases: &mut BTreeMap<CaseId, Coverage<'_>>,
    state: &SeatRunnerState,
    turn: Option<&TurnRecord>,
    role: &RoleName,
) {
    let Some(live) = live_turn(state, turn) else {
        return;
    };
    for case in &state.in_flight_cases {
        if live.cases.contains(case)
            && let Ok(cid) = CaseId::new(case)
        {
            let entry = cases.entry(cid).or_default();
            if entry.owing.iter().any(|seat| seat.seat == live.seat) {
                continue;
            }
            entry.working.add(role, live);
        }
    }
}

pub(in super::super) fn live_turn<'t>(
    state: &SeatRunnerState,
    turn: Option<&'t TurnRecord>,
) -> Option<&'t TurnRecord> {
    turn.filter(|t| {
        !t.standing_only && t.phase == TurnPhase::Woken && state.last_state == RunnerState::Working
    })
}

pub(in super::super) type SeatTurns<'a> = (
    &'a BTreeMap<String, SeatRunnerState>,
    &'a BTreeMap<String, TurnRecord>,
);
pub(in super::super) fn read_case_states(
    home: &InstallationHome,
    active: &BTreeSet<String>,
) -> BTreeMap<String, SeatRunnerState> {
    active
        .iter()
        .filter_map(|sid| Some((sid.clone(), home.read_seat_state(sid).ok()?)))
        .collect()
}

pub(in super::super) fn case_replies(
    states: &BTreeMap<String, SeatRunnerState>,
) -> BTreeMap<String, String> {
    states
        .iter()
        .filter_map(|(sid, state)| Some((sid.clone(), state.last_reply.clone()?)))
        .collect()
}

pub(in super::super) fn case_activity(
    seats: &BTreeMap<SeatId, SeatRecord>,
    cid: &CaseId,
    (states, turns): SeatTurns<'_>,
    owing: &[CaseSeatStatus<'_>],
) -> Working {
    let mut working = Working::default();
    for (sid, state) in states {
        let rec = SeatId::new(sid).ok().and_then(|id| seats.get(&id));
        let case = cid.as_str();
        if let (Some(rec), Some(live)) = (rec, live_turn(state, turns.get(sid)))
            && state.in_flight_cases.iter().any(|c| c == case)
            && live.cases.iter().any(|c| c == case)
            && !owing.iter().any(|s| s.seat == sid)
        {
            working.add(rec.role(), live);
        }
    }
    working
}

pub(in super::super) fn running_doc(working: &Working) -> CaseStatusDoc {
    CaseStatusDoc {
        kind: String::from("running"),
        roles: working.roles.iter().cloned().collect(),
        ..CaseStatusDoc::default()
    }
}

pub(super) fn can_wait(status: &CaseStatus, seats: &[CaseSeatStatus<'_>]) -> bool {
    !matches!(status, CaseStatus::YourTurn(_))
        && !seats
            .iter()
            .any(|s| s.turn.is_some_and(|t| t.phase == TurnPhase::Woken))
}
pub(super) fn has_work(engine: &TrailEngine, cases: &[StatusCaseInput]) -> bool {
    cases
        .iter()
        .any(|c| !matches!(c.kind, StatusCaseKind::Idle))
        || engine.awaited_checks().iter().any(|c| !c.advisory())
        || !engine.pending_actions().is_empty()
        || engine.next_deadline().is_some()
}
pub(super) fn status_runner_error_code(code: &str) -> &'static str {
    match code {
        "HANDLER_ERROR" => "HANDLER_ERROR",
        "INVALID_RUNNER_OUTPUT" => "INVALID_RUNNER_OUTPUT",
        "RUNNER_NOT_FOUND" => "RUNNER_NOT_FOUND",
        "GRANT_REFUSED" => "GRANT_REFUSED",
        "FILES_ERROR" => "FILES_ERROR",
        "SECRET_NOT_GRANTED" => "SECRET_NOT_GRANTED",
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_ERROR" => "SECRET_ERROR",
        "GITHUB_AUTH_MISSING" => "GITHUB_AUTH_MISSING",
        "INVALID_NETWORK_REQUEST" => "INVALID_NETWORK_REQUEST",
        "NETWORK_ERROR" => "NETWORK_ERROR",
        "PROCESS_ERROR" => "PROCESS_ERROR",
        "INVALID_INPUT" => "INVALID_INPUT",
        "INVALID_SEATING" => "INVALID_SEATING",
        "INVALID_RUNNER" => "INVALID_RUNNER",
        "UNKNOWN_RUNNER" => "UNKNOWN_RUNNER",
        _ => "RUNNER_ERROR",
    }
}

#[cfg(test)]
mod tests {
    use super::{CaseId, RoleName, RunnerState, SeatRunnerState, TurnRecord, index_working};
    use std::collections::BTreeMap;

    #[test]
    fn work_after_reading_requires_a_matching_active_turn() {
        let role = RoleName::new("lead").unwrap();
        let state = SeatRunnerState {
            last_state: RunnerState::Working,
            in_flight_cases: vec![String::from("c-000001"), String::from("c-000002")],
            ..SeatRunnerState::default()
        };
        let turn: TurnRecord = serde_json::from_value(serde_json::json!({
            "seat":"s-000001", "thread":"t", "digest":"d", "toldTurn":"turn-1",
            "phase":"woken", "cases":["c-000002", "c-000003"], "startedAtMs":123
        }))
        .unwrap();
        let mut cases = BTreeMap::new();
        index_working(&mut cases, &state, None, &role);
        assert!(cases.is_empty());
        index_working(&mut cases, &SeatRunnerState::default(), Some(&turn), &role);
        assert!(cases.is_empty());
        index_working(&mut cases, &state, Some(&turn), &role);
        assert_eq!(cases.len(), 1);
        let active = &cases[&CaseId::new("c-000002").unwrap()];
        assert!(active.working.roles.contains("lead"));
        assert_eq!(active.working.started.unwrap().as_i64(), 123);
        assert!(active.owing.is_empty());
        assert!(active.manual.is_empty());
    }
}
