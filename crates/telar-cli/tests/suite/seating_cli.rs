#[cfg(test)]
mod tests {
    use crate::support::{parse_refusal, shared_cache_dir};
    use assert_cmd::Command;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    const INSTALLATION: &str = r#"import { defineInstallation } from "telar/spec";
import { claudeCodeRunner } from "telar/std";

const spec = {
  format: "telar.spec/1",
  name: "seating",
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
        { name: "finish", from: "open", to: "done", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: {
    seating: {},
    caps: {},
    grants: { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } },
  },
};

export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [claudeCodeRunner],
  spec: () => spec,
  seating: {
    runner: "telar.std/runner/claude-code/1",
    options: { effort: "low" },
    roles: { worker: { options: { model: "model-default" } } },
  },
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    const GUILD_LIKE_INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "guild",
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
        { name: "finish", from: "open", to: "done", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};

const bbRunner = defineRunner({
  id: "guild/runner/bb/1",
  options: { "~standard": { version: 1, vendor: "test", validate: (v) => ({ value: v ?? {} }) } },
  wake: () => ({ ref: "t-1", state: "working" }),
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: () => {},
});

export const guild = defineInstallation({
  name: "guild",
  runners: [bbRunner],
  spec: () => spec,
});
export const declare = guild.declare;
export const call = guild.call;
"#;

    struct Team {
        root: Scratch,
        dir: PathBuf,
        bin_dir: PathBuf,
    }

    impl Team {
        fn new_with(install_js: &str, export_name: &str, team_seating: &str) -> Self {
            let root = scratch("telar-seating").unwrap();
            let dir = root.join("team");
            let bin_dir = root.join("bin");
            fs::create_dir_all(root.join("home")).unwrap();
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin_dir).unwrap();
            fs::write(dir.join("installation.js"), install_js).unwrap();
            let team = Self { root, dir, bin_dir };
            team.write_fake_claude();
            team.telar()
                .args(["init", "./installation.js"])
                .assert()
                .code(0);
            let config = format!(
                r#"import {{ {export_name} as installation }} from "./installation.js";

export default installation.config({{
  name: "{export_name}",
  initialCases: [{{ kind: "open", protocol: "work", data: {{ title: "Seat one worker" }} }}],
  seating: {{ {team_seating} }},
}} as unknown as Parameters<typeof installation.config>[0]);
"#
            );
            fs::write(team.dir.join("telar.config.ts"), config).unwrap();
            team
        }

