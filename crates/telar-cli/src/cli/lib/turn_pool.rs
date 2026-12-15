#[cfg(not(test))]
use super::acp_client::run_acp_turn as drive_runtime_turn;
use super::acp_client::{AcpRunOut, AcpTurnHooks, OpenAdapter};
use super::config::{ProfileConfig, SeatingConfig};
#[cfg(test)]
use super::crash_seam_test::crash_seam::drive_with_crash_plan as drive_runtime_turn;
use super::home::{InstallationHome, files_for_dir};
use super::host::HostMode;
use super::host_runner::{ActiveSeatInfo, TurnGuard};
use super::seat_state::{is_seat_local, write_seat_state, write_seat_state_while};
#[cfg(test)]
use super::turn_pool_test::write_gate::stall_write;
use core::mem;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use telar_core::case::Engine;
use telar_core::protocol::CaseId;
use telar_core::seat::SeatId;
use telar_core::world::ManualClock;
use telar_powers::files::{FileIdentity, FilesPower};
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
    pub rec: TurnRecord,
}

pub(super) struct WorkerDone {
    pub state: SeatRunnerState,
    pub out: Result<AcpRunOut, String>,
    pub cancelled: Option<CancelReason>,
    pub adapter: Option<IdleAdapter>,
    pub refused: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(super) struct PoolSnapshot {
    pub turns: BTreeSet<String>,
    pub idle: BTreeSet<String>,
    pub detached: BTreeSet<String>,
    pub recovery_pending: BTreeSet<String>,
    pub holding: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CancelReason {
    Ask,
    SeatEnded,
    Attach,
    Deadline,
    FatalDrain,
}

type Cancel = Arc<OnceLock<(CancelReason, CallDeadline)>>;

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

struct InFlight {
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
    fn due(&self) -> Option<Duration> {
        match self.cancel.get().map(|(_, grace)| grace) {
            None => Some(self.deadline.remaining()),
            Some(grace) if !grace.is_expired() => Some(grace.remaining()),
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

    fn detach(&self, now: Duration) -> bool {
        let waited = self
            .window
            .is_some_and(|opened| now.saturating_sub(opened) >= DETACH_WAIT);
        if !waited || self.handle.is_finished() {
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct PoolOwner {
    instance: String,
    state_root: PathBuf,
    state_ident: FileIdentity,
    share_root: PathBuf,
    share_ident: FileIdentity,
    config_root: PathBuf,
    config_ident: FileIdentity,
}

pub(super) struct TurnPool {
    turns: BTreeMap<String, InFlight>,
    idle: BTreeMap<String, IdleAdapter>,
    open_failed: BTreeSet<String>,
    detached: BTreeSet<String>,
    recovery_pending: BTreeSet<String>,
    done_tx: Sender<()>,
    done_rx: Receiver<()>,
    new_turns: NewTurns,
    mode: HostMode,
    time: Arc<dyn Monotonic>,
    owner: Option<PoolOwner>,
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
            new_turns: NewTurns::Start,
            mode: HostMode::Loop,
            time: Arc::new(Stopwatch::start()),
            owner: None,
        }
    }
}

impl TurnPool {
    pub(super) fn for_home(home: &InstallationHome) -> Result<Self, String> {
        let (state_root, state_ident) = root_ident(&home.state_files()?)?;
        let (share_root, share_ident) = root_ident(&home.share_files()?)?;
        let (config_root, config_ident) = root_ident(&files_for_dir(&home.config_dir)?)?;
        Ok(Self {
            owner: Some(PoolOwner {
                instance: home.name.clone(),
                state_root,
                state_ident,
                share_root,
                share_ident,
                config_root,
                config_ident,
            }),
            ..Self::default()
        })
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
        )
    )]
    pub(super) fn matches_home(&self, instance: &str, roots: [(&Path, FileIdentity); 3]) -> bool {
        let [
            (state_root, state_ident),
            (share_root, share_ident),
            (config_root, config_ident),
        ] = roots;
        self.owner.as_ref().is_some_and(|owner| {
            owner.instance == instance
                && owner.state_root == state_root
                && owner.state_ident == state_ident
                && owner.share_root == share_root
                && owner.share_ident == share_ident
                && owner.config_root == config_root
                && owner.config_ident == config_ident
        })
    }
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
        job: Job,
        turn: WorkerTurn,
        (pv, req, deadline, sref, prompt): TurnLaunch,
    ) -> Result<(), String> {
        let open = self.take_idle(&turn.seat, &pv);
        let (cancel, group) = (Arc::new(OnceLock::new()), Arc::new(OnceLock::new()));
        let abandoned = Arc::new(AtomicBool::new(false));
        let (seat, done) = (turn.seat.clone(), self.done_tx.clone());
        let mut hooks = WorkerHooks {
            turn,
            cancel: Arc::clone(&cancel),
            group: Arc::clone(&group),
            abandoned: Arc::clone(&abandoned),
            sent: None,
            open,
            kept: None,
            refused: None,
        };
        let handle = thread::Builder::new()
            .name(format!("telar-turn-{seat}"))
            .spawn(move || {
                let call = ((&pv, &req), (sref.as_deref(), prompt.as_deref()));
                let out = drive_runtime_turn(call.0, call.1, &mut hooks);
                done.send(()).unwrap_or_default();
                hooks.finish(out, pv)
            })
            .map_err(|e| format!("HOST_ERROR: cannot start the turn of {seat}: {e}"))?;
        let entry = InFlight {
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

    fn take_idle(&mut self, seat: &str, profile: &Value) -> Option<OpenAdapter> {
        if self.idle.get(seat)?.profile != *profile {
            return None;
        }
        self.idle.remove(seat).map(|idle| idle.open)
    }

    pub(super) fn stale_idle(&self, seat: &str, profile: &Value) -> Option<u32> {
        let idle = self.idle.get(seat).filter(|idle| idle.profile != *profile);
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

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
        )
    )]
    pub(super) fn has_live_or_pending(&self, seat: &str) -> bool {
        self.contains(seat) || self.idle.contains_key(seat) || self.recovery_pending.contains(seat)
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
        )
    )]
    pub(super) fn snapshot(&self) -> PoolSnapshot {
        PoolSnapshot {
            turns: self.turns.keys().cloned().collect(),
            idle: self.idle.keys().cloned().collect(),
            detached: self.detached.clone(),
            recovery_pending: self.recovery_pending.clone(),
            holding: self.is_holding(),
        }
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
        let turn = self.turns.get(seat);
        turn.map(|t| {
            t.cancel
                .get_or_init(|| (reason, CallDeadline::start(CANCEL_GRACE)))
        })
        .is_some()
            || self.detached.contains(seat)
    }

