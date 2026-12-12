use super::acp_client::{AcpRunOut, AcpTurnHooks};
use super::config::ProfileConfig;
use super::home::InstallationHome;
use super::home::write_seat_state;
use super::host_runner::ActiveSeatInfo;
use core::mem;
use core::time::Duration;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::panic;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use telar_core::protocol::CaseId;
use telar_powers::process::StdioRequest;
use telar_std::host::{ActiveLease, SeatRunnerState, TurnRecord};

pub(super) struct TurnLaunch {
    pub pv: Value,
    pub req: StdioRequest,
    pub deadline: Duration,
    pub sref: Option<String>,
    pub prompt: String,
}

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
    cancel: Arc<AtomicBool>,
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
}

impl Default for TurnPool {
    fn default() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            turns: BTreeMap::new(),
            done_tx,
            done_rx,
            new_turns: NewTurns::Start,
        }
    }
}

impl TurnPool {
    pub(super) fn start(
        &mut self,
        meta: TurnMeta,
        worker: WorkerTurn,
        launch: TurnLaunch,
    ) -> Result<(), String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (flag, done) = (Arc::clone(&cancel), self.done_tx.clone());
        let seat = worker.seat.clone();
        let handle = thread::Builder::new()
            .name(format!("telar-turn-{seat}"))
            .spawn(move || {
                let out = run_worker(worker, &launch, &flag);
                done.send(()).unwrap_or_default();
                out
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

    pub(super) fn cancel(&self, seat: &str) {
        if let Some(turn) = self.turns.get(seat) {
            turn.cancel.store(true, Ordering::SeqCst);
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

fn run_worker(mut turn: WorkerTurn, launch: &TurnLaunch, cancel: &AtomicBool) -> WorkerDone {
    let call = (&launch.pv, &launch.req, launch.deadline);
    let prompt = (launch.sref.as_deref(), launch.prompt.as_str());
    let out = drive_runtime_turn(
        call,
        prompt,
        &mut WorkerHooks {
            turn: &mut turn,
            cancel,
        },
    );
    WorkerDone {
        state: turn.state,
        rec: turn.rec,
        out,
    }
}

struct WorkerHooks<'a> {
    turn: &'a mut WorkerTurn,
    cancel: &'a AtomicBool,
}

impl WorkerHooks<'_> {
    fn save(&self) -> Result<(), String> {
        write_seat_state(&self.turn.home, &self.turn.seat, &self.turn.state)
    }
}

impl AcpTurnHooks for WorkerHooks<'_> {
    fn on_before_spawn(&mut self) -> Result<(), String> {
        let state = &mut self.turn.state;
        if state.launch_unresolved || state.active_pgid.is_some() {
            return Err(String::from(
                "ACP_LAUNCH_BLOCKED: previous turn exit is unproven",
            ));
        }
        state.launch_unresolved = true;
        self.save().inspect_err(|_| {
            self.turn.state.launch_unresolved = false;
        })
    }

    fn on_spawn_failed(&mut self) -> Result<(), String> {
        self.turn.state.launch_unresolved = false;
        self.save().inspect_err(|_| {
            self.turn.state.launch_unresolved = true;
        })
    }

    fn on_spawn(&mut self, pgid: u32) -> Result<(), String> {
        self.turn.state.active_pgid = Some(pgid);
        self.turn.state.launch_unresolved = false;
        self.save().inspect_err(|_| {
            self.turn.state.launch_unresolved = true;
        })
    }

    fn on_group_gone(&mut self) -> Result<(), String> {
        let state = &mut self.turn.state;
        let prev = (state.active_pgid.take(), state.launch_unresolved);
        state.launch_unresolved = false;
        self.save().inspect_err(|_| {
            (
                self.turn.state.active_pgid,
                self.turn.state.launch_unresolved,
            ) = prev;
        })
    }

    fn on_session(&mut self, sid: &str) -> Result<(), String> {
        let turn = &mut *self.turn;
        turn.state
            .profile_sessions
            .insert(turn.profile_key.clone(), sid.to_owned());
        self.save()?;
        sid.clone_into(&mut self.turn.rec.thread);
        self.turn.home.write_turn(&self.turn.rec)
    }

    fn cancel_requested(&mut self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

type AcpTurnCall<'a> = (&'a Value, &'a StdioRequest, Duration);

#[cfg(not(test))]
fn drive_runtime_turn(
    call: AcpTurnCall<'_>,
    prompt: (Option<&str>, &str),
    hooks: &mut dyn AcpTurnHooks,
) -> Result<AcpRunOut, String> {
    super::acp_client::run_acp_turn(call, prompt, hooks)
}

#[cfg(test)]
fn drive_runtime_turn(
    call: AcpTurnCall<'_>,
    prompt: (Option<&str>, &str),
    hooks: &mut dyn AcpTurnHooks,
) -> Result<AcpRunOut, String> {
    super::host_runner_test::crash_seam::drive_with_crash_plan(call, prompt, hooks)
}
