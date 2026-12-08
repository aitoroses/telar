#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    const STUCK_INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "acme",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: {
    ops: { authorizedRoles: ["worker", "supervisor"], requires: [], admitsImpossible: false },
  },
  roles: {
    worker: { view: "all" },
    supervisor: { view: "all" },
  },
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
    supervise: {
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
          needs: [{ kind: "answer", roles: ["supervisor"], shape: "empty" }],
          then: [],
        },
      ],
    },
  },
  roster: {
    seating: {},
    bindings: {
      worker: { by: "case" },
      supervisor: { by: "all" },
    },
    caps: {},
    grants: {
      acme: {
        roots: [{ root: "harness" }],
        files: [{ root: "harness", mode: "read-write" }],
      },
    },
  },
};

const readCtrl = (powers) => {
  try {
    return JSON.parse(powers.files.read("harness", "ctrl.json"));
  } catch {
    return { seq: 0, wakes: [], pollState: {}, lastReply: {} };
  }
};

const writeCtrl = (powers, ctrl) => {
  powers.files.write("harness", "ctrl.json", JSON.stringify(ctrl));
};

const fakeRunner = defineRunner({
  id: "acme/runner/fake/1",
  options: {
    "~standard": {
      version: 1,
      vendor: "acme",
      validate(raw) {
        if (raw === undefined) return { value: {} };
        if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
          return { issues: [{ message: "options must be an object" }] };
        }
        for (const [k, v] of Object.entries(raw)) {
          if (k !== "tag") return { issues: [{ path: [k], message: "unknown option" }] };
          if (typeof v !== "string" || !v) {
            return { issues: [{ path: [k], message: "must be non-empty" }] };
          }
        }
        return { value: raw };
      },
    },
  },
  wake({ seat, prompt, ref, continuing }, powers) {
    const ctrl = readCtrl(powers);
    ctrl.seq = (ctrl.seq || 0) + 1;
    const runnerRef = ref ?? `thread-${seat.seat}`;
    ctrl.wakes.push({
      seat: seat.seat,
      role: seat.role,
      ref: runnerRef,
      hadRef: ref !== undefined,
      continuing,
      prompt,
    });
    const reply = (ctrl.lastReply && ctrl.lastReply[seat.seat]) || undefined;
    const wakeState = (ctrl.wakeState && ctrl.wakeState[seat.seat]) || "idle";
    const work =
      wakeState === "idle"
        ? [{ id: `w-${ctrl.seq}`, startedAt: "2026-12-08T10:00:00.000Z", endedAt: "2026-12-08T10:00:01.000Z" }]
        : [];
    writeCtrl(powers, ctrl);
    return {
      ref: runnerRef,
      state: wakeState,
      holder: { runner: "fake", thread: runnerRef },
      ...(work.length > 0 ? { work } : {}),
      ...(reply !== undefined ? { lastReply: reply } : {}),
    };
  },
  poll({ ref }, powers) {
    const ctrl = readCtrl(powers);
    const state = (ctrl.pollState && ctrl.pollState[ref]) || "idle";
    return { ref, state };
  },
  end() {},
});

