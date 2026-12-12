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
use core::time::Duration;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use telar_core::protocol::CaseId;
use telar_powers::process::{CallDeadline, StdioRequest};
use telar_std::host::{ActiveLease, SeatRunnerState, TurnRecord};

pub(super) type TurnLaunch = (Value, StdioRequest, Duration, Option<String>, String);

const CANCEL_GRACE: Duration = Duration::from_secs(2);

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

struct InFlight {
    meta: TurnMeta,
    cancel: Arc<OnceLock<CallDeadline>>,
    handle: JoinHandle<WorkerDone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewTurns {
    Start,
    Hold,
}

pub(super) struct TurnPool {
    turns: BTreeMap<String, InFlight>,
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
        let cancel = Arc::new(OnceLock::new());
        let (seat, done) = (turn.seat.clone(), self.done_tx.clone());
        let mut hooks = WorkerHooks {
            turn,
            cancel: Arc::clone(&cancel),
        };
        let handle = thread::Builder::new()
            .name(format!("telar-turn-{seat}"))
            .spawn(move || {
                let call = ((&pv, &req, deadline), (sref.as_deref(), prompt.as_str()));
                let out = drive_runtime_turn(call.0, call.1, &mut hooks);
                done.send(()).unwrap_or_default();
                let WorkerTurn { state, rec, .. } = hooks.turn;
                WorkerDone { state, rec, out }
            })
            .map_err(|e| format!("HOST_ERROR: cannot start the turn of {seat}: {e}"))?;
        let entry = InFlight {
            meta,
            cancel,
            handle,
        };
        self.turns.insert(seat, entry);
        Ok(())
    }

    pub(super) fn contains(&self, seat: &str) -> bool {
        self.turns.contains_key(seat)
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
    }

    pub(super) fn join_all(&mut self) {
        for turn in mem::take(&mut self.turns).into_values() {
            drop(turn.handle.join());
        }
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

    pub(super) fn take_finished(&mut self) -> Vec<(TurnMeta, WorkerDone)> {
        let done: Vec<String> = self
            .turns
            .iter()
            .filter(|(_, turn)| turn.handle.is_finished())
            .map(|(seat, _)| seat.clone())
            .collect();
        done.iter()
            .filter_map(|seat| self.turns.remove(seat))
            .map(|turn| match turn.handle.join() {
                Ok(out) => (turn.meta, out),
                Err(payload) => panic::resume_unwind(payload),
            })
            .collect()
    }

    pub(super) fn wait(&self, step: Duration) {
        self.done_rx.recv_timeout(step).unwrap_or_default();
    }
}

struct WorkerHooks {
    turn: WorkerTurn,
    cancel: Arc<OnceLock<CallDeadline>>,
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

    fn on_spawn(&mut self, pgid: u32) -> Result<(), String> {
        self.turn.state.active_pgid = Some(pgid);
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

    fn cancel_requested(&mut self) -> Result<bool, String> {
        match self.cancel.get() {
            Some(grace) if grace.is_expired() => Err("ACP_CANCELLED: cancel grace expired".into()),
            cancel => Ok(cancel.is_some()),
        }
    }
}