    #[cfg(test)]
    pub(super) fn set_time(&mut self, time: Arc<dyn Monotonic>) {
        self.time = time;
    }

    pub(super) fn join_all(&mut self) {
        while !self.turns.is_empty() {
            self.wait(POLL_STEP);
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
                .is_some_and(|(_, grace)| grace.is_expired())
            {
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
            .filter_map(|(seat, turn)| match &turn.job {
                Job::Turn(meta) => Some((seat.clone(), meta.start_seq)),
                Job::Open(_) => None,
            })
            .collect()
    }

    pub(super) fn leases_mut(&mut self) -> impl Iterator<Item = (&str, &mut ActiveLease)> {
        self.turns
            .iter_mut()
            .filter_map(|(seat, turn)| match &mut turn.job {
                Job::Turn(meta) => Some((seat.as_str(), meta.lease.as_mut()?)),
                Job::Open(_) => None,
            })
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

struct WorkerHooks {
    turn: WorkerTurn,
    cancel: Cancel,
    group: Arc<OnceLock<LiveGroup>>,
    abandoned: Arc<AtomicBool>,
    sent: Option<CancelReason>,
    open: Option<OpenAdapter>,
    kept: Option<OpenAdapter>,
    refused: Option<String>,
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

    fn on_session(&mut self, sid: &str) -> Result<(), String> {
        let key = self.turn.profile_key.clone();
        self.save(|s| drop(s.profile_sessions.insert(key, sid.to_owned())))
    }

    fn before_prompt(&mut self, session: &str) -> Result<(), String> {
        let Some(guard) = &self.turn.guard else {
            return Ok(());
        };
        let checked = guard.check(&self.turn.seat, session);
        self.refused = checked.as_ref().err().cloned();
        checked
    }

    fn cancel_requested(&self) -> bool {
        self.cancel.get().is_some()
    }

    fn on_cancel_sent(&mut self) {
        self.sent = self.cancel.get().map(|(reason, _)| *reason);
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

fn root_ident(power: &FilesPower) -> Result<(PathBuf, FileIdentity), String> {
    let real = power
        .real_path("")
        .map_err(|e| format!("HOME_ERROR: {e}"))?;
    let ident = power
        .file_identity("")
        .map_err(|e| format!("HOME_ERROR: {e}"))?;
    Ok((real, ident))
}
