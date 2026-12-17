use super::super::attach::pick_session;
use super::super::conversation_admit::{admit, interrupt, recheck, reconcile};
use super::super::conversation_auth::Binding;
use super::super::conversation_echo::lookup_native_item;
use super::super::conversation_host::{Dispatch, Keys};
use super::super::conversation_requests::{Candidate, ConversationRequests, Reason, Receipt};
use super::super::exe_watch::{ExeWatch, ExecGate};
use super::super::turn_pool::{CancelReason, NewTurns, unproven_groups};
use super::{
    CliEnv, Clock, ClockPower, Duration, ExitCode, HostMode, HostSession, PassStats, Streams,
    Write, io, mint_clock_power, run_seat_turn_pass,
};
use std::path::Path;
use std::sync::mpsc::Receiver;
use telar_core::seat::SeatId;
use telar_core::trail::{Fact, WorkOutcome};
use telar_powers::process::{CallDeadline, StopRequest, wait_pgid_gone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestStatus {
    pub receipt: Receipt,
    pub outcome: Option<WorkOutcome>,
    pub notice: Option<String>,
    pub native_item_id: Option<String>,
}

const STOP_POLL: Duration = Duration::from_millis(200);

pub(super) fn run_loop<O: Write, E: Write>(
    mut session: HostSession,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let (clock, stop) = match mint_loop_powers() {
        Ok(ready) => ready,
        Err(msg) => return streams.failed(&msg),
    };
    let mut watch = ExeWatch::start(&cli_env.argv);
    session.serve_conversation(Keys::from_env(), HostMode::Loop);
    while !stop.requested() {
        if let Some(watch) = watch.as_mut() {
            let held = watch.reexec_if_replaced(streams.err, &mut session)?;
            session.hold_turns(held);
        }
        if let Err(msg) = session.run_pass_with_clock(&clock, streams.err) {
            session.stop(&clock, streams.err)?;
            return streams.failed(&msg);
        }
        session.wait_next_pass(&clock, &stop);
    }
    session.stop(&clock, streams.err)?;
    Ok(ExitCode::SUCCESS)
}

pub(in super::super) fn mint_loop_powers() -> Result<(ClockPower, StopRequest), String> {
    let clock = mint_clock_power()?;
    let stop = StopRequest::on_signals().map_err(|e| format!("HOST_ERROR: {e}"))?;
    Ok((clock, stop))
}

pub(in super::super) fn wait_or_stop(
    clock: &ClockPower,
    stop: &StopRequest,
    total: Duration,
    mut tend: impl FnMut() -> Option<Duration>,
) {
    let pass = CallDeadline::start(total);
    let mut due = tend();
    while !pass.is_expired() && !stop.requested() {
        let rest = pass.remaining().min(STOP_POLL);
        clock.wait_interval(due.map_or(rest, |due| due.min(rest)));
        due = tend();
    }
}

pub(super) fn run_once<O: Write, E: Write>(
    mut session: HostSession,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let clock = match mint_clock_power() {
        Ok(clock) => clock,
        Err(msg) => return streams.failed(&msg),
    };
    session.serve_conversation(Keys::from_env(), HostMode::Once);
    let outcome = session.run_pass_with_clock(&clock, streams.err);
    session.stop(&clock, streams.err)?;
    match outcome {
        Ok(_) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

#[cfg(test)]
#[path = "host_turns_test.rs"]
mod tests;

#[cfg(test)]
#[path = "conversation_host_test.rs"]
pub(in super::super) mod conversation_host_test;
#[expect(
    clippy::multiple_inherent_impl,
    reason = "the file-size ratchet keeps the session's turn-pool half in its own file"
)]
impl HostSession {
    pub fn run_pass_with_clock(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
    ) -> Result<PassStats, String> {
        if self.reload_if_changed(err)? {
            self.conversation.reset();
        }
        let stats = self.run_loaded_pass_with_clock(clock, err)?;
        if let Some(opened) = self.opened.as_ref() {
            let cx = (&self.loaded.config, &self.home, opened);
            self.conversation.refresh(cx, &self.turns.attempts(), err);
        }
        if let Some(t) = self.opened.as_mut() {
            let keys = self.conversation.keys();
            reconcile((&self.loaded.config, &self.home, keys), t, err)?;
        }
        Ok(stats)
    }

    pub fn submit_request(
        &mut self,
        credentials: &Path,
        (binding, id): (&Binding, &str),
        text: &str,
    ) -> Result<Receipt, String> {
        let t = self.opened.as_mut().ok_or("HOST_ERROR: trail not open")?;
        admit(
            (&self.loaded.config, &self.home, credentials),
            t,
            (binding, id),
            text,
        )
    }

    pub fn interrupt_request(
        &mut self,
        credentials: &Path,
        (binding, id): (&Binding, &str),
        attempt: &str,
    ) -> Result<Receipt, String> {
        let t = self.opened.as_mut().ok_or("HOST_ERROR: trail not open")?;
        interrupt(
            (&self.loaded.config, &self.home, credentials),
            (t, &self.turns),
            (binding, id),
            (attempt, self.conversation.authority_policy().1),
        )
    }

    #[must_use]
    pub fn running_attempt(&self, seat: &str) -> Option<String> {
        self.turns
            .attempts()
            .into_iter()
            .find_map(|(s, id)| (s == seat).then_some(id))
    }

    pub fn launch_request(
        &mut self,
        credentials: &Path,
        seat: &str,
        err: &mut impl Write,
    ) -> Result<Option<Candidate>, String> {
        let t = self.opened.as_mut().ok_or("HOST_ERROR: trail not open")?;
        recheck((&self.loaded.config, &self.home, credentials), t, seat, err)
    }

    pub fn enable_conversation_submit(&mut self, credentials: &Path) {
        self.conversation
            .set_submit_authority(Keys::At(credentials.to_path_buf()), Dispatch::Allow);
    }

    pub fn set_conversation_reconcile_only(&mut self, credentials: Option<&Path>) {
        let keys = credentials.map_or(Keys::Unset, |dir| Keys::At(dir.to_path_buf()));
        self.conversation
            .set_submit_authority(keys, Dispatch::ReconcileOnly);
    }

    pub fn unset_conversation_credentials(&mut self) {
        self.conversation
            .set_submit_authority(Keys::Unset, Dispatch::Allow);
    }

    pub fn request_status(
        &self,
        binding: &Binding,
        id: &str,
    ) -> Result<Option<RequestStatus>, String> {
        let Some(row) = ConversationRequests::for_home(&self.home).inspect_row(binding, id)? else {
            return Ok(None);
        };
        let opened = self.opened.as_ref();
        let outcome = match (&row.receipt, opened) {
            (Receipt::Settled { work }, Some(t)) => {
                checked_work_outcome(t, &binding.seat, work)?.or(row.outcome)
            }
            (Receipt::Settled { .. }, None) => row.outcome,
            (
                Receipt::Pending
                | Receipt::Executing
                | Receipt::Refused(_)
                | Receipt::Indeterminate,
                _,
            ) => None,
        };
        let notice = status_notice(&row.receipt, outcome);
        let native_item_id = match (&row.receipt, &row.echo, opened) {
            (Receipt::Settled { .. }, Some(interval), Some(t)) => resolve_echo_item(
                (&self.loaded.config, &self.home, t),
                &binding.seat,
                interval,
            ),
            _ => None,
        };
        Ok(Some(RequestStatus {
            receipt: row.receipt,
            outcome,
            notice,
            native_item_id,
        }))
    }

    pub(in super::super) fn serve_conversation(&mut self, keys: Keys, mode: HostMode) {
        self.conversation.serve(keys, mode);
    }

    #[must_use]
    pub const fn join_turns(mut self) -> Self {
        let _mode = self.turns.set_mode(HostMode::Once);
        self
    }

    #[must_use]
    pub fn wait_for_finished_turn(&mut self) -> bool {
        self.turns.wait_for_finished()
    }

    pub fn wait_for_turn_until(&mut self, stop: impl Fn() -> bool) -> bool {
        self.turns.wait_for_finished_unless(&stop)
    }

    pub fn watch_worker_finish(&self) -> Receiver<()> {
        self.turns.watch_worker_finish()
    }

    pub(in super::super) fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    pub(in super::super) fn turns_due(&self) -> Option<Duration> {
        self.turns.next_due()
    }

    pub(in super::super) fn enforce_turns(&mut self) {
        self.turns.enforce();
    }

    fn wait_next_pass(&mut self, clock: &ClockPower, stop: &StopRequest) {
        let total = Duration::from_millis(self.poll_interval_ms());
        wait_or_stop(clock, stop, total, || {
            self.turns.enforce();
            self.turns_due()
        });
    }

    pub(in super::super) const fn hold_turns(&mut self, new_turns: NewTurns) {
        let _held = self.turns.hold(new_turns);
    }

    pub(in super::super) const fn apply_policy(&mut self, (mode, held): (HostMode, NewTurns)) {
        let _policy = (self.turns.set_mode(mode), self.turns.hold(held));
    }

    pub fn stop(&mut self, clock: &dyn Clock, err: &mut impl Write) -> io::Result<()> {
        Self::stop_all([self], clock, err)
    }

    pub(in super::super) fn stop_all<'s>(
        sessions: impl IntoIterator<Item = &'s mut Self>,
        clock: &dyn Clock,
        err: &mut impl Write,
    ) -> io::Result<()> {
        let mut sessions: Vec<&mut Self> = sessions.into_iter().collect();
        let mut written = Ok(());
        for session in &mut sessions {
            session.close_conversation();
            session.turns.cancel_all(CancelReason::FatalDrain);
            let lost = session.collect_turns(clock, err, HostMode::Once).err();
            session.turns.join_all();
            let parked = session.turns.park_where(|_| true).err();
            for failure in lost.into_iter().chain(parked) {
                let line = writeln!(err, "{failure}");
                written = written.and(line);
            }
        }
        for pgid in unproven_groups() {
            let line = writeln!(
                err,
                "HOST_STOP_WAITING: adapter group {pgid} exit is unproven; host.lock is held until it is gone"
            );
            written = written.and(line);
            while !wait_pgid_gone(pgid, STOP_POLL) {}
        }
        for session in sessions {
            let closed = session.close(err);
            written = written.and(closed);
        }
        written
    }

    pub(in super::super) fn collect_turns(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
        mode: HostMode,
    ) -> Result<(), String> {
        if self.turns.is_empty() {
            return Ok(());
        }
        let (held, mode) = (self.turns.hold(NewTurns::Hold), self.turns.set_mode(mode));
        let collected = self.collect_held(clock, err);
        let _restored = (self.turns.hold(held), self.turns.set_mode(mode));
        collected.inspect_err(|_| drop(self.close(err)))
    }

    fn collect_held(&mut self, clock: &dyn Clock, err: &mut impl Write) -> Result<(), String> {
        let _ = self.sync_or_open(err)?;
        let opened = self.opened.as_mut().ok_or("HOST_ERROR: trail not open")?;
        let loaded = &self.loaded;
        let current: &dyn Fn() -> bool = &|| loaded.fingerprint_matches();
        let pass = (
            &[][..],
            &mut self.turns,
            current,
            self.conversation.authority_policy(),
        );
        run_seat_turn_pass(&loaded.config, &self.home, clock, (opened, err), pass).map(drop)
    }
}

