#[cfg(test)]
mod collect {
    use crate::cli::lib::crash_seam_test::crash_seam::{GateAt, GroupGoneGate, set_gate_for};
    use crate::cli::lib::draft::{TrailMode, open_home_trail};
    use crate::cli::lib::home::InstallationHome;
    use crate::cli::lib::host::{HostSession, load_host_state};
    use crate::cli::lib::host_runner::turn_identity::deferred_exit::deferred_exit_tests::{
        SeamReset, SeatLockHold, async_session,
    };
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::add_machine;
    use crate::cli::lib::recovery_r2_test::recovery_r2::fixture::{
        SEAT, Team, close, edit_config, ended, pass, passes, read_json, recorded, seat_prompts,
        staged_text, state_file, team,
    };
    use crate::cli::lib::recovery_r2_test::recovery_r2::seam::{go_on, stop_at};
    use crate::cli::lib::seat_state::write_seat_state;
    use crate::cli::lib::turn_completion::{Ready, Staged, load, remove};
    use crate::cli::{Binding, Receipt};
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use telar_core::protocol::{ExactJson, sha256_hex};
    use telar_core::trail::{Fact, TrailStore as _, WorkOutcome};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_std::host::ActiveLease;

    const MODES: [&str; 2] = ["turn", "live"];
    const SURFACE: &str = "acme/surface/chat/1";
    const SURFACE_DECL: &str = "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\nconst reviewer =";

    struct Rig {
        t: Team,
        machine: InstallationHome,
        at: i64,
        grant: ActiveLease,
        pgid: u32,
        boot_returns: usize,
    }

    fn machine_team(
        tag: &str,
        mode: &str,
        turns: &[Value],
        surface: Option<&str>,
    ) -> (Team, InstallationHome, i64) {
        let t = team(tag, (turns, None), (mode, 1));
        if surface.is_some() {
            let inst = fs::read_to_string(t.dir.join("installation.ts")).unwrap();
            let inst = inst
                .replace("defineRuntime,", "defineRuntime, defineSurface,")
                .replace(
                    "import { acpRuntime }",
                    "import { acpRuntime, terminalSurface }",
                )
                .replace("const reviewer =", SURFACE_DECL)
                .replace(
                    "runtimes: [acpRuntime, faulty],",
                    "runtimes: [acpRuntime, faulty], surfaces: [chat],",
                );
            fs::write(t.dir.join("installation.ts"), inst).unwrap();
        }
        let (machine, at) = add_machine(t.dir.parent().unwrap(), &t.env, &t.dir);
        let reviewer = surface.map_or_else(
            || String::from("reviewer: { machine: \"machine\", mode:"),
            |surface| format!("reviewer: {{ surface: \"{surface}\", machine: \"machine\", mode:"),
        );
        edit_config(&t, "reviewer: { mode:", &reviewer);
        edit_config(&t, "acct-a", "acct-u");
        let loaded = load_host_state(&t.dir).unwrap();
        assert_eq!(loaded.config.seating.is_live("reviewer"), mode == "live");
        (t, machine, at)
    }

