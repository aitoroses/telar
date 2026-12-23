#[cfg(not(test))]
use super::acp_client::run_acp_turn as drive_runtime_turn;
use super::acp_client::{AcpRunOut, AcpTurnHooks, OpenAdapter};
use super::config::{ProfileConfig, SeatingConfig};
use super::conversation_auth::{Binding, nonce_hex};
use super::conversation_echo::EchoWitness;
use super::conversation_requests::{ConversationRequests, SubmitLink};
#[cfg(test)]
use super::crash_seam_test::crash_seam::drive_with_crash_plan as drive_runtime_turn;
use super::home::InstallationHome;
use super::host::HostMode;
use super::host_runner::{ActiveSeatInfo, TurnGuard};
use super::seat_state::{is_seat_busy, is_seat_local, write_seat_state, write_seat_state_while};
#[cfg(test)]
use super::turn_pool_test::write_gate::stall_write;
use core::mem;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
type FinishNotify = Arc<Mutex<Option<Sender<()>>>>;
use std::thread::{self, JoinHandle};
use telar_core::case::Engine;
use telar_core::protocol::CaseId;
use telar_core::seat::SeatId;
use telar_core::world::ManualClock;
use telar_powers::process::{
    CallDeadline, GroupExit, LiveGroup, Monotonic, StdioRequest, Stopwatch, is_pgid_gone,
};
use telar_std::host::{ActiveLease, SeatRunnerState, TurnRecord};
use telar_store::sqlite::SqliteTrailStore;

pub(super) type TurnLaunch = (
    Value,
    StdioRequest,
    Duration,
    Option<String>,
    Option<String>,
);

const CANCEL_GRACE: Duration = Duration::from_secs(2);
pub(super) const DETACH_WAIT: Duration = Duration::from_secs(1);
pub(super) const POLL_STEP: Duration = Duration::from_millis(25);

pub(super) struct WorkerTurn {
    pub home: InstallationHome,
    pub seat: String,
    pub profile_key: String,
    pub state: SeatRunnerState,
    pub live: bool,
    pub guard: Option<TurnGuard>,
    pub expected_session: Option<String>,
    pub dispatch: Option<(Binding, String, SubmitLink)>,
}

pub(super) struct SubmitMeta {
    pub binding: Binding,
    pub request_id: String,
    pub launch: String,
    pub link: SubmitLink,
    pub session: String,
    pub witness: Option<EchoWitness>,
    pub interrupted_wake: bool,
}

pub(super) enum TurnOrigin {
    Wake {
        digest: String,
        rec: Box<TurnRecord>,
    },
    Submit(Box<SubmitMeta>),
}

pub(super) struct TurnMeta {
    pub seat: ActiveSeatInfo,
    pub profile: ProfileConfig,
    pub attempted: BTreeSet<String>,
    pub prev: Option<TurnRecord>,
    pub sref: Option<String>,
    pub turns_before: u64,
    pub start_seq: u64,
    pub woken: Vec<CaseId>,
    pub lease: Option<ActiveLease>,
    pub origin: TurnOrigin,
    pub attempt: String,
}

pub(super) struct WorkerDone {
    pub state: SeatRunnerState,
    pub out: Result<AcpRunOut, String>,
    pub cancelled: Option<CancelReason>,
    pub adapter: Option<IdleAdapter>,
    pub refused: Option<String>,
    pub prompt_dispatched: bool,
    pub deferred_exit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CancelReason {
    Interrupt,
    Ask,
    SeatEnded,
    Attach,
    Deadline,
    FatalDrain,
}

struct Cancellation {
    reason: CancelReason,
    grace_ends_at: Duration,
}

type Cancel = Arc<OnceLock<Cancellation>>;

pub(super) enum TurnEnd {
    Done(Box<(TurnMeta, WorkerDone)>),
    Detached(Option<u32>, Option<String>),
    OpenFailed(String),
}

impl TurnEnd {
    pub(super) fn runtime(&self) -> Option<&str> {
        match self {
            Self::Done(turn) => Some(&turn.0.profile.runtime),
            Self::Detached(_, runtime) => runtime.as_deref(),
            Self::OpenFailed(_) => None,
        }
    }
}

enum Job {
    Turn(Box<TurnMeta>),
    Open(Box<ActiveSeatInfo>),
}

impl Job {
    const fn seat(&self) -> &ActiveSeatInfo {
        match self {
            Self::Turn(meta) => &meta.seat,
            Self::Open(seat) => seat,
        }
    }

