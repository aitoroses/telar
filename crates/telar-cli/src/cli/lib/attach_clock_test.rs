#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::attach::write_attach_work;
    use super::super::config_update::cmd_update;
    use super::super::draft::{OpenedTrail, TrailMode, open_trail_from};
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{ensure_trail_initialized, load_host_state};
    use super::super::plugins::InstallationSource;
    use super::super::seat_hold::{SeatHoldFile, claim_seat_hold, release_seat_hold};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{CaseId, DataMap, NonEmptyString, ProtocolName, RoleName};
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Work, WorkOutcome};
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_powers::process::{ExitCode, current_pid};
    use telar_scratch::scratch;

    const SURFACE: &str = "telar.std/surface/terminal/1";

    fn spec() -> Value {
        json!({
            "format": "telar.spec/1", "name": "clock-attach",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {"work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [{"name": "finish", "from": "open", "to": "done",
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}]
            }},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn installed(root: &Path) -> (PathBuf, InstallationHome) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let module = format!(
            "import {{ defineInstallation }} from \"telar/spec\";\nexport const demo = defineInstallation({{ name: \"clock-attach\", spec: () => ({}) }});\nexport {{ demo as \"clock-attach\" }};\nexport const declare = demo.declare;\nexport const call = demo.call;\n",
            spec()
        );
        let cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"clock-attach\", seating: { roles: { lead: { manual: true } } } });\n";
        fs::write(team.join("installation.mjs"), module).unwrap();
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        let dir = |d: &str| Some(root.join(d).display().to_string());
        let env = CliEnv {
            xdg_config_home: dir("config"),
            xdg_data_home: dir("data"),
            xdg_state_home: dir("state"),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("clock-attach", &env).unwrap();
        home.ensure_created(&team).unwrap();
        (team, home)
    }

    fn bound_seat(t: &mut OpenedTrail) -> SeatId {
        let work = ProtocolName::new("work").unwrap();
        t.engine.open_case(&work, DataMap::new()).unwrap();
        let key = SeatKey::Case {
            case_id: CaseId::new("c-000001").unwrap(),
        };
        let sid = t.engine.bind_seat(RoleName::new("lead").unwrap(), key);
        t.commit().unwrap();
        sid.unwrap().seat_id
    }

    fn last_at(home: &InstallationHome, kind: &str) -> i64 {
        let db = Connection::open(home.trail_path()).unwrap();
        let sql = "SELECT at_ms FROM facts WHERE kind = ?1 ORDER BY seq DESC LIMIT 1";
        db.query_row(sql, [kind], |r| r.get(0)).unwrap()
    }

    fn work(id: &str) -> Work {
        let ne = |s: &str| NonEmptyString::new(s).unwrap();
        Work {
            id: ne(id),
            started_at: ne("2026-12-13T00:00:00Z"),
            ended_at: ne("2026-12-13T00:00:01Z"),
            evidence: None,
            cases: Vec::new(),
            outcome: Some(WorkOutcome::Done),
            profile: None,
            session: None,
        }
    }

    #[test]
    fn attach_stamps_its_work_and_hold_release_at_the_wall_clock_it_reads() {
        let root = scratch("attach-clock").unwrap();
        let (team, home) = installed(&root);
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let cs = loaded.config.spec.cases();
        let mut t = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let sid = bound_seat(&mut t);
        let pid = current_pid();
        let hold = SeatHoldFile {
            pid,
            force: false,
            requested_at_ms: 0,
            attached_at_ms: None,
            child_pid: None,
        };
        claim_seat_hold(&mut t, (cs, &home, &sid), (&hold, SURFACE)).unwrap();
        let claim = last_at(&home, "seat-bound");
        let mut wall = ManualClock::new(TimestampMs::new(claim.saturating_add(60_000)));
        write_attach_work(&mut t, (cs, &sid, &wall), work("w-attach")).unwrap();
        assert_eq!(last_at(&home, "work-recorded"), wall.now_utc_ms().as_i64());
        wall.set(TimestampMs::new(claim.saturating_add(120_000)));
        release_seat_hold(&mut t, (cs, &home, &sid), (pid, &wall)).unwrap();
        assert_eq!(last_at(&home, "seat-bound"), wall.now_utc_ms().as_i64());
    }
}