    fn hold_worker(
        t: &Team,
        session: &mut HostSession,
        at: i64,
    ) -> (ActiveLease, u32, SeatLockHold) {
        let exe = t.dir.join("fake-acp").display().to_string();
        let (reached_tx, reached_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let gate = GroupGoneGate {
            at: GateAt::GroupGone,
            reached: reached_tx,
            release: release_rx,
        };
        set_gate_for(exe, gate);
        let worker_done = session.watch_worker_finish();
        pass(t, (session, at), &mut Vec::new());
        reached_rx.recv().unwrap();
        let held = t.home.read_seat_state(SEAT).unwrap();
        let lock = SeatLockHold::acquire(&t.home, SEAT);
        release_tx.send(()).unwrap();
        worker_done.recv().unwrap();
        assert!(session.wait_for_finished_turn());
        (held.lease.unwrap(), held.active_pgid.unwrap(), lock)
    }

    fn start(tag: &str, mode: &str) -> (Rig, HostSession, SeatLockHold) {
        let turns = [ended("end_turn", 2000), ended("end_turn", 500)];
        let (t, machine, at) = machine_team(tag, mode, &turns, None);
        let mut session = async_session(&t);
        let (grant, pgid, lock) = hold_worker(&t, &mut session, at);
        let rig = Rig {
            t,
            machine,
            at,
            grant,
            pgid,
            boot_returns: 0,
        };
        (rig, session, lock)
    }

    fn lease_phase(machine: &InstallationHome, case: &str) -> String {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let mut leases = opened.engine.case_snapshots();
        let lease = leases.find(|s| s.id().as_str() == case).unwrap();
        lease.state().as_str().to_owned()
    }

    fn returns(machine: &InstallationHome, case: &str) -> usize {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        let kind = ExactJson::String(String::from("return"));
        entries
            .into_iter()
            .filter_map(|raw| raw.check().ok())
            .filter(|e| {
                let Fact::AnswerRecorded {
                    case_id, payload, ..
                } = e.fact()
                else {
                    return false;
                };
                case_id.as_str() == case && payload.get("kind") == Some(&kind)
            })
            .count()
    }

    fn set_last_state(t: &Team, value: &str) {
        let path = state_file(t, "seats", SEAT);
        let mut st = read_json(&path);
        st["lastState"] = json!(value);
        fs::write(&path, st.to_string()).unwrap();
    }

    fn ready_of(t: &Team) -> Option<Ready> {
        match load(&t.home, SEAT).unwrap() {
            Some(Staged::Ready(ready)) => Some(*ready),
            Some(_) | None => None,
        }
    }

    fn assert_open(r: &Rig, label: &str) {
        let held = r.t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(held.lease.as_ref(), Some(&r.grant), "{label}");
        let case = &r.grant.case;
        assert_eq!(lease_phase(&r.machine, case), "granted", "{label}");
        assert_eq!(returns(&r.machine, case), 0, "{label}");
        assert_eq!(recorded(&r.t).charges.len(), 0, "{label}");
        assert_eq!(seat_prompts(&r.t, SEAT), 1, "{label}");
    }

    fn assert_collected(r: &Rig, label: &str) {
        assert_open(r, label);
        let ready = ready_of(&r.t).unwrap_or_else(|| panic!("{label}: no Ready"));
        assert!(ready.deferred, "{label}");
        assert_eq!(ready.launch.grant.as_ref(), Some(&r.grant), "{label}");
    }

    fn assert_settled_once(r: &Rig, ready: &Ready, label: &str) {
        let case = &r.grant.case;
        assert_ne!(lease_phase(&r.machine, case), "granted", "{label}");
        assert_eq!(returns(&r.machine, case), 1, "{label}");
        let state = r.t.home.read_seat_state(SEAT).unwrap();
        assert!(state.lease.is_none(), "{label}");
        assert!(state.completion_conflict.is_none(), "{label}");
        assert_eq!(state.active_pgid, None, "{label}");
        assert_eq!(state.completed_turns, 1, "{label}");
        assert_eq!(staged_text(&r.t, SEAT), None, "{label}");
        assert_eq!(seat_prompts(&r.t, SEAT), 1, "{label}");
        let rec = recorded(&r.t);
        assert_eq!(rec.charges.len(), 1, "{label}");
        let work = &rec.charges[0];
        assert_eq!(*work, ready.work.to_work().unwrap(), "{label}");
        assert_eq!(work.outcome, Some(WorkOutcome::Done), "{label}");
        let ev = work.evidence.as_ref().unwrap().to_exact_json().to_value();
        assert_eq!(ev["readings"]["tokens.input"], json!(2000), "{label}");
        assert_eq!(ev["readings"]["tokens.output"], json!(200), "{label}");
    }

    fn fresh_restarts_change_nothing(r: &Rig, ready: &Ready) {
        for n in [20_000, 40_000] {
            let err = passes(
                &r.t,
                &[
                    r.at.saturating_add(n),
                    r.at.saturating_add(n).saturating_add(1_000),
                ],
            );
            assert!(
                !err.contains("CONFLICT") && !err.contains("FAILED"),
                "{err}"
            );
            assert_settled_once(r, ready, &format!("restart {n}"));
        }
    }

    #[test]
    fn busy_collection_mismatch_keeps_the_grant_open_until_repair() {
        for mode in MODES {
            let label = format!("{mode} busy");
            let (r, mut session, lock) = start(&format!("collect-busy-{mode}"), mode);
            assert_open(&r, &label);
            assert_eq!(
                r.t.home.read_seat_state(SEAT).unwrap().active_pgid,
                Some(r.pgid)
            );
            assert!(ready_of(&r.t).is_none(), "{label}");
            set_last_state(&r.t, "idle");
            pass(
                &r.t,
                (&mut session, r.at.saturating_add(1_000)),
                &mut Vec::new(),
            );
            assert_collected(&r, &label);
            assert_eq!(
                r.t.home.read_seat_state(SEAT).unwrap().active_pgid,
                Some(r.pgid)
            );
            let ready = ready_of(&r.t).unwrap();
            drop(close(&r.t, session, &mut Vec::new()));
            lock.release();
            assert_collected(&r, &label);
            for n in [10_000, 20_000] {
                let err = passes(&r.t, &[r.at.saturating_add(n)]);
                assert!(err.contains("COMPLETION_CONFLICT"), "{label} {n}: {err}");
                assert!(
                    r.t.home
                        .read_seat_state(SEAT)
                        .unwrap()
                        .completion_conflict
                        .is_some()
                );
                assert_collected(&r, &format!("{label} {n}"));
            }
            set_last_state(&r.t, "working");
            let err = passes(&r.t, &[r.at.saturating_add(30_000)]);
            assert!(
                !err.contains("FAILED") && !err.contains("CONFLICT"),
                "{err}"
            );
            assert_settled_once(&r, &ready, &label);
            fresh_restarts_change_nothing(&r, &ready);
        }
    }

    const STEPS: [&str; 6] = ["append", "commit", "state", "turn", "lease", "remove"];

    #[test]
    fn repaired_mismatch_stopped_at_each_step_settles_once() {
        let _reset = SeamReset;
        for mode in MODES {
            for step in STEPS {
                let label = format!("{mode} {step}");
                let (r, mut session, lock) = start(&format!("collect-{step}-{mode}"), mode);
                lock.release();
                set_last_state(&r.t, "idle");
                let mut err = Vec::new();
                pass(&r.t, (&mut session, r.at.saturating_add(1_000)), &mut err);
                assert_collected(&r, &label);
                let ready = ready_of(&r.t).unwrap();
                pass(&r.t, (&mut session, r.at.saturating_add(2_000)), &mut err);
                assert_collected(&r, &label);
                set_last_state(&r.t, "working");
                stop_at(SEAT, step);
                let clock = ManualClock::new(TimestampMs::new(r.at.saturating_add(3_000)));
                let res = session.run_loaded_pass_with_clock(&clock, &mut err);
                go_on();
                let stopped = res.err().unwrap_or_default();
                assert!(
                    stopped.contains(&format!(
                        "CRASH_SEAM: settlement of {SEAT} stopped at {step}"
                    )),
                    "{label}: {stopped}"
                );
                let held = r.t.home.read_seat_state(SEAT).unwrap();
                let (charged, returned) = match step {
                    "append" | "commit" => (0, 0),
                    "state" | "turn" | "lease" => (1, 0),
                    _ => (1, 1),
                };
                let case = &r.grant.case;
                assert_eq!(held.lease.is_none(), returned == 1, "{label}");
                assert_eq!(returns(&r.machine, case), returned, "{label}");
                assert_eq!(recorded(&r.t).charges.len(), charged, "{label}");
                let phase = lease_phase(&r.machine, case);
                assert_eq!(phase == "granted", returned == 0, "{label}: {phase}");
                assert!(staged_text(&r.t, SEAT).is_some(), "{label}");
                assert_eq!(seat_prompts(&r.t, SEAT), 1, "{label}");
                drop(close(&r.t, session, &mut err));
                let err = passes(&r.t, &[r.at.saturating_add(10_000)]);
                assert!(
                    !err.contains("FAILED") && !err.contains("CONFLICT"),
                    "{label}: {err}"
                );
                assert_settled_once(&r, &ready, &label);
                fresh_restarts_change_nothing(&r, &ready);
            }
        }
    }

    fn key_dir(root: &Path) -> PathBuf {
        let dir = root.join("keys");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        for (purpose, scope, key) in [("operator", "", 7_u8), ("surface", SURFACE, 9_u8)] {
            let path = dir.join(sha256_hex(&format!("acme\0{purpose}\0{scope}")));
            let hex = format!("{key:02x}").repeat(32);
            fs::write(&path, format!("{hex}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        dir
    }

    fn submit_session(t: &Team, keys: &Path) -> HostSession {
        let mut session = async_session(t);
        session.enable_conversation_submit(keys);
        session
    }

    fn all_returns(machine: &InstallationHome) -> usize {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let cases: Vec<String> = opened
            .engine
            .case_snapshots()
            .map(|s| s.id().as_str().to_owned())
            .collect();
        cases.iter().map(|c| returns(machine, c)).sum()
    }

    fn assert_submit_open(r: &Rig, label: &str) {
        let held = r.t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(held.lease.as_ref(), Some(&r.grant), "{label}");
        let case = &r.grant.case;
        assert_eq!(lease_phase(&r.machine, case), "granted", "{label}");
        assert_eq!(returns(&r.machine, case), 0, "{label}");
        assert_eq!(all_returns(&r.machine), r.boot_returns, "{label}");
        assert_eq!(recorded(&r.t).charges.len(), 1, "{label}");
        assert_eq!(seat_prompts(&r.t, SEAT), 2, "{label}");
    }

    struct Submit {
        rig: Rig,
        keys: PathBuf,
        binding: Binding,
    }

    const REQUEST: &str = "req-1";
    const BODY: &str = "submit body 7f3a";

    fn binding_of(session: &str) -> Binding {
        let profile = "telar.std/runtime/acp/1@acct-u";
        Binding {
            instance: String::from("acme"),
            surface: String::from(SURFACE),
            seat: String::from(SEAT),
            generation: sha256_hex(&format!("{profile}\0{session}")),
        }
    }

    fn submit_start(mode: &str) -> (Submit, HostSession, SeatLockHold) {
        let turns = [
            ended("end_turn", 100),
            ended("end_turn", 2000),
            ended("end_turn", 500),
        ];
        let (t, machine, at) = machine_team(
            &format!("collect-submit-{mode}"),
            mode,
            &turns,
            Some(SURFACE),
        );
        let keys = key_dir(t.dir.parent().unwrap());
        let first = passes(&t, &[at]);
        assert!(
            !first.contains("FAILED") && !first.contains("CONFLICT"),
            "{first}"
        );
        assert_eq!(recorded(&t).charges.len(), 1, "{mode}");
        let seat = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(
            all_returns(&machine),
            usize::from(seat.lease.is_none()),
            "{mode}"
        );
        let binding = binding_of(&seat.profile_sessions["telar.std/runtime/acp/1@acct-u"]);
        let mut host = submit_session(&t, &keys);
        pass(&t, (&mut host, at.saturating_add(1_000)), &mut Vec::new());
        let queued = host.submit_request(&keys, (&binding, REQUEST), BODY);
        assert_eq!(queued, Ok(Receipt::Pending), "{mode}");
        let (grant, pgid, lock) = hold_worker(&t, &mut host, at.saturating_add(2_000));
        assert!(
            seat.lease.is_none_or(|old| old.case != grant.case),
            "{mode}"
        );
        let boot_returns = all_returns(&machine);
        assert_eq!(boot_returns, 1, "{mode}");
        let rig = Rig {
            t,
            machine,
            at,
            grant,
            pgid,
            boot_returns,
        };
        (Submit { rig, keys, binding }, host, lock)
    }

    fn assert_executing(s: &Submit, host: &HostSession, label: &str) {
        let status = host.request_status(&s.binding, REQUEST).unwrap().unwrap();
        assert_eq!(status.receipt, Receipt::Executing, "{label}");
    }

    fn collect_under_lock(s: &Submit, host: &mut HostSession, label: &str) -> Ready {
        let r = &s.rig;
        assert_submit_open(r, label);
        assert!(ready_of(&r.t).is_none(), "{label}");
        pass(&r.t, (host, r.at.saturating_add(3_000)), &mut Vec::new());
        assert_submit_open(r, label);
        let ready = ready_of(&r.t).unwrap();
        assert!(ready.deferred && ready.launch.submit.is_some(), "{label}");
        assert_eq!(ready.launch.grant.as_ref(), Some(&r.grant), "{label}");
        ready
    }

    fn stop_at_receipt(s: &Submit, label: &str) {
        let r = &s.rig;
        let mut host = submit_session(&r.t, &s.keys);
        assert_executing(s, &host, label);
        stop_at(SEAT, "receipt");
        let clock = ManualClock::new(TimestampMs::new(r.at.saturating_add(4_000)));
        let res = host.run_loaded_pass_with_clock(&clock, &mut Vec::new());
        go_on();
        let stopped = res.err().unwrap_or_default();
        let seam = format!("CRASH_SEAM: settlement of {SEAT} stopped at receipt");
        assert!(stopped.contains(&seam), "{label}: {stopped}");
        let case = &r.grant.case;
        assert_eq!(returns(&r.machine, case), 1, "{label}");
        assert_ne!(lease_phase(&r.machine, case), "granted", "{label}");
        assert!(
            r.t.home.read_seat_state(SEAT).unwrap().lease.is_none(),
            "{label}"
        );
        assert_eq!(recorded(&r.t).charges.len(), 2, "{label}");
        assert!(staged_text(&r.t, SEAT).is_some(), "{label}");
        assert_executing(s, &host, label);
        drop(close(&r.t, host, &mut Vec::new()));
    }

    fn assert_submit_settled(s: &Submit, ready: &Ready, (n, label): (i64, &str)) {
        let r = &s.rig;
        let mut host = submit_session(&r.t, &s.keys);
        let mut err = Vec::new();
        pass(&r.t, (&mut host, r.at.saturating_add(n)), &mut err);
        pass(
            &r.t,
            (&mut host, r.at.saturating_add(n).saturating_add(1_000)),
            &mut err,
        );
        let settled = Receipt::Settled {
            work: ready.work.id.clone(),
        };
        let status = host.request_status(&s.binding, REQUEST).unwrap().unwrap();
        assert_eq!(status.receipt, settled, "{label} {n}");
        let retried = host.submit_request(&s.keys, (&s.binding, REQUEST), BODY);
        assert_eq!(retried, Ok(settled), "{label} {n}");
        let stderr = close(&r.t, host, &mut err);
        assert!(
            !stderr.contains("CONFLICT") && !stderr.contains("FAILED"),
            "{stderr}"
        );
        assert_eq!(returns(&r.machine, &r.grant.case), 1, "{label} {n}");
        assert_eq!(
            all_returns(&r.machine),
            r.boot_returns.saturating_add(1),
            "{label} {n}"
        );
        assert_eq!(seat_prompts(&r.t, SEAT), 2, "{label} {n}");
        assert_eq!(staged_text(&r.t, SEAT), None, "{label} {n}");
        let rec = recorded(&r.t);
        assert_eq!(rec.charges.len(), 2, "{label} {n}");
        assert_eq!(rec.charges[1], ready.work.to_work().unwrap(), "{label} {n}");
        let ev = rec.charges[1]
            .evidence
            .as_ref()
            .unwrap()
            .to_exact_json()
            .to_value();
        assert_eq!(ev["readings"]["tokens.input"], json!(2000), "{label} {n}");
        assert_eq!(
            rec.charges[1].outcome,
            Some(WorkOutcome::Done),
            "{label} {n}"
        );
        assert_eq!(ev["readings"]["tokens.output"], json!(200), "{label} {n}");
        let usd = ev["readings"]["usd"].as_f64().unwrap();
        assert!((usd - 0.076).abs() < 1e-9, "{label} {n}: {usd}");
    }

    #[test]
    fn a_leased_deferred_submit_stopped_at_receipt_settles_once() {
        let _reset = SeamReset;
        for mode in MODES {
            let label = format!("{mode} submit");
            let (s, mut host, lock) = submit_start(mode);
            let ready = collect_under_lock(&s, &mut host, &label);
            drop(close(&s.rig.t, host, &mut Vec::new()));
            lock.release();
            stop_at_receipt(&s, &label);
            for n in [10_000, 20_000] {
                assert_submit_settled(&s, &ready, (n, &label));
            }
        }
    }

    #[test]
    fn a_committed_only_submit_repairs_from_its_commitment() {
        let _reset = SeamReset;
        for mode in MODES {
            let label = format!("{mode} repair");
            let (s, mut host, lock) = submit_start(mode);
            let ready = collect_under_lock(&s, &mut host, &label);
            drop(close(&s.rig.t, host, &mut Vec::new()));
            lock.release();
            stop_at_receipt(&s, &label);
            remove(&s.rig.t.home, SEAT).unwrap();
            assert_eq!(staged_text(&s.rig.t, SEAT), None, "{label}");
            for n in [10_000, 20_000] {
                assert_submit_settled(&s, &ready, (n, &label));
            }
        }
    }

    #[test]
    fn a_committed_only_submit_with_unproven_effects_blocks_the_seat() {
        let _reset = SeamReset;
        for mode in MODES {
            let label = format!("{mode} unproven");
            let (s, mut host, lock) = submit_start(mode);
            let _ready = collect_under_lock(&s, &mut host, &label);
            drop(close(&s.rig.t, host, &mut Vec::new()));
            lock.release();
            stop_at_receipt(&s, &label);
            remove(&s.rig.t.home, SEAT).unwrap();
            let mut state = s.rig.t.home.read_seat_state(SEAT).unwrap();
            state.completed_turns = state.completed_turns.saturating_sub(1);
            write_seat_state(&s.rig.t.home, SEAT, &state).unwrap();
            let mut host = submit_session(&s.rig.t, &s.keys);
            let mut err = Vec::new();
            pass(
                &s.rig.t,
                (&mut host, s.rig.at.saturating_add(10_000)),
                &mut err,
            );
            let status = host.request_status(&s.binding, REQUEST).unwrap().unwrap();
            assert_eq!(status.receipt, Receipt::Executing, "{label}");
            let stderr = close(&s.rig.t, host, &mut err);
            assert!(stderr.contains("COMPLETION_CONFLICT"), "{label}: {stderr}");
            assert_eq!(seat_prompts(&s.rig.t, SEAT), 2, "{label}");
            assert_eq!(recorded(&s.rig.t).charges.len(), 2, "{label}");
        }
    }
}