    fn runtime(&self) -> Option<String> {
        match self {
            Self::Turn(meta) => Some(meta.profile.runtime.clone()),
            Self::Open(_) => None,
        }
    }
}

static UNPROVEN: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

pub(super) fn unproven_groups() -> Vec<u32> {
    let mut groups = UNPROVEN.lock().unwrap_or_else(PoisonError::into_inner);
    groups.retain(|pgid| !is_pgid_gone(*pgid));
    groups.iter().copied().collect()
}

pub(super) struct IdleAdapter {
    open: OpenAdapter,
    home: InstallationHome,
    seat: String,
    profile: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parked {
    Cleared,
    Skipped,
    Unproven(u32),
}

impl IdleAdapter {
    fn park(self) -> Result<Parked, String> {
        let pgid = self.open.group().pgid();
        if self.open.close() != Some(GroupExit::Gone) {
            return Ok(Parked::Unproven(pgid));
        }
        let mut state = match self.home.read_seat_state(&self.seat) {
            Err(e) if is_seat_local(&e) => return Ok(Parked::Skipped),
            state => state?,
        };
        if state.active_pgid != Some(pgid) {
            return Ok(Parked::Skipped);
        }
        state.active_pgid = None;
        match write_seat_state(&self.home, &self.seat, &state) {
            Err(e) if !is_seat_local(&e) => Err(e),
            Ok(()) => Ok(Parked::Cleared),
            Err(_) => Ok(Parked::Skipped),
        }
    }
}

pub(super) type AttemptOwner = (String, Option<String>);

struct InFlight {
    attempt: String,
    eligible: Arc<Mutex<bool>>,
    job: Job,
    cancel: Cancel,
    group: Arc<OnceLock<LiveGroup>>,
    abandoned: Arc<AtomicBool>,
    deadline: CallDeadline,
    killed: bool,
    window: Option<Duration>,
    handle: JoinHandle<WorkerDone>,
}

impl InFlight {
    fn due(&self, now: Duration) -> Option<Duration> {
        match self.cancel.get() {
            None => Some(self.deadline.remaining()),
            Some(cancel) if now < cancel.grace_ends_at => {
                Some(cancel.grace_ends_at.saturating_sub(now))
            }
            Some(_) if !self.killed && self.group.get().is_some() => Some(POLL_STEP),
            Some(_) => None,
        }
    }

    fn tear_down(&mut self, now: Duration) {
        self.window = self.window.or(Some(now));
        if !self.killed {
            self.killed = self.group.get().is_some_and(LiveGroup::kill);
        }
    }

    fn abandon(&self) -> Option<u32> {
        let group = self.group.get()?;
        let _signalled = group.kill();
        Some(group.pgid())
    }

    fn detach_due(&self, now: Duration) -> bool {
        self.window
            .is_some_and(|opened| now.saturating_sub(opened) >= DETACH_WAIT)
    }

    fn detach(&self, now: Duration) -> bool {
        if !self.detach_due(now) || self.handle.is_finished() {
            return false;
        }
        self.abandoned.store(true, Ordering::SeqCst);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewTurns {
    Start,
    Hold,
}

pub(super) struct TurnPool {
    turns: BTreeMap<String, InFlight>,
    idle: BTreeMap<String, IdleAdapter>,
    open_failed: BTreeSet<String>,
    detached: BTreeSet<String>,
    recovery_pending: BTreeSet<String>,
    done_tx: Sender<()>,
    done_rx: Receiver<()>,
    finish_notify: FinishNotify,
    new_turns: NewTurns,
    mode: HostMode,
    time: Arc<dyn Monotonic>,
}

impl Default for TurnPool {
    fn default() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            turns: BTreeMap::new(),
            idle: BTreeMap::new(),
            open_failed: BTreeSet::new(),
            detached: BTreeSet::new(),
            recovery_pending: BTreeSet::new(),
            done_tx,
            done_rx,
            finish_notify: Arc::new(Mutex::new(None)),
            new_turns: NewTurns::Start,
            mode: HostMode::Loop,
            time: Arc::new(Stopwatch::start()),
        }
    }
}

impl TurnPool {
    pub(super) fn start(
        &mut self,
        meta: TurnMeta,
        turn: WorkerTurn,
        launch: TurnLaunch,
    ) -> Result<(), String> {
        self.launch(Job::Turn(Box::new(meta)), turn, launch)
    }

