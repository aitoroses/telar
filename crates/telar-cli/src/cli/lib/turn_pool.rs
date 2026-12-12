#[cfg(not(test))]
use super::acp_client::run_acp_turn as drive_runtime_turn;
use super::acp_client::{AcpRunOut, AcpTurnHooks};
use super::config::ProfileConfig;
use super::home::InstallationHome;
use super::home::write_seat_state;
use super::host::HostMode;
use super::host_runner::ActiveSeatInfo;
#[cfg(test)]
use super::host_runner_test::crash_seam::drive_with_crash_plan as drive_runtime_turn;
use core::mem;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use telar_core::protocol::CaseId;
use telar_core::world::Clock;
use telar_powers::process::{CallDeadline, LiveGroup, StdioRequest};
use telar_std::host::{ActiveLease, SeatRunnerState, TurnRecord};

pub(super) type TurnLaunch = (Value, StdioRequest, Duration, Option<String>, String);

const CANCEL_GRACE: Duration = Duration::from_secs(2);
pub(super) const DETACH_WAIT: Duration = Duration::from_secs(1);
pub(super) const POLL_STEP: Duration = Duration::from_millis(25);

pub(super) struct WorkerTurn {
    pub home: InstallationHome,
    pub seat: String,
    pub profile_key: String,
    pub state: SeatRunnerState,
    pub rec: TurnRecord,
}

pub(super) struct TurnMeta {
    pub seat: ActiveSeatInfo,
    pub profile: ProfileConfig,
    pub attempted: BTreeSet<String>,
    pub prev: Option<TurnRecord>,
    pub digest: String,
    pub sref: Option<String>,
    pub turns_before: u64,
    pub start_seq: u64,
    pub woken: Vec<CaseId>,
    pub lease: Option<ActiveLease>,
}

pub(super) struct WorkerDone {
    pub state: SeatRunnerState,
    pub rec: TurnRecord,
    pub out: Result<AcpRunOut, String>,
}

pub(super) enum TurnEnd {
    Done(Box<WorkerDone>),
    Detached(Option<u32>),
}

struct InFlight {
    meta: TurnMeta,
    cancel: Arc<OnceLock<CallDeadline>>,
    group: Arc<OnceLock<LiveGroup>>,
    abandoned: Arc<AtomicBool>,
    deadline: CallDeadline,
    killed: bool,
    torn: Option<i64>,
    handle: JoinHandle<WorkerDone>,
}

impl InFlight {
    fn due(&self) -> Option<Duration> {
        match self.cancel.get() {
            None => Some(self.deadline.remaining()),
            Some(grace) if !grace.is_expired() => Some(grace.remaining()),
            Some(_) if !self.killed && self.group.get().is_some() => Some(POLL_STEP),
            Some(_) => None,
        }
    }

    fn tear_down(&mut self, now: i64) {
        match self.group.get() {
            Some(group) if !self.killed && group.kill() => {
                self.killed = true;
                self.torn = Some(now);
            }
            Some(_) => {}
            None => {
                let _ = self.torn.get_or_insert(now);
            }
        }
    }

    fn abandon(&self) -> Option<u32> {
        self.abandoned.store(true, Ordering::SeqCst);
        let group = self.group.get()?;
        let _signalled = group.kill();
        Some(group.pgid())
    }

    fn stuck(&self, now: i64) -> bool {
        let unreaped = self.group.get().is_none_or(|group| group.exit().is_none());
        let wait = i64::try_from(DETACH_WAIT.as_millis()).unwrap_or(i64::MAX);
        let waited = self.torn.is_some_and(|t| now >= t.saturating_add(wait));
        unreaped && waited && !self.handle.is_finished()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewTurns {
    Start,
    Hold,
}

pub(super) struct TurnPool {
    turns: BTreeMap<String, InFlight>,
    detached: BTreeSet<String>,
    done_tx: Sender<()>,
    done_rx: Receiver<()>,
    new_turns: NewTurns,
    mode: HostMode,
}

impl Default for TurnPool {
    fn default() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            turns: BTreeMap::new(),
            detached: BTreeSet::new(),
            done_tx,
            done_rx,
            new_turns: NewTurns::Start,
            mode: HostMode::Loop,
        }
    }
}

impl TurnPool {
    pub(super) fn start(
        &mut self,
        meta: TurnMeta,
        turn: WorkerTurn,
        (pv, req, deadline, sref, prompt): TurnLaunch,
    ) -> Result<(), String> {
        let (cancel, group) = (Arc::new(OnceLock::new()), Arc::new(OnceLock::new()));
        let abandoned = Arc::new(AtomicBool::new(false));
        let (seat, done) = (turn.seat.clone(), self.done_tx.clone());
        let mut hooks = WorkerHooks {
            turn,
            cancel: Arc::clone(&cancel),
            group: Arc::clone(&group),
            abandoned: Arc::clone(&abandoned),
        };
        let handle = thread::Builder::new()
            .name(format!("telar-turn-{seat}"))
            .spawn(move || {
                let call = ((&pv, &req), (sref.as_deref(), prompt.as_str()));
                let out = drive_runtime_turn(call.0, call.1, &mut hooks);
                done.send(()).unwrap_or_default();
                let WorkerTurn { state, rec, .. } = hooks.turn;
                WorkerDone { state, rec, out }
            })
            .map_err(|e| format!("HOST_ERROR: cannot start the turn of {seat}: {e}"))?;
        let entry = InFlight {
            meta,
            cancel,
            group,
            abandoned,
            deadline: CallDeadline::start(deadline),
            killed: false,
            torn: None,
            handle,
        };
        self.turns.insert(seat, entry);
        Ok(())
    }