fn checked_work_outcome(
    opened: &super::OpenedTrail,
    seat: &str,
    work_id: &str,
) -> Result<Option<WorkOutcome>, String> {
    let Ok(sid) = SeatId::new(seat) else {
        return Ok(None);
    };
    let entries = opened
        .engine
        .store()
        .read_seat_work(&sid)
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    for entry in entries {
        if let Fact::WorkRecorded { work, .. } = entry.fact()
            && work.id.as_str() == work_id
        {
            return Ok(work.outcome);
        }
    }
    Ok(None)
}

fn resolve_echo_item(
    (cfg, home, t): (
        &super::HostConfig,
        &super::InstallationHome,
        &super::OpenedTrail,
    ),
    seat: &str,
    interval: &super::super::conversation_echo::EchoInterval,
) -> Option<String> {
    let sid = SeatId::new(seat).ok()?;
    let role = t.engine.seats().get(&sid)?.role().as_str().to_owned();
    let (profile, session) = pick_session((cfg, home), t, (&sid, &role)).ok()?;
    lookup_native_item((cfg, home, t), seat, (&profile, &session), interval)
}

fn status_notice(receipt: &Receipt, outcome: Option<WorkOutcome>) -> Option<String> {
    match (receipt, outcome) {
        (Receipt::Settled { .. }, Some(WorkOutcome::Failed)) => Some(String::from(
            "the turn failed; send a fresh message on the current binding to try again",
        )),
        (Receipt::Settled { .. }, Some(WorkOutcome::Limited)) => Some(String::from(
            "the profile hit a usage limit; send a fresh message on the current binding when ready",
        )),
        (Receipt::Refused(reason), _) => Some(refusal_notice(*reason)),
        (Receipt::Indeterminate, _) => Some(String::from(
            "the turn outcome is uncertain; the seat stays blocked until reconciliation resolves it",
        )),
        (Receipt::Pending | Receipt::Executing, _)
        | (
            Receipt::Settled { .. },
            None | Some(WorkOutcome::Done | WorkOutcome::Asked | WorkOutcome::Cancelled),
        ) => None,
    }
}

fn refusal_notice(reason: Reason) -> String {
    let why = match reason {
        Reason::Held => "a terminal holds the seat",
        Reason::SecondPending => "another request is live",
        Reason::SeatEnded => "the seat ended",
        Reason::Revoked => "its surface authority was revoked",
        Reason::SessionChanged => "its session changed",
        Reason::LaunchFailed => "its launch failed before sending",
        Reason::Stale => "its interrupt no longer names the running attempt",
    };
    format!("the request was refused ({why}); send a fresh message on the current binding")
}

impl ExecGate for HostSession {
    fn park(&mut self) -> bool {
        self.has_turns() || self.turns.park_where(|_| true).is_err()
    }

    fn close_conversation(&mut self) {
        self.conversation.close();
    }
}