    pub(super) fn start_open(
        &mut self,
        seat: ActiveSeatInfo,
        turn: WorkerTurn,
        launch: TurnLaunch,
    ) -> Result<(), String> {
        self.launch(Job::Open(Box::new(seat)), turn, launch)
    }

    fn launch(
        &mut self,
        mut job: Job,
        turn: WorkerTurn,
        (pv, req, deadline, sref, prompt): TurnLaunch,
    ) -> Result<(), String> {
        let open = self.take_idle(&turn.seat, &pv, turn.expected_session.as_deref());
        let (cancel, group) = (Arc::new(OnceLock::new()), Arc::new(OnceLock::new()));
        let abandoned = Arc::new(AtomicBool::new(false));
        let (attempt, eligible) = issue_attempt(&mut job);
        let (seat, done) = (turn.seat.clone(), self.done_tx.clone());
        let finish_notify = Arc::clone(&self.finish_notify);
        let mut hooks = WorkerHooks {
            turn,
            cancel: Arc::clone(&cancel),
            group: Arc::clone(&group),
            abandoned: Arc::clone(&abandoned),
            sent: None,
            open,
            kept: None,
            refused: None,
            prompt_dispatched: false,
            deferred_exit: None,
            eligible: Arc::clone(&eligible),
        };
        let handle = thread::Builder::new()
            .name(format!("telar-turn-{seat}"))
            .spawn(move || {
                let call = ((&pv, &req), (sref.as_deref(), prompt.as_deref()));
                let out = drive_runtime_turn(call.0, call.1, &mut hooks);
                let finished = hooks.finish(out, pv);
                done.send(()).unwrap_or_default();
                let watcher = finish_notify
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(tx) = watcher {
                    tx.send(()).unwrap_or_default();
                }
                finished
            })
            .map_err(|e| format!("HOST_ERROR: cannot start the turn of {seat}: {e}"))?;
        let entry = InFlight {
            attempt,
            eligible,
            job,
            cancel,
            group,
            abandoned,
            deadline: CallDeadline::start(deadline),
            killed: false,
            window: None,
            handle,
        };
        self.turns.insert(seat, entry);
        Ok(())
    }

    fn take_idle(
        &mut self,
        seat: &str,
        profile: &Value,
        expected_session: Option<&str>,
    ) -> Option<OpenAdapter> {
        let idle = self.idle.get(seat)?;
        if idle.profile != *profile
            || expected_session.is_some_and(|expected| idle.open.session() != expected)
        {
            return None;
        }
        self.idle.remove(seat).map(|idle| idle.open)
    }

    pub(super) fn stale_idle(
        &self,
        seat: &str,
        profile: &Value,
        expected_session: Option<&str>,
    ) -> Option<u32> {
        let idle = self.idle.get(seat).filter(|idle| {
            idle.profile != *profile
                || expected_session.is_some_and(|expected| idle.open.session() != expected)
        });
        idle.map(|idle| idle.open.group().pgid())
    }

    pub(super) fn idle_pgid(&self, seat: &str) -> Option<u32> {
        self.idle.get(seat).map(|idle| idle.open.group().pgid())
    }

    pub(super) fn wants_open(&self, seat: &str) -> bool {
        !self.idle.contains_key(seat) && !self.contains(seat) && !self.open_failed.contains(seat)
    }

    pub(super) fn park(&mut self, seat: &str) -> Result<Option<Parked>, String> {
        let Some(idle) = self.idle.remove(seat) else {
            return Ok(None);
        };
        let parked = idle.park()?;
        if let Parked::Unproven(pgid) = parked {
            UNPROVEN
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(pgid);
        }
        Ok(Some(parked))
    }

    pub(super) fn park_unbound(
        &mut self,
        engine: &Engine<SqliteTrailStore, ManualClock>,
        seating: &SeatingConfig,
    ) -> Result<(), String> {
        self.park_where(|seat| {
            let rec = SeatId::new(seat)
                .ok()
                .and_then(|sid| engine.seats().get(&sid));
            !rec.is_some_and(|r| r.as_active().is_some() && seating.is_live(r.role().as_str()))
        })
    }