    pub(super) fn contains(&self, seat: &str) -> bool {
        self.turns.contains_key(seat) || self.detached.contains(seat)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    pub(super) fn is_holding(&self) -> bool {
        self.new_turns == NewTurns::Hold
    }

    pub(super) const fn hold(&mut self, new_turns: NewTurns) -> NewTurns {
        mem::replace(&mut self.new_turns, new_turns)
    }

    pub(super) const fn mode(&self) -> HostMode {
        self.mode
    }

    pub(super) const fn set_mode(&mut self, mode: HostMode) -> HostMode {
        mem::replace(&mut self.mode, mode)
    }

    pub(super) fn cancel(&self, seat: &str) -> bool {
        let turn = self.turns.get(seat);
        turn.map(|t| t.cancel.get_or_init(|| CallDeadline::start(CANCEL_GRACE)))
            .is_some()
            || self.detached.contains(seat)
    }

    pub(super) fn join_all(&mut self, clock: &dyn Clock) {
        while !self.turns.is_empty() {
            self.wait(POLL_STEP);
            drop(self.take_finished(clock));
        }
    }

    pub(super) fn enforce(&mut self, clock: &dyn Clock) {
        let now = clock.now_utc_ms().as_i64();
        let overdue: Vec<String> = self
            .turns
            .iter()
            .filter(|(_, turn)| turn.cancel.get().is_none() && turn.deadline.is_expired())
            .map(|(seat, _)| seat.clone())
            .collect();
        for seat in overdue {
            let _cancelled = self.cancel(&seat);
        }
        for turn in self.turns.values_mut() {
            if turn.cancel.get().is_some_and(CallDeadline::is_expired) {
                turn.tear_down(now);
            }
        }
    }

    pub(super) fn next_due(&self) -> Option<Duration> {
        self.turns.values().filter_map(InFlight::due).min()
    }

    pub(super) fn running(&self) -> Vec<(String, u64)> {
        self.turns
            .iter()
            .map(|(seat, turn)| (seat.clone(), turn.meta.start_seq))
            .collect()
    }

    pub(super) fn leases_mut(&mut self) -> impl Iterator<Item = (&str, &mut ActiveLease)> {
        self.turns
            .iter_mut()
            .filter_map(|(seat, turn)| Some((seat.as_str(), turn.meta.lease.as_mut()?)))
    }

    pub(super) fn take_finished(&mut self, clock: &dyn Clock) -> Vec<(TurnMeta, TurnEnd)> {
        self.enforce(clock);
        let now = clock.now_utc_ms().as_i64();
        let ended: Vec<String> = self
            .turns
            .iter()
            .filter(|(_, turn)| turn.handle.is_finished() || turn.stuck(now))
            .map(|(seat, _)| seat.clone())
            .collect();
        let mut out = Vec::new();
        for (seat, turn) in ended
            .into_iter()
            .filter_map(|s| self.turns.remove_entry(&s))
        {
            if turn.handle.is_finished() {
                match turn.handle.join() {
                    Ok(done) => out.push((turn.meta, TurnEnd::Done(Box::new(done)))),
                    Err(payload) => panic::resume_unwind(payload),
                }
            } else {
                let pgid = turn.abandon();
                self.detached.insert(seat);
                out.push((turn.meta, TurnEnd::Detached(pgid)));
            }
        }
        out
    }

    pub(super) fn wait(&self, step: Duration) {
        self.done_rx.recv_timeout(step).unwrap_or_default();
    }
}

struct WorkerHooks {
    turn: WorkerTurn,
    cancel: Arc<OnceLock<CallDeadline>>,
    group: Arc<OnceLock<LiveGroup>>,
    abandoned: Arc<AtomicBool>,
}

impl WorkerHooks {
    fn save(&mut self, change: impl FnOnce(&mut SeatRunnerState)) -> Result<(), String> {
        let prev = self.turn.state.clone();
        change(&mut self.turn.state);
        let saved = write_seat_state(&self.turn.home, &self.turn.seat, &self.turn.state);
        saved.inspect_err(|_| self.turn.state = prev)
    }
}

impl AcpTurnHooks for WorkerHooks {
    fn on_before_spawn(&mut self) -> Result<(), String> {
        let state = &self.turn.state;
        if state.launch_unresolved || state.active_pgid.is_some() {
            return Err("ACP_LAUNCH_BLOCKED: previous turn exit is unproven".into());
        }
        self.save(|s| s.launch_unresolved = true)
    }

    fn on_spawn_failed(&mut self) -> Result<(), String> {
        self.save(|s| s.launch_unresolved = false)
    }

    fn on_spawn(&mut self, group: &LiveGroup) -> Result<(), String> {
        drop(self.group.set(group.clone()));
        if self.abandoned.load(Ordering::SeqCst) {
            return Err("ACP_DETACHED: the host stopped waiting before the spawn".into());
        }
        self.turn.state.active_pgid = Some(group.pgid());
        self.save(|s| s.launch_unresolved = false)
    }

    fn on_group_gone(&mut self) -> Result<(), String> {
        self.save(|s| (s.active_pgid, s.launch_unresolved) = (None, false))
    }

    fn on_session(&mut self, sid: &str) -> Result<(), String> {
        let key = self.turn.profile_key.clone();
        self.save(|s| drop(s.profile_sessions.insert(key, sid.to_owned())))?;
        sid.clone_into(&mut self.turn.rec.thread);
        self.turn.home.write_turn(&self.turn.rec)
    }

    fn cancel_requested(&self) -> bool {
        self.cancel.get().is_some()
    }
}
