pub(super) mod write_gate {
    use super::super::home::InstallationHome;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Mutex, PoisonError};
    use telar_powers::process::LiveGroup;

    #[derive(Clone, Copy)]
    pub(in super::super) enum SeatWrite {
        Spawn,
        Session,
        GroupGone,
    }

    impl SeatWrite {
        const fn earlier_writes(self) -> usize {
            match self {
                Self::Spawn => 0,
                Self::Session => 1,
                Self::GroupGone => 2,
            }
        }
    }

    struct WriteGate {
        state_dir: PathBuf,
        skip: usize,
        reached: Sender<()>,
        release: Receiver<()>,
    }

    static GATES: Mutex<Vec<WriteGate>> = Mutex::new(Vec::new());

    thread_local! {
        static HELD: RefCell<Option<WriteGate>> = const { RefCell::new(None) };
    }

    pub(in super::super) fn hold_write(
        home: &InstallationHome,
        at: SeatWrite,
    ) -> (Receiver<()>, Sender<()>) {
        let (reached, held) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let gate = WriteGate {
            state_dir: home.state_dir.clone(),
            skip: at.earlier_writes(),
            reached,
            release: wait,
        };
        GATES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(gate);
        (held, release)
    }

    fn take_due(home: &InstallationHome) -> Option<WriteGate> {
        let mut gates = GATES.lock().unwrap_or_else(PoisonError::into_inner);
        let at = gates.iter().position(|g| g.state_dir == home.state_dir)?;
        let gate = gates.get_mut(at)?;
        if gate.skip > 0 {
            gate.skip = gate.skip.saturating_sub(1);
            return None;
        }
        Some(gates.remove(at))
    }

    pub(in super::super) fn stall_write(home: &InstallationHome, group: Option<&LiveGroup>) {
        let Some(gate) = group.and_then(|_| take_due(home)) else {
            return;
        };
        gate.reached.send(()).unwrap_or_default();
        gate.release.recv().unwrap_or_default();
        HELD.with(|held| *held.borrow_mut() = Some(gate));
    }
}
