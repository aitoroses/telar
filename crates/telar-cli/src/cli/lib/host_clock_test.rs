#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_init::cmd_init;
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{PassClock, ensure_trail_initialized, execute_pass, load_host_state};
    use super::super::sources::SourceReports;
    use serde::Deserialize;
    use std::fs;
    use std::path::Path;
    use telar_core::world::{Clock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;
    use telar_std::host::NudgePhase;

    const INSTALLATION_JS: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "clock-demo",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["worker"], requires: [], admitsImpossible: false } },
  roles: { worker: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "work",
  protocols: {
    work: {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        {
          name: "finish",
          from: "open",
          to: "done",
          needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }],
          then: [],
        },
      ],
    },
  },
  roster: {
    seating: {},
    bindings: { worker: { by: "case" } },
    caps: {},
    grants: {
      "clock-demo": {
        roots: [{ root: "harness" }],
        files: [{ root: "harness", mode: "read-write" }],
      },
    },
  },
};

const fakeRunner = defineRunner({
  id: "clock-demo/runner/fake/1",
  options: {
    "~standard": {
      version: 1,
      vendor: "clock-demo",
      validate(raw) {
        return { value: raw ?? {} };
      },
    },
  },
  wake({ seat, ref }, powers) {
    let count = 0;
    try { count = JSON.parse(powers.files.read("harness", "wakes.json")).count || 0; } catch {}
    count += 1;
    const runnerRef = ref ?? `thread-${seat.seat}`;
    powers.files.write("harness", "wakes.json", JSON.stringify({ count }));
    return {
      ref: runnerRef,
      state: "idle",
      holder: { runner: "fake", thread: runnerRef },
      work: [{ id: `w-${count}`, startedAt: "2026-12-08T10:00:00.000Z", endedAt: "2026-12-08T10:00:01.000Z" }],
    };
  },
  poll({ ref }) {
    return { ref, state: "idle" };
  },
  end() {},
});

export const demo = defineInstallation({
  name: "clock-demo",
  capabilities: ["files"],
  runners: [fakeRunner],
  seating: {
    runner: "clock-demo/runner/fake/1",
    stuck: { backoffMs: [600000, 1200000, 2400000] },
  },
  spec: () => spec,
});
export { demo as "clock-demo" };
export const declare = demo.declare;
export const call = demo.call;
"#;

    struct FakePassClock {
        utc_ms: i64,
        monotonic_ms: i64,
    }

    impl Clock for FakePassClock {
        fn now_utc_ms(&self) -> TimestampMs {
            TimestampMs::new(self.utc_ms)
        }
    }

    impl PassClock for FakePassClock {
        fn backoff_now_ms(&self) -> i64 {
            self.monotonic_ms
        }
    }

    fn test_env(root: &Path) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    #[derive(Deserialize)]
    struct WakeCount {
        count: u64,
    }

    fn wake_count(root: &Path) -> u64 {
        let raw = fs::read_to_string(root.join("state/telar/clock-demo/roots/harness/wakes.json"))
            .unwrap();
        serde_json::from_str::<WakeCount>(&raw).unwrap().count
    }

    #[test]
    fn stuck_backoff_ignores_wall_clock_jumps_and_fires_on_elapsed_time() {
        let root = scratch("host-stuck-clock").unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        fs::write(team.join("installation.mjs"), INSTALLATION_JS).unwrap();
        let env = test_env(&root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_init("./installation.mjs", &team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        fs::write(
        team.join("telar.config.ts"),
        "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"clock-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"T\" } }] } as unknown as Parameters<typeof demo.config>[0]);\n",
    )
    .unwrap();

        let loaded = load_host_state(&team).unwrap();
        let home = InstallationHome::resolve("clock-demo", &env).unwrap();
        home.ensure_created(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();

        let mut reports = SourceReports::default();
        let mut clock = FakePassClock {
            utc_ms: 1_000_000,
            monotonic_ms: 1_000_000,
        };
        for _ in 0..3 {
            execute_pass(&loaded, &home, &clock, (&mut reports, &mut err)).unwrap();
        }
        let stuck = home.read_told("s-000001").unwrap().unwrap();
        assert_eq!(stuck.phase, NudgePhase::Stuck);
        assert_eq!(stuck.next_wake_at_ms, Some(1_600_000));
        assert_eq!(wake_count(&root), 2);

        clock.utc_ms = 1_660_000;
        execute_pass(&loaded, &home, &clock, (&mut reports, &mut err)).unwrap();
        let after_forward_utc = home.read_told("s-000001").unwrap().unwrap();
        assert_eq!(after_forward_utc.stuck_rewakes, 0);
        assert!(!after_forward_utc.stuck_in_flight);
        assert_eq!(wake_count(&root), 2);

        clock.utc_ms = 340_000;
        clock.monotonic_ms = 1_600_000;
        execute_pass(&loaded, &home, &clock, (&mut reports, &mut err)).unwrap();
        let after_elapsed = home.read_told("s-000001").unwrap().unwrap();
        assert_eq!(after_elapsed.stuck_rewakes, 1);
        assert!(after_elapsed.stuck_in_flight);
        assert_eq!(wake_count(&root), 3);
    }
}
