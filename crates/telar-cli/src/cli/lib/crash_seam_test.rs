#[cfg(test)]
pub(super) mod crash_seam {
    use super::super::acp_client::{AcpRunOut, AcpTurnHooks, OpenAdapter, run_acp_turn};
    use core::cell::Cell;
    use core::mem;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc::{Receiver, Sender};
    use std::sync::{Mutex, PoisonError};
    use telar_powers::process::{LiveGroup, StdioRequest};

    pub(in super::super) struct CrashPlan {
        pub(in super::super) adapter: Option<PathBuf>,
        pub(in super::super) seat_file: PathBuf,
        pub(in super::super) snapshot: Option<Value>,
    }

    static CRASH_PLAN: Mutex<Option<CrashPlan>> = Mutex::new(None);

    pub(in super::super) fn set_plan(plan: Option<CrashPlan>) -> Option<CrashPlan> {
        let mut slot = CRASH_PLAN.lock().unwrap_or_else(PoisonError::into_inner);
        mem::replace(&mut *slot, plan)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum GateAt {
        GroupGone,
        Reap,
        CancelSent,
        BeforeReply,
    }

    pub(in super::super) struct GroupGoneGate {
        pub(in super::super) at: GateAt,
        pub(in super::super) reached: Sender<()>,
        pub(in super::super) release: Receiver<()>,
    }

    impl GroupGoneGate {
        fn hold(&self) -> Result<(), String> {
            self.reached.send(()).map_err(|e| e.to_string())?;
            self.release.recv().map_err(|e| e.to_string())
        }
    }

    static GATE: Mutex<Option<GroupGoneGate>> = Mutex::new(None);

    pub(in super::super) fn set_gate(gate: GroupGoneGate) {
        *GATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate);
    }

    type KeyedGates = Vec<(String, GroupGoneGate)>;

    static GATES_BY_EXECUTABLE: Mutex<KeyedGates> = Mutex::new(Vec::new());

    pub(in super::super) fn set_gate_for(executable: String, gate: GroupGoneGate) {
        let mut gates = GATES_BY_EXECUTABLE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        gates.push((executable, gate));
    }

    fn take_gate(executable: &str) -> Option<GroupGoneGate> {
        let mut gates = GATES_BY_EXECUTABLE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        gates.iter().position(|(e, _)| e == executable).map_or_else(
            || GATE.lock().unwrap_or_else(PoisonError::into_inner).take(),
            |i| Some(gates.swap_remove(i).1),
        )
    }

