use super::super::turn_pool::NewTurns;
use super::{Clock, HostMode, HostSession, PassStats, Write, io, run_seat_turn_pass};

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
        if self.has_turns() && !self.loaded.fingerprint_matches() {
            return self
                .collect_turns(clock, err, self.turns.mode())
                .map(|()| PassStats::default());
        }
        let _ = self.reload_if_changed(err)?;
        self.run_loaded_pass_with_clock(clock, err)
    }

    #[must_use]
    pub const fn join_turns(mut self) -> Self {
        let _mode = self.turns.set_mode(HostMode::Once);
        self
    }

    pub(in super::super) fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    pub(in super::super) const fn hold_turns(&mut self, new_turns: NewTurns) {
        let _held = self.turns.hold(new_turns);
    }

    pub(super) fn end_after_error(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
    ) -> io::Result<()> {
        if let Err(lost) = self.collect_turns(clock, err, HostMode::Once) {
            writeln!(err, "{lost}")?;
        }
        self.close(err)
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
        let before = self.turns.hold(NewTurns::Hold);
        let collected = self.collect_held(clock, err, mode);
        let _held = self.turns.hold(before);
        if collected.is_err() {
            drop(self.close(err));
        }
        collected
    }

    fn collect_held(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
        mode: HostMode,
    ) -> Result<(), String> {
        let _ = self.sync_or_open(err)?;
        let opened = self
            .opened
            .as_mut()
            .ok_or("HOST_ERROR: host trail session is not open")?;
        let mode = self.turns.set_mode(mode);
        let pass = (&[][..], &mut self.turns);
        let collected =
            run_seat_turn_pass(&self.loaded.config, &self.home, clock, (opened, err), pass);
        let _mode = self.turns.set_mode(mode);
        collected.map(drop)
    }
}
