#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::Value;
    use std::fs;

    fn installation_ts(prove_need: &str) -> String {
        format!(
            r#"import {{ answer, childrenEnded, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema }} from "telar/spec";
const lead = role("lead", {{ view: "all" }});
const verifier = role("verifier", {{ view: "all" }});
const ops = defineClass("ops", {{ authorized: [lead, verifier] }});
const reply = contract("reply", {{ ok: t.boolean() }});
const opts: StandardSchema<{{}}> = {{ "~standard": {{ version: 1, vendor: "relay", validate: () => ({{ value: {{}} }}) }} }};
const stub = defineRunner({{
  id: "relay/runner/stub/1",
  options: opts,
  wake: ({{ seat }}) => ({{ ref: "thread-" + seat.seat, state: "working", holder: {{ runner: "stub", thread: "thread-" + seat.seat }} }}),
  poll: ({{ ref }}) => ({{ ref, state: "working" }}),
  end: () => {{}},
}});
const outcome = protocol("outcome", {{
  states: ["shaped", "proving", "done"],
  start: "shaped",
  final: ["done"],
  data: fields({{ owner: t.optional(t.string({{ nonEmpty: true }})) }}),
  steps: [
    step("go", {{ from: "shaped", to: "proving", needs: [answer(lead, reply)] }}),
    step("prove", {{ from: "proving", to: "done", needs: [{prove_need}] }}),
  ],
}});
export const relay = defineInstallation({{
  name: "relay",
  runners: [stub],
  spec: ({{ name }}) => installation({{
    name,
    roles: [lead, verifier],
    classes: [ops],
    root: outcome,
    protocols: [outcome],
    messages: [],
    roster: {{ seating: {{}}, caps: {{}}, grants: {{}} }},
  }}),
}});
export const {{ declare, call }} = relay;
"#
        )
    }

    fn setup(tag: &str, prove_need: &str) -> Home {
        let home = Home::new(tag, "relay");
        fs::write(
            home.config.join("installation.ts"),
            installation_ts(prove_need),
        )
        .unwrap();
        home.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let cfg = "import { relay as installation } from \"./installation.ts\";\nexport default installation.config({ name: \"relay\", seating: { runner: \"relay/runner/stub/1\", roles: { lead: { manual: true } } }, initialCases: [{ kind: \"open\", protocol: \"outcome\", data: {} }] } as never);\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        fs::write(home.config.join("go.json"), r#"{"ok":true}"#).unwrap();
        home.seat("s-000001")
            .args(["answer", "c-000001", "go.json"])
            .assert()
            .success();
        home
    }

    fn status_after_go(home: &Home) -> (Value, i32, String) {
        let json = home
            .telar()
            .args(["status", "--all", "--check", "--json"])
            .output()
            .unwrap();
        let text = home
            .telar()
            .args(["status", "--all", "--check"])
            .output()
            .unwrap();
        let doc = serde_json::from_slice(&json.stdout).unwrap();
        let code = json.status.code().unwrap();
        assert_eq!(text.status.code(), Some(code));
        (doc, code, String::from_utf8(text.stdout).unwrap())
    }

    fn group_of(doc: &Value, case: &str) -> Option<String> {
        ["yourTurn", "stuck", "running", "waiting"]
            .into_iter()
            .find(|g| {
                doc[*g]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["case"] == case))
            })
            .map(str::to_owned)
    }

    #[test]
    fn a_debt_the_host_will_seat_is_not_a_deadlock_before_its_pass() {
        let home = setup("unseated-seatable", "answer(verifier, reply)");
        let (doc, code, text) = status_after_go(&home);
        assert_ne!(
            group_of(&doc, "c-000001").as_deref(),
            Some("stuck"),
            "{text}"
        );
        assert!(!text.contains("deadlock"), "{text}");
        assert_eq!(code, 0, "{text}");
        home.telar().args(["host", "--once"]).assert().success();
        let (doc, code, text) = status_after_go(&home);
        assert_eq!(
            group_of(&doc, "c-000001").as_deref(),
            Some("running"),
            "{text}"
        );
        assert_eq!(code, 0, "{text}");
    }

    #[test]
    fn a_case_with_nothing_owed_and_nothing_to_seat_stays_a_deadlock() {
        let home = setup(
            "unseated-nothing-owed",
            "childrenEnded({ allowEmpty: false })",
        );
        let (doc, code, text) = status_after_go(&home);
        assert_eq!(
            group_of(&doc, "c-000001").as_deref(),
            Some("stuck"),
            "{text}"
        );
        assert!(text.contains("deadlock"), "{text}");
        assert_eq!(code, 1, "{text}");
        home.telar().args(["host", "--once"]).assert().success();
        let (_, code, text) = status_after_go(&home);
        assert_eq!(code, 1, "{text}");
    }
}