        fn new(team_seating: &str) -> Self {
            Self::new_with(INSTALLATION, "acme", team_seating)
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin_dir.display()))
                .env("HOME", self.root.join("home"))
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.root.join("xdg-cache")),
                )
                .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
                .env("XDG_DATA_HOME", self.root.join("xdg-data"))
                .env("XDG_STATE_HOME", self.root.join("xdg-state"));
            cmd
        }

        fn log(&self) -> PathBuf {
            self.root.join("runner.log")
        }

        fn write_fake_claude(&self) {
            let bin = self.bin_dir.join("claude");
            let script = format!(
                concat!(
                    "#!/bin/sh\n",
                    "printf 'TURN %s\\n' \"$(printf '%s' \"$*\" | tr '\\n' ' ')\" >> '{log}'\n",
                    "printf '{{\"session_id\":\"sess-1\",\"total_cost_usd\":0.01,\"duration_ms\":5}}\\n'\n",
                ),
                log = self.log().display()
            );
            fs::write(&bin, script).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_roles_model_and_effort_reach_the_runner() {
        let team = Team::new(r#"roles: { worker: { options: { model: "model-team" } } }"#);
        team.telar().args(["host", "--once"]).assert().code(0);
        let log = fs::read_to_string(team.log()).unwrap();
        let turn = log.lines().find(|l| l.starts_with("TURN")).unwrap();
        for expected in ["--model model-team", "--effort low"] {
            assert!(turn.contains(expected), "{expected} missing: {turn}");
        }
    }

    #[test]
    fn check_refuses_an_unknown_runner_before_host_runs() {
        let team = Team::new(r#"roles: { worker: { runner: "codex" } }"#);
        let out = team.telar().arg("check").assert().code(1);
        let refusal = parse_refusal(&out.get_output().stdout);
        assert_eq!(refusal["code"], "UNKNOWN_RUNNER", "{refusal}");
        let message = refusal["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("seating.roles.worker.runner"),
            "{message}"
        );
        assert!(message.contains("codex"), "{message}");
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(
            fix.contains("telar.std/runner/claude-code/1"),
            "fix should list known runner ids: {fix}"
        );
        assert!(
            !team.log().exists(),
            "host never ran, so nothing was spawned"
        );
    }

    const NO_DEFAULT_SEATING_INSTALLATION: &str = r#"import { defineInstallation } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "plain",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["reviewer"], requires: [], admitsImpossible: false } },
  roles: { observer: { view: "all" }, reviewer: { view: "all" }, worker: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "work",
  protocols: {
    work: {
      states: ["open", "review", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        { name: "submit", from: "open", to: "review", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
        { name: "approve", from: "review", to: "done", needs: [{ kind: "answer", roles: ["reviewer"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};

export const plain = defineInstallation({
  name: "plain",
  spec: () => spec,
});
export const declare = plain.declare;
export const call = plain.call;
"#;

    const GUILD_AREA_INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "guild",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["user"], requires: [], admitsImpossible: false } },
  roles: {
    user: { view: "all" },
    "chief-of-staff": { view: "all" },
    area: { view: "all" },
  },
  checks: {},
  actions: {},
  messages: {},
  root: "conversation",
  protocols: {
    conversation: {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        { name: "ask", from: "open", to: "done", needs: [{ kind: "answer", roles: ["user", "chief-of-staff"], shape: "empty" }], then: [] },
      ],
    },
    area: {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        { name: "close", from: "open", to: "done", needs: [{ kind: "answer", roles: ["area"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};

const bbRunner = defineRunner({
  id: "guild/runner/bb/1",
  options: { "~standard": { version: 1, vendor: "test", validate: (v) => ({ value: v ?? {} }) } },
  wake: () => ({ ref: "t-1", state: "working" }),
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: () => {},
});

export const guild = defineInstallation({
  name: "guild",
  runners: [bbRunner],
  spec: () => spec,
});
export const declare = guild.declare;
export const call = guild.call;
"#;

    #[test]
    fn check_refuses_legacy_bb_runner_with_fix_pointing_to_guild_runner() {
        let team = Team::new_with(GUILD_LIKE_INSTALLATION, "guild", r#"runner: "bb""#);
        let out = team.telar().arg("check").assert().code(1);
        let refusal = parse_refusal(&out.get_output().stdout);
        assert_eq!(refusal["code"], "UNKNOWN_RUNNER", "{refusal}");
        let message = refusal["message"].as_str().unwrap_or_default();
        assert!(message.starts_with("seating.runner"), "{message}");
        assert!(message.contains("bb"), "{message}");
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(
            fix.contains("guild/runner/bb/1"),
            "fix should point to guild's runner: {fix}"
        );
    }

    #[test]
    fn check_refuses_an_unseated_owing_role_with_path_code_and_fix() {
        let team = Team::new_with(NO_DEFAULT_SEATING_INSTALLATION, "plain", "");
        let out = team.telar().arg("check").assert().code(1);
        let refusal = parse_refusal(&out.get_output().stdout);
        assert_eq!(refusal["code"], "UNKNOWN_RUNNER", "{refusal}");
        assert_eq!(
            refusal["message"],
            "seating.roles.reviewer.runner, seating.roles.worker.runner: no runner configured"
        );
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(
            fix.contains("seat it with a runner, or set manual: true"),
            "{fix}"
        );
        let host = team.telar().args(["host", "--once"]).assert().code(1);
        assert_eq!(host.get_output().stderr, out.get_output().stderr);
    }

    #[test]
    fn check_passes_when_owing_roles_are_manual() {
        let team = Team::new_with(
            NO_DEFAULT_SEATING_INSTALLATION,
            "plain",
            "roles: { reviewer: { manual: true }, worker: { manual: true } }",
        );
        team.telar().arg("check").assert().code(0);
    }

    #[test]
    fn check_passes_when_owing_roles_are_seated_with_a_runner() {
        let top = Team::new_with(
            GUILD_LIKE_INSTALLATION,
            "guild",
            r#"runner: "guild/runner/bb/1""#,
        );
        top.telar().arg("check").assert().code(0);

        let per_role = Team::new_with(
            GUILD_LIKE_INSTALLATION,
            "guild",
            r#"roles: { worker: { runner: "guild/runner/bb/1" } }"#,
        );
        per_role.telar().arg("check").assert().code(0);
    }

    #[test]
    fn check_refuses_guild_style_area_role_when_unseated() {
        let team = Team::new_with(
            GUILD_AREA_INSTALLATION,
            "guild",
            r#"roles: { user: { manual: true }, "chief-of-staff": { manual: true } }"#,
        );
        let cfg = |roles: &str| {
            format!(
                concat!(
                    "import {{ guild as installation }} from \"./installation.js\";\n",
                    "export default installation.config({{\n",
                    "  name: \"guild\",\n",
                    "  initialCases: [{{ kind: \"open\", protocol: \"area\", data: {{ title: \"ops\" }} }}],\n",
                    "  seating: {{ roles: {{ {0} }} }},\n",
                    "}} as unknown as Parameters<typeof installation.config>[0]);\n",
                ),
                roles
            )
        };
        fs::write(
            team.dir.join("telar.config.ts"),
            cfg(r#"user: { manual: true }, "chief-of-staff": { manual: true }"#),
        )
        .unwrap();
        let out = team.telar().arg("check").assert().code(1);
        let refusal = parse_refusal(&out.get_output().stdout);
        assert_eq!(refusal["code"], "UNKNOWN_RUNNER", "{refusal}");
        assert_eq!(
            refusal["message"],
            "seating.roles.area.runner: no runner configured"
        );
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(
            fix.contains("seat it with a runner, or set manual: true"),
            "{fix}"
        );
        assert!(fix.contains("guild/runner/bb/1"), "{fix}");

        fs::write(
            team.dir.join("telar.config.ts"),
            cfg(r#"user: { manual: true }, "chief-of-staff": { manual: true }, area: { manual: true }"#),
        )
        .unwrap();
        team.telar().arg("check").assert().code(0);
        team.telar().args(["host", "--once"]).assert().code(0);
    }

    const MIXED_MANUAL_RUNNER_INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "acme",
  schemas: { empty: { kind: "struct", fields: {} } },
  classes: { ops: { authorizedRoles: ["user"], requires: [], admitsImpossible: false } },
  roles: { user: { view: "all" }, worker: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "work",
  protocols: {
    work: {
      states: ["open", "mid", "done"],
      start: "open",
      final: ["done"],
      data: "empty",
      children: [],
      steps: [
        { name: "start", from: "open", to: "mid", needs: [{ kind: "answer", roles: ["user"], shape: "empty" }], then: [] },
        { name: "finish", from: "mid", to: "done", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: {
    seating: {},
    caps: {},
    grants: { acme: { process: [{ executable: "rec", argsPrefix: [] }] } },
  },
};

const recRunner = defineRunner({
  id: "acme/runner/rec/1",
  options: { "~standard": { version: 1, vendor: "test", validate: (v) => ({ value: v ?? {} }) } },
  wake: ({ seat }, powers) => {
    powers.process({ executable: "rec", args: ["WAKE", seat.seat, seat.role] });
    return { ref: `ref-${seat.seat}`, state: "idle" };
  },
  poll: ({ ref }, powers) => {
    powers.process({ executable: "rec", args: ["POLL", ref] });
    return { ref, state: "idle" };
  },
  end: ({ seat, ref }, powers) => {
    powers.process({ executable: "rec", args: ["END", seat.seat, seat.role, ref] });
  },
});

export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [recRunner],
  spec: () => spec,
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    const MULTI_MANUAL_INSTALLATION: &str = r#"import { defineInstallation } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "multi",
  schemas: { empty: { kind: "struct", fields: {} } },
  classes: { ops: { authorizedRoles: ["user"], requires: [], admitsImpossible: false } },
  roles: { reviewer: { view: "all" }, user: { view: "all" } },
  checks: {},
  actions: {},
  messages: { ping: { payload: "empty", template: "hello", ack: { kind: "read", within: 1000, onMiss: [{ kind: "redeliver" }] } } },
  root: "review",
  protocols: {
    review: {
      states: ["open", "notified", "done"],
      start: "open",
      final: ["done"],
      data: "empty",
      children: [],
      steps: [
        { name: "approve", from: "open", to: "notified", needs: [{ kind: "answer", roles: ["reviewer"], shape: "empty" }], then: [{ kind: "emit-message", messageKind: "ping", toRole: "user", payloadMap: {} }] },
        { name: "cancel", from: "open", to: "done", needs: [{ kind: "answer", roles: ["user"], shape: "empty" }], then: [] },
        { name: "finish", from: "notified", to: "done", optional: true, needs: [{ kind: "answer", roles: ["user"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};

export const multi = defineInstallation({
  name: "multi",
  spec: () => spec,
});
export const declare = multi.declare;
export const call = multi.call;
"#;

    fn write_rec_script(team: &Team) {
        let bin = team.bin_dir.join("rec");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
            team.log().display()
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn mixed_config(user_seating: &str) -> String {
        format!(
            concat!(
                "import {{ acme as installation }} from \"./installation.js\";\n",
                "export default installation.config({{\n",
                "  name: \"acme\",\n",
                "  initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{}} }}],\n",
                "  seating: {{ roles: {{ user: {0}, worker: {{ runner: \"acme/runner/rec/1\" }} }} }},\n",
                "}} as unknown as Parameters<typeof installation.config>[0]);\n",
            ),
            user_seating
        )
    }

    fn json_out(team: &Team, args: &[&str]) -> serde_json::Value {
        let out = team.telar().args(args).assert().code(0);
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    fn json_err(team: &Team, args: &[&str]) -> serde_json::Value {
        let out = team.telar().args(args).assert().code(1);
        parse_refusal(&out.get_output().stdout)
    }

    #[test]
    fn manual_seat_never_gets_wake_poll_or_end_even_when_closed() {
        let team = Team::new_with(MIXED_MANUAL_RUNNER_INSTALLATION, "acme", "");
        write_rec_script(&team);
        fs::write(
            team.dir.join("telar.config.ts"),
            mixed_config("{ manual: true }"),
        )
        .unwrap();
        team.telar().args(["host", "--once"]).assert().code(0);
        team.telar().args(["host", "--once"]).assert().code(0);
        assert!(!team.log().exists());

        fs::write(team.dir.join("empty.json"), "{}").unwrap();
        team.telar()
            .args(["answer", "c-000001", "empty.json"])
            .assert()
            .code(0);
        team.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(
            fs::read_to_string(team.log()).unwrap().trim(),
            "WAKE s-000002 worker"
        );

        team.telar()
            .env("TELAR_SEAT", "acme/s-000002")
            .args(["answer", "c-000001", "empty.json"])
            .assert()
            .code(0);
        fs::write(
            team.dir.join("telar.config.ts"),
            mixed_config(r#"{ runner: "acme/runner/rec/1" }"#),
        )
        .unwrap();
        team.telar().args(["host", "--once"]).assert().code(0);

        let log = fs::read_to_string(team.log()).unwrap();
        assert!(!log.contains("s-000001"), "manual seat touched: {log}");
        assert!(log.contains("END s-000002 worker ref-s-000002"), "{log}");
        let status = json_out(&team, &["status", "--json"]);
        assert_eq!(status["running"], serde_json::json!([]));
        assert_eq!(status["yourTurn"], serde_json::json!([]));
        assert_eq!(status["waiting"], serde_json::json!([]));
        assert_eq!(status["stuck"], serde_json::json!([]));
        let c1 = json_out(&team, &["case", "c-000001", "--json"]);
        assert_eq!(c1["state"], "done");
    }

    #[test]
    fn manual_show_read_and_answer_resolve_without_telar_seat_and_accept_seat_flag() {
        let team = Team::new_with(MULTI_MANUAL_INSTALLATION, "multi", "");
        let cfg = concat!(
            "import { multi as installation } from \"./installation.js\";\n",
            "export default installation.config({\n",
            "  name: \"multi\",\n",
            "  initialCases: [{ kind: \"open\", protocol: \"review\", data: {} }],\n",
            "  seating: { roles: { reviewer: { manual: true }, user: { manual: true } } },\n",
            "} as unknown as Parameters<typeof installation.config>[0]);\n",
        );
        fs::write(team.dir.join("telar.config.ts"), cfg).unwrap();
        team.telar().args(["host", "--once"]).assert().code(0);

        let amb_show = json_err(&team, &["show"]);
        assert_eq!(amb_show["code"], "AMBIGUOUS_SEAT", "{amb_show}");
        assert!(amb_show["fix"].as_str().unwrap().contains("--seat"));
        assert_eq!(
            json_out(&team, &["show", "--json", "--seat", "s-000002"])["seat"]["id"],
            "s-000002"
        );

        let amb_ans = json_err(&team, &["answer", "c-000001"]);
        assert_eq!(amb_ans["code"], "AMBIGUOUS_SEAT", "{amb_ans}");
        fs::write(team.dir.join("empty.json"), "{}").unwrap();
        team.telar()
            .args(["answer", "c-000001", "empty.json", "--seat", "s-000001"])
            .assert()
            .code(0);

        let show = json_out(&team, &["show", "--json", "--seat", "s-000002"]);
        let msg_id = show["unread"][0]["message"].as_str().unwrap().to_owned();
        let read_out = team.telar().args(["read", &msg_id]).assert().code(0);
        assert!(
            String::from_utf8_lossy(&read_out.get_output().stdout).contains("READ_RECORDED"),
            "{:?}",
            read_out.get_output()
        );
    }
}