    pub(super) fn cancel_all(&self, reason: CancelReason) {
        for seat in self.turns.keys() {
            let _cancelled = self.cancel(seat, reason);
        }
    }

    pub(super) fn park_where(&mut self, unbound: impl Fn(&str) -> bool) -> Result<(), String> {
        let seats: Vec<String> = self.idle.keys().filter(|s| unbound(s)).cloned().collect();
        let mut first_err = None;
        for seat in seats {
            if let Err(e) = self.park(&seat) {
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    pub(super) fn hold_recovery(&mut self, seat: &str) {
        self.recovery_pending.insert(seat.to_owned());
    }

    pub(super) fn is_recovery_pending(&self, seat: &str) -> bool {
        self.recovery_pending.contains(seat)
    }

    pub(super) fn settle_recovery(&mut self, seat: &str) {
        self.recovery_pending.remove(seat);
    }

    pub(super) fn contains(&self, seat: &str) -> bool {
        self.turns.contains_key(seat) || self.detached.contains(seat)
    }

    pub(super) fn admits(&self, seat: &str) -> bool {
        !self.is_holding() && !self.contains(seat)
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

    pub(super) fn cancel(&self, seat: &str, reason: CancelReason) -> bool {
        let Some(turn) = self.turns.get(seat) else {
            return self.detached.contains(seat);
        };
        turn.cancel.get_or_init(|| Cancellation {
            reason,
            grace_ends_at: self.time.elapsed().saturating_add(CANCEL_GRACE),
        });
        true
    }

    #[cfg(test)]
    pub(super) fn set_time(&mut self, time: Arc<dyn Monotonic>) {
        self.time = time;
    }

    pub(super) fn join_all(&mut self) {
        while self.wait_for_finished() {
            drop(self.take_finished());
        }
    }

    pub(super) fn enforce(&mut self) {
        let now = self.time.elapsed();
        let overdue: Vec<String> = self
            .turns
            .iter()
            .filter(|(_, turn)| turn.cancel.get().is_none() && turn.deadline.is_expired())
            .map(|(seat, _)| seat.clone())
            .collect();
        for seat in overdue {
            let _cancelled = self.cancel(&seat, CancelReason::Deadline);
        }
        for turn in self.turns.values_mut() {
            if turn
                .cancel
                .get()
                .is_some_and(|cancel| now >= cancel.grace_ends_at)
            {
                turn.tear_down(now);
            }
        }
    }

    pub(super) fn next_due(&self) -> Option<Duration> {
        let now = self.time.elapsed();
        self.turns.values().filter_map(|turn| turn.due(now)).min()
    }

    pub(super) fn running(&self) -> Vec<(String, u64)> {
        self.turns
            .iter()
            .filter_map(|(seat, turn)| match &turn.job {
                Job::Turn(meta) => Some((seat.clone(), meta.start_seq)),
                Job::Open(_) => None,
            })
            .collect()
    }

    pub(super) fn attempts(&self) -> Vec<(String, String)> {
        let turn = |(s, t): (&String, &InFlight)| {
            (matches!(t.job, Job::Turn(_)) && !t.attempt.is_empty())
                .then(|| (s.clone(), t.attempt.clone()))
        };
        self.turns.iter().filter_map(turn).collect()
    }

    pub(super) fn attempt_owner(&self, seat: &str, attempt: &str) -> Option<AttemptOwner> {
        let t = self.turns.get(seat)?;
        let Job::Turn(meta) = &t.job else {
            return None;
        };
        if attempt.is_empty() || t.attempt != attempt {
            return None;
        }
        let session = match &meta.origin {
            TurnOrigin::Submit(s) => Some(s.session.clone()),
            TurnOrigin::Wake { .. } => meta.sref.clone(),
        };
        Some((meta.profile.key(), session))
    }

    pub(super) fn attempt_live(&self, seat: &str, attempt: &str) -> bool {
        self.turns.get(seat).is_some_and(|t| {
            matches!(t.job, Job::Turn(_))
                && !t.deadline.is_expired()
                && !attempt.is_empty()
                && t.attempt == attempt
                && t.cancel.get().is_none()
                && *t.eligible.lock().unwrap_or_else(PoisonError::into_inner)
        })
    }

    pub(super) fn interrupt_if_current(&self, seat: &str, attempt: &str) -> bool {
        let Some(t) = self.turns.get(seat) else {
            return false;
        };
        if !matches!(t.job, Job::Turn(_))
            || attempt.is_empty()
            || t.attempt != attempt
            || t.deadline.is_expired()
        {
            return false;
        }
        let cancellation = Cancellation {
            reason: CancelReason::Interrupt,
            grace_ends_at: self.time.elapsed().saturating_add(CANCEL_GRACE),
        };
        *t.eligible.lock().unwrap_or_else(PoisonError::into_inner)
            && t.cancel.set(cancellation).is_ok()
    }

    pub(super) fn leases_mut(&mut self) -> impl Iterator<Item = (&str, &mut ActiveLease)> {
        self.turns
            .iter_mut()
            .filter_map(|(seat, turn)| match &mut turn.job {
                Job::Turn(meta) => Some((seat.as_str(), meta.lease.as_mut()?)),
                Job::Open(_) => None,
            })
    }

    pub(super) fn wait_for_finished(&mut self) -> bool {
        self.wait_for_finished_unless(&|| false)
    }

    pub(super) fn wait_for_finished_unless(&mut self, stop: &dyn Fn() -> bool) -> bool {
        while !self.turns.is_empty() && !stop() {
            self.enforce();
            let now = self.time.elapsed();
            if self
                .turns
                .values()
                .any(|turn| turn.handle.is_finished() || turn.detach_due(now))
            {
                return true;
            }
            self.wait(POLL_STEP);
        }
        false
    }

    pub(super) fn take_finished(&mut self) -> Vec<(ActiveSeatInfo, TurnEnd)> {
        self.enforce();
        let now = self.time.elapsed();
        let ended: Vec<(String, bool)> = self
            .turns
            .iter()
            .filter_map(|(seat, turn)| {
                let detach = turn.detach(now);
                (detach || turn.handle.is_finished()).then(|| (seat.clone(), detach))
            })
            .collect();
        let mut out = Vec::new();
        for (detach, (seat, turn)) in ended
            .into_iter()
            .filter_map(|(s, detach)| Some((detach, self.turns.remove_entry(&s)?)))
        {
            if detach {
                let pgid = turn.abandon();
                self.detached.insert(seat);
                out.push((
                    turn.job.seat().clone(),
                    TurnEnd::Detached(pgid, turn.job.runtime()),
                ));
                continue;
            }
            let mut done = match turn.handle.join() {
                Ok(done) => done,
                Err(payload) => panic::resume_unwind(payload),
            };
            let opened = done
                .adapter
                .take()
                .map(|idle| self.idle.insert(seat.clone(), idle));
            if opened.is_some() {
                self.open_failed.remove(&seat);
            }
            out.extend(match turn.job {
                Job::Turn(meta) => {
                    Some((meta.seat.clone(), TurnEnd::Done(Box::new((*meta, done)))))
                }
                Job::Open(_) if opened.is_some() => None,
                Job::Open(info) => {
                    self.open_failed.insert(seat);
                    Some((*info, TurnEnd::OpenFailed(open_failure(&done))))
                }
            });
        }
        out
    }

    pub(super) fn watch_worker_finish(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        *self
            .finish_notify
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(tx);
        rx
    }

    pub(super) fn wait(&self, step: Duration) {
        self.done_rx.recv_timeout(step).unwrap_or_default();
    }
}

fn open_failure(done: &WorkerDone) -> String {
    let error = done.out.as_ref().map_or_else(
        |e| Some(e.as_str()),
        |(_, _, payload)| payload.get("error").and_then(Value::as_str),
    );
    let reason = error.unwrap_or("the live adapter closed while it reopened");
    format!("LIVE_REOPEN_FAILED: {reason}")
}

fn issue_attempt(job: &mut Job) -> (String, Arc<Mutex<bool>>) {
    let attempt = nonce_hex().unwrap_or_default();
    if let Job::Turn(meta) = job {
        meta.attempt.clone_from(&attempt);
    }
    (attempt, Arc::new(Mutex::new(false)))
}

struct WorkerHooks {
    turn: WorkerTurn,
    cancel: Cancel,
    group: Arc<OnceLock<LiveGroup>>,
    abandoned: Arc<AtomicBool>,
    sent: Option<CancelReason>,
    open: Option<OpenAdapter>,
    kept: Option<OpenAdapter>,
    refused: Option<String>,
    prompt_dispatched: bool,
    deferred_exit: Option<u32>,
    eligible: Arc<Mutex<bool>>,
}

impl WorkerHooks {
    fn finish(self, out: Result<AcpRunOut, String>, profile: Value) -> WorkerDone {
        let WorkerTurn {
            home, seat, state, ..
        } = self.turn;
        let adapter = self.kept.map(|open| IdleAdapter {
            open,
            home,
            seat,
            profile,
        });
        WorkerDone {
            state,
            out,
            cancelled: self.sent,
            adapter,
            refused: self.refused,
            prompt_dispatched: self.prompt_dispatched,
            deferred_exit: self.deferred_exit,
        }
    }

    fn save(&mut self, change: impl FnOnce(&mut SeatRunnerState)) -> Result<(), String> {
        let prev = self.turn.state.clone();
        change(&mut self.turn.state);
        let turn = &self.turn;
        let saved = write_seat_state_while(&turn.home, &turn.seat, &turn.state, || {
            if self.abandoned.load(Ordering::SeqCst) {
                return Err(String::from(
                    "ACP_DETACHED: the host stopped waiting for this turn",
                ));
            }
            #[cfg(test)]
            stall_write(&turn.home, self.group.get());
            Ok(())
        });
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
        let pgid = Some(group.pgid());
        self.save(|s| (s.active_pgid, s.launch_unresolved) = (pgid, false))
    }

    fn on_group_gone(&mut self) -> Result<(), String> {
        self.save(|s| (s.active_pgid, s.launch_unresolved) = (None, false))
    }

    fn defer_group_gone(&mut self, pgid: u32, err: &str) -> bool {
        let matching_group = self.group.get().map(LiveGroup::pgid) == Some(pgid);
        let resolved_active =
            !self.turn.state.launch_unresolved && self.turn.state.active_pgid == Some(pgid);
        let continuing = !self.abandoned.load(Ordering::SeqCst);
        let eligible = is_seat_busy(err)
            && self.prompt_dispatched
            && self.refused.is_none()
            && matching_group
            && resolved_active
            && continuing;
        if eligible {
            self.deferred_exit = Some(pgid);
        }
        eligible
    }

    fn on_session(&mut self, sid: &str) -> Result<(), String> {
        let key = self.turn.profile_key.clone();
        self.save(|s| drop(s.profile_sessions.insert(key, sid.to_owned())))
    }

    fn before_prompt(&mut self, session: &str) -> Result<(), String> {
        if let Some(expected) = &self.turn.expected_session
            && session != expected
        {
            let err = String::from(
                "ACP_SESSION_MISMATCH: session does not match bound conversation session",
            );
            self.refused = Some(err.clone());
            return Err(err);
        }
        let Some(guard) = &self.turn.guard else {
            return Ok(());
        };
        let checked = guard.check(&self.turn.seat, session);
        self.refused = checked.as_ref().err().cloned();
        checked
    }

    fn expected_session(&self) -> Option<&str> {
        self.turn.expected_session.as_deref()
    }

    fn on_prompt_dispatch(&mut self) -> Result<(), String> {
        if let Some((binding, id, link)) = &self.turn.dispatch {
            let journal = ConversationRequests::for_home(&self.turn.home);
            if let Err(e) = journal.publish_dispatch((binding, id, link)) {
                self.refused = Some(e.clone());
                return Err(e);
            }
        }
        self.prompt_dispatched = true;
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner) = true;
        Ok(())
    }

    fn on_prompt_end(&mut self) {
        *self.eligible.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }

    fn cancel_requested(&self) -> bool {
        self.cancel.get().is_some()
    }

    fn on_cancel_sent(&mut self) {
        self.sent = self.cancel.get().map(|cancel| cancel.reason);
    }

    fn take_open(&mut self) -> Option<OpenAdapter> {
        let open = self.open.take()?;
        drop(self.group.set(open.group().clone()));
        Some(open)
    }

    fn keep_open(&mut self, open: OpenAdapter) -> Option<OpenAdapter> {
        if !self.turn.live || self.abandoned.load(Ordering::SeqCst) {
            return Some(open);
        }
        self.kept = Some(open);
        None
    }
}
