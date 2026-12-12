use super::super::turn_pool::NewTurns;
use super::{Clock, HostMode, HostSession, PassStats, Write, io, run_seat_turn_pass};
#[cfg(test)]
#[path = "host_turns_test.rs"]
mod tests;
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
        if !self.has_turns() {
            let _ = self.reload_if_changed(err)?;
        } else if !self.loaded.fingerprint_matches() {
            self.collect_turns(clock, err, self.turns.mode())?;
            return Ok(PassStats::default());
        }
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

    pub(in super::super) const fn apply_policy(&mut self, (mode, held): (HostMode, NewTurns)) {
        let _policy = (self.turns.set_mode(mode), self.turns.hold(held));
    }

    pub(super) fn fail_pass(&mut self, clock: &dyn Clock, err: &mut impl Write) -> io::Result<()> {
        for (seat, _) in self.turns.running() {
            self.turns.cancel(&seat);
        }
        let lost = self.collect_turns(clock, err, HostMode::Once).err();
        self.turns.join_all();
        lost.map_or(Ok(()), |lost| writeln!(err, "{lost}"))?;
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
        let (held, mode) = (self.turns.hold(NewTurns::Hold), self.turns.set_mode(mode));
        let collected = self.collect_held(clock, err);
        let _restored = (self.turns.hold(held), self.turns.set_mode(mode));
        if collected.is_err() {
            drop(self.close(err));
        }
        collected
    }

    fn collect_held(&mut self, clock: &dyn Clock, err: &mut impl Write) -> Result<(), String> {
        let _ = self.sync_or_open(err)?;
        let Some(opened) = self.opened.as_mut() else {
            return Err(String::from("HOST_ERROR: host trail session is not open"));
        };
        let pass = (&[][..], &mut self.turns);
        run_seat_turn_pass(&self.loaded.config, &self.home, clock, (opened, err), pass).map(drop)
    }
}