export const acme = defineInstallation({
  name: "acme",
  capabilities: ["files"],
  runners: [fakeRunner],
  seating: {
    runner: "acme/runner/fake/1",
    stuck: { notifyRole: "supervisor" },
  },
  spec: () => spec,
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    struct Harness {
        root: Scratch,
        dir: PathBuf,
    }

    impl Harness {
        fn new(initial_cases: &str, seating_override: &str) -> Self {
            let root = scratch("telar-host-stuck").unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.mjs"), STUCK_INSTALLATION).unwrap();
            let h = Self { root, dir };
            h.telar()
                .args(["init", "./installation.mjs"])
                .assert()
                .code(0);
            h.write_config(initial_cases, seating_override);
            h
        }

        fn write_config(&self, initial_cases: &str, seating_override: &str) {
            let cfg = format!(
                r#"import {{ acme }} from "./installation.mjs";

export default acme.config({{
  name: "acme",
  initialCases: [{initial_cases}],
  {seating_override}
}} as unknown as Parameters<typeof acme.config>[0]);
"#
            );
            fs::write(self.dir.join("telar.config.ts"), cfg).unwrap();
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", self.root.join("config"))
                .env("XDG_DATA_HOME", self.root.join("data"))
                .env("XDG_STATE_HOME", self.root.join("state"));
            cmd
        }

        fn state_dir(&self) -> PathBuf {
            self.root.join("state/telar/acme")
        }

        fn ctrl_path(&self) -> PathBuf {
            self.state_dir().join("roots/harness/ctrl.json")
        }

        fn read_ctrl(&self) -> Value {
            let raw = fs::read_to_string(self.ctrl_path()).unwrap();
            serde_json::from_str(&raw).unwrap()
        }

        fn write_ctrl(&self, val: &Value) {
            let path = self.ctrl_path();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, serde_json::to_string(val).unwrap()).unwrap();
        }

        fn read_told(&self, seat: &str) -> Value {
            let raw =
                fs::read_to_string(self.state_dir().join(format!("told/{seat}.json"))).unwrap();
            serde_json::from_str(&raw).unwrap()
        }

        fn write_told(&self, seat: &str, val: &Value) {
            let path = self.state_dir().join(format!("told/{seat}.json"));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, serde_json::to_string_pretty(val).unwrap()).unwrap();
        }

        fn expire_backoff(&self, seat: &str) {
            let mut rec = self.read_told(seat);
            rec["nextWakeAtMs"] = json!(1);
            self.write_told(seat, &rec);
        }

        fn host_once(&self) {
            self.telar().args(["host", "--once"]).assert().code(0);
        }

        fn answer_finish(&self, seat: &str, case_id: &str) {
            let answer_file = self.root.join(format!("ans-{case_id}.json"));
            fs::write(&answer_file, "{}").unwrap();
            self.telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["answer", case_id, answer_file.to_str().unwrap()])
                .assert()
                .code(0);
        }

        fn trail_path(&self) -> PathBuf {
            self.root.join("data/telar/acme/trail.sqlite")
        }
    }

    fn assert_check_refused(h: &Harness, seating: &str, want_code: &str, want_substr: &str) {
        h.write_config(
            r#"{ kind: "open", protocol: "work", data: { title: "T" } }"#,
            seating,
        );
        let out = h.telar().arg("check").output().unwrap();
        assert!(!out.status.success(), "expected failure for {seating}");
        let refused = parse_refusal(&out.stdout);
        let code = refused["code"].as_str().unwrap();
        let msg = refused["message"].as_str().unwrap();
        assert_eq!(code, want_code, "msg={msg}");
        assert!(
            msg.contains(want_substr),
            "expected {want_substr:?} in {msg}"
        );
    }

    fn trail_contains_text(trail: &Path, needle: &str) -> bool {
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn.prepare("SELECT payload FROM facts").unwrap();
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows.iter().any(|r| r.contains(needle))
    }

    #[test]
    fn seating_stuck_validation_refuses_bad_config_and_accepts_valid() {
        let h = Harness::new(
            r#"{ kind: "open", protocol: "work", data: { title: "T" } }"#,
            r#"seating: { stuck: { notifyRole: "supervisor", backoffMs: [600000, 1200000, 2400000] } },"#,
        );
        h.telar().arg("check").assert().code(0);
        h.write_config(
            r#"{ kind: "open", protocol: "work", data: { title: "T" } }"#,
            r#"seating: { stuck: { notifyRole: "supervisor", backoffMs: [600000, 600000] } },"#,
        );
        h.telar().arg("check").assert().code(0);

        let bad_cases = [
            ("seating: { stuck: { bogus: 1 } },", "unknown key"),
            (
                "seating: { stuck: { backoffMs: [] } },",
                "must not be empty",
            ),
            (
                "seating: { stuck: { backoffMs: [100, 0] } },",
                "positive integer",
            ),
            (
                "seating: { stuck: { backoffMs: [600000, 1000] } },",
                "non-decreasing",
            ),
            (
                r#"seating: { stuck: { notifyRole: "ghost" } },"#,
                "unknown role",
            ),
            (
                r#"seating: { roles: { supervisor: { manual: true } }, stuck: { notifyRole: "supervisor" } },"#,
                "is manual",
            ),
            (
                r#"seating: { stuck: { notifyRole: "worker" } },"#,
                "expected by all",
            ),
            (
                r#"seating: { roles: { supervisor: { options: { bad: 1 } } }, stuck: { notifyRole: "supervisor" } },"#,
                "unknown option",
            ),
        ];
        for (seating, want) in bad_cases {
            assert_check_refused(&h, seating, "INVALID_SEATING", want);
        }
    }

    fn set_poll_state(h: &Harness, thread_ref: &str, state: &str) {
        let mut ctrl = h.read_ctrl();
        ctrl["pollState"][thread_ref] = json!(state);
        h.write_ctrl(&ctrl);
    }

    fn assert_first_supervisor_notice(h: &Harness) {
        let ctrl = h.read_ctrl();
        let wakes = ctrl["wakes"].as_array().unwrap();
        assert_eq!(wakes.len(), 3);
        let sup_wake = &wakes[2];
        assert_eq!(sup_wake["role"], "supervisor");
        assert_eq!(sup_wake["continuing"], false);
        let sup_prompt = sup_wake["prompt"].as_str().unwrap();
        assert!(sup_prompt.contains("seat s-000001 (role worker, thread thread-s-000001)"));
        assert!(sup_prompt.contains("worker owes `empty` on case c-000001"));
        assert!(sup_prompt.contains("last reply: Waiting on background build."));
        assert!(sup_prompt.contains("next re-wake: in 10m"));
        assert!(!trail_contains_text(
            &h.trail_path(),
            "Waiting on background build."
        ));
    }

    fn assert_rewake_and_clear(h: &Harness) {
        set_poll_state(h, "thread-s-000001", "idle");
        h.host_once();
        let ctrl = h.read_ctrl();
        let wakes = ctrl["wakes"].as_array().unwrap();
        assert_eq!(wakes.len(), 4);
        assert_eq!(wakes[3]["seat"], "s-000001");
        assert_eq!(wakes[3]["continuing"], true);
        assert!(
            wakes[3]["prompt"]
                .as_str()
                .unwrap()
                .contains("marked stuck")
        );
        assert_eq!(h.read_told("s-000001")["stuckRewakes"], 1);
        assert_eq!(h.read_told("s-000001")["stuckInFlight"], true);

        h.host_once();
        let after_rewake = h.read_told("s-000001");
        assert!(after_rewake.get("stuckInFlight").is_none());
        assert!(after_rewake["nextWakeAtMs"].is_number());
        assert_eq!(after_rewake["notified"], true);
        assert_eq!(h.read_ctrl()["wakes"].as_array().unwrap().len(), 4);

        h.answer_finish("s-000001", "c-000001");
        h.host_once();
        let cleared = h.read_told("s-000001");
        assert_eq!(cleared["phase"], "clear");
        assert!(cleared.get("stuckRewakes").is_none());
        assert!(cleared.get("nextWakeAtMs").is_none());
        assert!(cleared.get("notified").is_none());
    }

    #[test]
    fn stuck_seat_backoff_rewake_recovers_and_notifies_supervisor_once() {
        let h = Harness::new(
            r#"{ kind: "open", protocol: "work", data: { title: "Build" } }"#,
            "seating: { stuck: { backoffMs: [600000, 1200000, 2400000] } },",
        );
        h.write_ctrl(&json!({
            "seq": 0,
            "wakes": [],
            "pollState": {},
            "lastReply": { "s-000001": "Waiting on background build." }
        }));

        h.host_once();
        h.host_once();
        assert_eq!(h.read_ctrl()["wakes"].as_array().unwrap().len(), 2);

        h.host_once();
        let told = h.read_told("s-000001");
        assert_eq!(told["phase"], "stuck");
        assert_eq!(told["notified"], true);
        assert!(told["nextWakeAtMs"].is_number());
        assert_first_supervisor_notice(&h);

        h.host_once();
        assert_eq!(h.read_ctrl()["wakes"].as_array().unwrap().len(), 3);

        h.expire_backoff("s-000001");
        set_poll_state(&h, "thread-s-000001", "working");
        h.host_once();
        assert_eq!(h.read_ctrl()["wakes"].as_array().unwrap().len(), 3);

        assert_rewake_and_clear(&h);
    }

    #[test]
    fn supervisor_notice_defers_while_busy_skips_self_and_omits_cleared_seats() {
        let h = Harness::new(
            r#"{ kind: "open", protocol: "work", data: { title: "W" } }, { kind: "open", protocol: "supervise", data: { title: "S" } }"#,
            "seating: { stuck: { backoffMs: [600000, 1200000, 2400000] } },",
        );
        h.write_ctrl(&json!({
            "seq": 0,
            "wakes": [],
            "wakeState": { "s-000002": "working" },
            "pollState": { "thread-s-000002": "working" },
            "lastReply": { "s-000001": "Paused." }
        }));

        h.host_once();
        h.host_once();
        h.host_once();
        assert_eq!(h.read_told("s-000001")["phase"], "stuck");
        assert!(h.read_told("s-000001").get("notified").is_none());

        let mut ctrl = h.read_ctrl();
        ctrl["wakeState"]["s-000002"] = json!("idle");
        ctrl["pollState"]["thread-s-000002"] = json!("idle");
        h.write_ctrl(&ctrl);
        h.host_once();
        assert_eq!(h.read_told("s-000001")["notified"], true);
        let ctrl = h.read_ctrl();
        let notice_wakes: Vec<&Value> = ctrl["wakes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| {
                w["role"] == "supervisor"
                    && w["prompt"].as_str().unwrap().contains("stuck-seat notice")
            })
            .collect();
        assert_eq!(notice_wakes.len(), 1);
        assert_eq!(notice_wakes[0]["continuing"], true);

        h.host_once();
        h.host_once();
        assert_eq!(h.read_told("s-000002")["phase"], "stuck");
        let after = h.read_ctrl();
        assert!(
            !after["wakes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["prompt"].as_str().unwrap().contains("seat s-000002"))
        );
    }

    #[test]
    fn legacy_stuck_state_upgrades_schedules_backoff_and_notifies_supervisor() {
        let h = Harness::new(
            r#"{ kind: "open", protocol: "work", data: { title: "Legacy" } }"#,
            "seating: { stuck: { backoffMs: [600000, 1200000, 2400000] } },",
        );
        h.host_once();
        let digest = h.read_told("s-000001")["digest"]
            .as_str()
            .unwrap()
            .to_owned();
        h.write_told(
            "s-000001",
            &json!({
                "seat": "s-000001",
                "thread": "thread-s-000001",
                "digest": digest,
                "toldTurn": "w-1",
                "phase": "stuck"
            }),
        );
        fs::write(
            h.state_dir().join("seats/s-000001.json"),
            r#"{"completedTurns":2,"lastState":"idle"}"#,
        )
        .unwrap();

        h.host_once();
        let upgraded = h.read_told("s-000001");
        assert_eq!(upgraded["phase"], "stuck");
        assert!(upgraded["nextWakeAtMs"].is_number());
        assert_eq!(upgraded["notified"], true);
        let ctrl = h.read_ctrl();
        assert_eq!(
            ctrl["wakes"].as_array().unwrap().last().unwrap()["role"],
            "supervisor"
        );

        h.expire_backoff("s-000001");
        h.host_once();
        let ctrl = h.read_ctrl();
        let last = ctrl["wakes"].as_array().unwrap().last().unwrap();
        assert_eq!(last["seat"], "s-000001");
        assert!(last["prompt"].as_str().unwrap().contains("marked stuck"));
    }

    #[test]
    fn supervisor_notice_omitted_when_stuck_seat_clears_before_supervisor_is_idle() {
        let h = Harness::new(
            r#"{ kind: "open", protocol: "work", data: { title: "W" } }, { kind: "open", protocol: "supervise", data: { title: "S" } }"#,
            "seating: { stuck: { backoffMs: [600000, 1200000, 2400000] } },",
        );
        h.write_ctrl(&json!({
            "seq": 0,
            "wakes": [],
            "wakeState": { "s-000002": "working" },
            "pollState": { "thread-s-000002": "working" }
        }));

        h.host_once();
        h.host_once();
        h.host_once();
        assert_eq!(h.read_told("s-000001")["phase"], "stuck");
        assert!(h.read_told("s-000001").get("notified").is_none());

        h.answer_finish("s-000001", "c-000001");
        let mut ctrl = h.read_ctrl();
        ctrl["wakeState"]["s-000002"] = json!("idle");
        ctrl["pollState"]["thread-s-000002"] = json!("idle");
        h.write_ctrl(&ctrl);
        h.host_once();

        assert_eq!(h.read_told("s-000001")["phase"], "clear");
        let ctrl = h.read_ctrl();
        assert!(
            !ctrl["wakes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["prompt"].as_str().unwrap().contains("stuck-seat notice"))
        );
    }
}
