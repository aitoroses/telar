use super::super::conversation_admit::{admit, recheck, reconcile};
use super::super::conversation_auth::Binding;
use super::super::conversation_host::Keys;
use super::super::conversation_requests::{Candidate, Receipt};
use super::super::exe_watch::{ExeWatch, ExecGate};
use super::super::turn_pool::{CancelReason, NewTurns, unproven_groups};
use super::{
    CliEnv, Clock, ClockPower, Duration, ExitCode, HostMode, HostSession, PassStats, Streams,
    Write, io, mint_clock_power, run_seat_turn_pass,
};
use std::path::Path;
use telar_powers::process::{CallDeadline, StopRequest, wait_pgid_gone};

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

    pub fn launch_request(
        &mut self,
        credentials: &Path,
        seat: &str,
        err: &mut impl Write,
    ) -> Result<Option<Candidate>, String> {
        let t = self.opened.as_mut().ok_or("HOST_ERROR: trail not open")?;
        recheck((&self.loaded.config, &self.home, credentials), t, seat, err)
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
        let pass = (&[][..], &mut self.turns, current);
        run_seat_turn_pass(&loaded.config, &self.home, clock, (opened, err), pass).map(drop)
    }
}

impl ExecGate for HostSession {
    fn park(&mut self) -> bool {
        self.has_turns() || self.turns.park_where(|_| true).is_err()
    }

    fn close_conversation(&mut self) {
        self.conversation.close();
    }
}
