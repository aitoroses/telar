#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use std::fs;
    use telar_scratch::{Scratch, scratch};

    fn installation(action_id: &str, checks: &str) -> String {
        format!(
            r#"import {{ defineInstallation }} from "telar/spec";

const spec = {{
  format: "telar.spec/1",
  name: "acme",
  governedBy: "ops",
  schemas: {{
    open: {{ kind: "struct", fields: {{ title: {{ schema: {{ kind: "string", nonEmpty: true }} }} }} }},
    run: {{ kind: "struct", fields: {{ executable: {{ schema: {{ kind: "string", nonEmpty: true }} }} }} }},
    ran: {{ kind: "struct", fields: {{}} }},
  }},
  classes: {{ ops: {{ authorizedRoles: ["worker"], requires: [], admitsImpossible: false }} }},
  roles: {{ worker: {{ view: "all" }} }},
  checks: {{ {checks} }},
  actions: {{ "{action_id}": {{ input: "run", output: "ran" }} }},
  messages: {{}},
  root: "work",
  protocols: {{
    work: {{
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        {{ name: "run", from: "open", to: "done", needs: [], then: [
          {{ kind: "call-action", action: "{action_id}", args: {{ executable: {{ $literal: "true" }} }} }},
        ] }},
      ],
    }},
  }},
  roster: {{ seating: {{}}, caps: {{}}, grants: {{}} }},
}};

export const acme = defineInstallation({{ name: "acme", spec: () => spec }});
export const declare = acme.declare;
export const call = acme.call;
"#
        )
    }

    struct Team {
        root: Scratch,
    }

    impl Team {
        fn new(action_id: &str) -> Self {
            Self::with(action_id, "")
        }

        fn with(action_id: &str, checks: &str) -> Self {
            let team = Self {
                root: scratch("telar-seam-ids").unwrap(),
            };
            fs::create_dir_all(team.root.join("team")).unwrap();
            fs::write(
                team.root.join("team/installation.js"),
                installation(action_id, checks),
            )
            .unwrap();
            team.telar()
                .args(["init", "./installation.js"])
                .assert()
                .code(0);
            team
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(self.root.join("team"))
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.root.join("home"))
                .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
                .env("XDG_DATA_HOME", self.root.join("xdg-data"));
            cmd
        }

        fn check_refusal(&self) -> serde_json::Value {
            let out = self.telar().arg("check").assert().code(1);
            serde_json::from_slice(&out.get_output().stderr).unwrap_or(serde_json::Value::Null)
        }
    }

    #[test]
    fn check_refuses_a_retired_std_action_id_with_its_new_name() {
        let refusal = Team::new("telar.process").check_refusal();
        assert_eq!(refusal["code"], "ACTION_ID_RENAMED", "{refusal}");
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(fix.contains("telar.std/action/process/1"), "{fix}");
    }

    #[test]
    fn check_refuses_an_action_id_outside_the_seam_shape() {
        let refusal = Team::new("deploy.run").check_refusal();
        assert_eq!(refusal["code"], "INVALID_ACTION_ID", "{refusal}");
        let message = refusal["message"].as_str().unwrap_or_default();
        assert!(message.contains("deploy.run"), "{message}");
    }

    #[test]
    fn check_admits_a_host_std_action_by_its_seam_id() {
        Team::new("telar.std/action/network/1")
            .telar()
            .arg("check")
            .assert()
            .code(0);
    }

    #[test]
    fn check_refuses_a_retired_plugin_evaluator_id_with_its_seam_id() {
        let refusal = Team::with(
            "telar.std/action/network/1",
            r#""acme.majority": { input: "run", evaluator: "acme.majority" }"#,
        )
        .check_refusal();
        assert_eq!(refusal["code"], "EVALUATOR_ID_RENAMED", "{refusal}");
        let fix = refusal["fix"].as_str().unwrap_or_default();
        assert!(fix.contains("acme/evaluator/majority/1"), "{fix}");
    }
}
