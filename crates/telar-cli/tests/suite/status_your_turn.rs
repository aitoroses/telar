#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::Value;
    use std::fs;

    const INSTALLATION_TS: &str = r#"import { ack, answer, contract, defineClass, defineInstallation, defineRunner, guide, installation, message, protocol, redeliver, role, step, t, type StandardSchema } from "telar/spec";
const owner = role("owner", { view: "all" });
const gardener = role("gardener", { view: "all" });
const bot = role("bot", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, gardener, bot] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const text = contract("text-p", { text: t.string({ nonEmpty: true }) });
const notice = message("stuck-notice", { payload: text, template: (p) => guide`${p.text}`, ack: ack.answer({ shape: "ack", within: 3600000, onMiss: [redeliver()] }) });
const question = message("question", { payload: text, template: (p) => guide`${p.text}`, ack: ack.answer({ shape: note, within: 3600000, onMiss: [redeliver()] }) });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "grove", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "grove/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {} });
const talk = protocol("talk", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(owner, note)] })] });
const chat = protocol("chat", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("end", { from: "open", to: "done", optional: true, needs: [answer(owner, note)] })] });
export const grove = defineInstallation({ name: "grove", runners: [stub],
  spec: ({ name }) => installation({ name, roles: [owner, gardener, bot], classes: [ops], root: talk, protocols: [talk, chat], messages: [notice, question], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = grove;
"#;

    const CASES: &str = r#"{ kind: "open", protocol: "talk", data: {} }, { kind: "open", protocol: "chat", data: {} }, { kind: "open", protocol: "chat", data: {} }"#;

    fn setup(tag: &str) -> Home {
        let home = Home::new(tag, "grove");
        fs::write(home.config.join("installation.ts"), INSTALLATION_TS).unwrap();
        home.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let cfg = format!(
            "import {{ grove as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"grove\", seating: {{ runner: \"grove/runner/stub/1\", roles: {{ owner: {{ manual: true }}, gardener: {{ manual: true }} }} }}, initialCases: [{CASES}] }} as never);\n"
        );
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    fn json(cmd: &mut assert_cmd::Command) -> Value {
        serde_json::from_slice(&cmd.output().unwrap().stdout).unwrap()
    }

    fn send(home: &Home, case: &str, kind: &str) {
        let body =
            format!(r#"{{"to":"gardener","kind":"{kind}","payload":{{"text":"Look at {case}"}}}}"#);
        fs::write(home.config.join("msg.json"), body).unwrap();
        home.telar()
            .args(["send", case, "msg.json", "--as", "owner"])
            .assert()
            .success();
        home.telar().args(["host", "--once"]).assert().success();
    }

    fn row<'a>(doc: &'a Value, group: &str, case: &str) -> Option<&'a Value> {
        doc[group].as_array()?.iter().find(|r| r["case"] == case)
    }

    fn missing(doc: &Value, case: &str) -> String {
        let r = row(doc, "waiting", case).unwrap_or_else(|| panic!("{case} not waiting: {doc}"));
        r["missing"].as_str().unwrap().to_owned()
    }

    #[test]
    fn your_turn_lists_only_cases_where_a_manual_role_owes_an_answer() {
        let home = setup("status-your-turn-answers");
        send(&home, "c-000002", "stuck-notice");
        send(&home, "c-000003", "question");
        for args in [
            &["status", "--json"][..],
            &["status", "--check", "--json"][..],
        ] {
            let doc = json(home.telar().args(args));
            let owner = row(&doc, "yourTurn", "c-000001").unwrap_or_else(|| panic!("{doc}"));
            assert_eq!(owner["roles"], serde_json::json!(["owner"]), "{doc}");
            let asked = row(&doc, "yourTurn", "c-000003").unwrap_or_else(|| panic!("{doc}"));
            assert_eq!(asked["roles"], serde_json::json!(["gardener"]), "{doc}");
            assert!(row(&doc, "yourTurn", "c-000002").is_none(), "{doc}");
            assert!(row(&doc, "running", "c-000002").is_none(), "{doc}");
            assert_eq!(missing(&doc, "c-000002"), "gardener to read stuck-notice");
        }
        let case = json(home.telar().args(["case", "c-000002", "--json"]));
        assert_eq!(case["status"]["kind"], "waiting", "{case}");
        assert_eq!(case["status"]["missing"], "gardener to read stuck-notice");
        let text = String::from_utf8(home.telar().arg("status").output().unwrap().stdout).unwrap();
        assert!(text.contains("gardener to read stuck-notice"), "{text}");
    }

    #[test]
    fn a_read_notice_whose_ack_is_still_owed_stays_out_of_your_turn() {
        let home = setup("status-your-turn-ack");
        send(&home, "c-000002", "stuck-notice");
        let case = json(home.telar().args(["case", "c-000002", "--json"]));
        let seat = case["waitingOn"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["role"] == "gardener")
            .and_then(|w| w["seat"].as_str())
            .unwrap_or_else(|| panic!("{case}"))
            .to_owned();
        let shown = json(home.seat(&seat).args(["show", "--json"]));
        let message = shown["unread"][0]["message"].as_str().unwrap().to_owned();
        home.seat(&seat).args(["read", &message]).assert().success();
        let doc = json(home.telar().args(["status", "--json"]));
        assert!(row(&doc, "yourTurn", "c-000002").is_none(), "{doc}");
        assert_eq!(
            missing(&doc, "c-000002"),
            format!("gardener to ack {message}")
        );
    }
}
