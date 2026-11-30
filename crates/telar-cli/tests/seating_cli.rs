#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    const INSTALLATION: &str = r#"import { defineInstallation } from "telar/spec";

const spec = {
  format: "telar.spec/1",
  name: "seating",
  governedBy: "ops",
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

export const acme = defineInstallation({
  name: "acme",
  spec: () => spec,
  seating: {
    runner: "bb",
    provider: "provider-base",
    roles: { worker: { binding: "case", provider: "provider-worker", model: "model-default", effort: "low" } },
  },
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    struct Team {
        root: Scratch,
        dir: PathBuf,
    }

    impl Team {
        fn new(team_seating: &str) -> Self {
            let root = scratch("telar-seating").unwrap();
            let dir = root.join("team");
            fs::create_dir_all(root.join("home")).unwrap();
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.js"), INSTALLATION).unwrap();
            let team = Self { root, dir };
            team.telar()
                .args(["init", "./installation.js"])
                .assert()
                .code(0);
            let bb = team.fake_bb();
            let config = format!(
                r#"import {{ acme as installation }} from "./installation.js";

export default installation.config({{
  name: "acme",
  initialCases: [{{ kind: "open", protocol: "work", data: {{ title: "Seat one worker" }} }}],
  seating: {{ bbBin: {bb:?}, {team_seating} }},
}} as unknown as Parameters<typeof installation.config>[0]);
"#
            );
            fs::write(team.dir.join("telar.config.ts"), config).unwrap();
            team
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.root.join("home"))
                .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
                .env("XDG_DATA_HOME", self.root.join("xdg-data"))
                .env("XDG_STATE_HOME", self.root.join("xdg-state"));
            cmd
        }

        fn log(&self) -> PathBuf {
            self.root.join("bb.log")
        }

        fn fake_bb(&self) -> String {
            let bin = self.root.join("fake-bb");
            let script = format!(
                concat!(
                    "#!/bin/sh\n",
                    "case \"$2\" in\n",
                    "  list) printf '[]\\n' ;;\n",
                    "  spawn) printf 'SPAWN %s\\n' \"$*\" >> '{log}'\n",
                    "    printf '{{\"id\":\"thread-1\",\"title\":\"t\",\"status\":\"idle\",\"completedTurns\":0}}\\n' ;;\n",
                    "esac\n"
                ),
                log = self.log().display()
            );
            fs::write(&bin, script).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            bin.to_str().unwrap().to_owned()
        }
    }

    #[test]
    fn a_roles_provider_and_model_reach_the_spawn() {
        let team = Team::new(r#"roles: { worker: { model: "model-team" } }"#);
        team.telar().args(["host", "--once"]).assert().code(0);
        let log = fs::read_to_string(team.log()).unwrap();
        let spawn = log.lines().find(|l| l.starts_with("SPAWN")).unwrap();
        for expected in [
            "--provider provider-worker",
            "--model model-team",
            "--reasoning-level low",
        ] {
            assert!(spawn.contains(expected), "{expected} missing: {spawn}");
        }
    }

    #[test]
    fn check_refuses_an_unknown_runner_before_host_runs() {
        let team = Team::new(r#"roles: { worker: { runner: "codex" } }"#);
        let out = team.telar().arg("check").assert().code(1);
        let refusal: serde_json::Value =
            serde_json::from_slice(&out.get_output().stderr).unwrap_or(serde_json::Value::Null);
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
}