    struct HoldAfterGroupGone<'a> {
        real: &'a mut dyn AcpTurnHooks,
        gate: GroupGoneGate,
        armed: Cell<bool>,
    }

    impl AcpTurnHooks for HoldAfterGroupGone<'_> {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.real.on_before_spawn()
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.real.on_spawn_failed()
        }

        fn on_spawn(&mut self, group: &LiveGroup) -> Result<(), String> {
            self.real.on_spawn(group)?;
            if self.gate.at == GateAt::Reap {
                group.while_reaping(|| self.gate.hold())?;
                return Err(String::from("HELD_IN_REAP"));
            }
            Ok(())
        }

        fn on_group_gone(&mut self) -> Result<(), String> {
            if self.gate.at == GateAt::GroupGone {
                self.gate.hold()?;
            }
            self.real.on_group_gone()
        }

        fn defer_group_gone(&mut self, pgid: u32, err: &str) -> bool {
            self.real.defer_group_gone(pgid, err)
        }

        fn on_session(&mut self, sid: &str) -> Result<(), String> {
            self.real.on_session(sid)
        }

        fn before_prompt(&mut self, session: &str) -> Result<(), String> {
            self.real.before_prompt(session)
        }

        fn expected_session(&self) -> Option<&str> {
            self.real.expected_session()
        }

        fn on_prompt_dispatch(&mut self) -> Result<(), String> {
            self.armed.set(self.gate.at == GateAt::BeforeReply);
            self.real.on_prompt_dispatch()
        }

        fn cancel_requested(&self) -> bool {
            let seen = self.real.cancel_requested();
            if self.armed.replace(false) {
                self.gate.hold().unwrap_or_default();
            }
            seen
        }

        fn on_cancel_sent(&mut self) {
            if self.gate.at == GateAt::CancelSent {
                self.gate.hold().unwrap_or_default();
            }
            self.real.on_cancel_sent();
        }

        fn take_open(&mut self) -> Option<OpenAdapter> {
            self.real.take_open()
        }

        fn keep_open(&mut self, open: OpenAdapter) -> Option<OpenAdapter> {
            Some(open)
        }
    }

    struct CrashBeforePgid<'a> {
        real: &'a mut dyn AcpTurnHooks,
        plan: CrashPlan,
        crashed: bool,
    }

    impl CrashBeforePgid<'_> {
        fn snapshot_seat_file(&mut self) -> Result<(), String> {
            let raw = fs::read_to_string(&self.plan.seat_file).map_err(|e| e.to_string())?;
            self.plan.snapshot = Some(serde_json::from_str(&raw).map_err(|e| e.to_string())?);
            Ok(())
        }
    }

    impl AcpTurnHooks for CrashBeforePgid<'_> {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.real.on_before_spawn()?;
            let Some(adapter) = &self.plan.adapter else {
                return Ok(());
            };
            let mode = fs::Permissions::from_mode(0o755);
            fs::write(adapter, CRASH_ACP_PY)
                .and_then(|()| fs::set_permissions(adapter, mode))
                .map_err(|e| e.to_string())
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.snapshot_seat_file()?;
            self.real.on_spawn_failed()
        }

        fn on_spawn(&mut self, _group: &LiveGroup) -> Result<(), String> {
            self.snapshot_seat_file()?;
            self.crashed = true;
            Err(String::from("SIMULATED_HOST_CRASH"))
        }

        fn on_group_gone(&mut self) -> Result<(), String> {
            if self.crashed {
                return Err(String::from("SIMULATED_HOST_CRASH"));
            }
            self.real.on_group_gone()
        }

        fn defer_group_gone(&mut self, pgid: u32, err: &str) -> bool {
            !self.crashed && self.real.defer_group_gone(pgid, err)
        }

        fn on_session(&mut self, sid: &str) -> Result<(), String> {
            self.real.on_session(sid)
        }

        fn before_prompt(&mut self, session: &str) -> Result<(), String> {
            self.real.before_prompt(session)
        }

        fn expected_session(&self) -> Option<&str> {
            self.real.expected_session()
        }

        fn on_prompt_dispatch(&mut self) -> Result<(), String> {
            self.real.on_prompt_dispatch()
        }

        fn cancel_requested(&self) -> bool {
            self.real.cancel_requested()
        }
    }

    const CRASH_ACP_PY: &str = "#!/usr/bin/env python3\nimport sys\nsys.stdin.read()\n";

    #[expect(
        clippy::panic_in_result_fn,
        reason = "the panic stands in for the host process dying at the crash point"
    )]
    pub(in super::super) fn drive_with_crash_plan(
        call: (&Value, &StdioRequest),
        prompt: (Option<&str>, Option<&str>),
        real: &mut dyn AcpTurnHooks,
    ) -> Result<AcpRunOut, String> {
        if let Some(gate) = take_gate(&call.1.executable) {
            let ended = (gate.at == GateAt::Reap).then(|| gate.reached.clone());
            let out = run_acp_turn(
                call,
                prompt,
                &mut HoldAfterGroupGone {
                    real,
                    gate,
                    armed: Cell::new(false),
                },
            );
            if let Some(tx) = ended {
                tx.send(()).unwrap_or_default();
            }
            return out;
        }
        let Some(plan) = set_plan(None) else {
            return run_acp_turn(call, prompt, real);
        };
        let mut hooks = CrashBeforePgid {
            real,
            plan,
            crashed: false,
        };
        let out = run_acp_turn(call, prompt, &mut hooks);
        let crashed = hooks.crashed;
        set_plan(Some(hooks.plan));
        assert!(!crashed, "SIMULATED_HOST_CRASH");
        out
    }
}
