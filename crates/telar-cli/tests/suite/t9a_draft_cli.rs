#[cfg(test)]
mod tests {
    use crate::support::Home;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;

    const SPEC: &str = include_str!("../../../../docs/design/examples/t9a-ack.spec.json");
    const LEAD: &str = "s-000002";
    const CASE: &str = "c-000001";

    fn base_spec() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec.as_object_mut().unwrap().remove("hooks");
        spec
    }

    fn seed(tag: &str, spec: &Value, last: Value) -> Home {
        let home = Home::new(tag, "t9a");
        let bind = |role, alias| json!({ "kind": "bind-seat", "binding": "all", "role": role, "as": alias });
        let open = json!({ "kind": "open", "protocol": "work", "data": {}, "as": "c" });
        let inputs = [open, bind("writer", "w"), bind("lead", "l"), last];
        let steps: Vec<Value> = inputs
            .into_iter()
            .map(|input| json!({ "input": input }))
            .collect();
        let scenario = json!({
            "format": "telar.scenario/1", "id": "t9a/draft", "title": "draft an ack",
            "spec": spec, "steps": steps
        });
        home.place_value(&scenario, &[]);
        home
    }

    fn message_id(trail: &Path) -> String {
        let conn = Connection::open(trail).unwrap();
        let sql = "SELECT id FROM facts WHERE kind = 'message-recorded'";
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn draft(home: &Home, target: &str, out: &Path) -> Output {
        let printed = home.seat(LEAD).args(["answer", target]).output().unwrap();
        if printed.status.success() {
            fs::write(out, &printed.stdout).unwrap();
        }
        printed
    }

    fn answer(home: &Home, target: &str, file: &Path, extra: &[&str]) -> Output {
        home.seat(LEAD)
            .args(["answer", target])
            .arg(file)
            .args(extra)
            .output()
            .unwrap()
    }

    fn read(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn stderr(out: &Output) -> String {
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn stdout(out: &Output) -> String {
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn a_seat_owing_only_an_ack_debt_drafts_checks_and_answers_it() {
        let close = json!({ "kind": "answer", "case": "$c", "seat": "$w", "payload": {} });
        let home = seed("t9a-draft-ack", &base_spec(), close);
        let message = message_id(&home.trail());
        let path = home.root.join("ack.draft.json");

        let drafted = draft(&home, &message, &path);
        assert!(drafted.status.success(), "{}", stderr(&drafted));
        let mut doc = read(&path);
        assert_eq!(doc["debt"]["shape"], "ack");
        assert_eq!(doc["debt"]["message"], json!(message));
        assert_eq!(doc["answer"], json!({ "_tag": null }));

        assert!(
            !answer(&home, &message, &path, &["--dry-run"])
                .status
                .success()
        );
        doc["answer"] = json!({ "_tag": "Cannot", "reason": "busy" });
        fs::write(&path, doc.to_string()).unwrap();
        assert!(
            answer(&home, &message, &path, &["--dry-run"])
                .status
                .success()
        );

        let answered = answer(&home, &message, &path, &[]);
        assert!(answered.status.success(), "{}", stderr(&answered));
        let replayed = home.seat(LEAD).arg("replay").output().unwrap();
        assert!(replayed.status.success(), "{}", stderr(&replayed));
        let again = answer(&home, &message, &path, &["--dry-run"]);
        assert!(stdout(&again).contains("DEBT_NOT_OPEN"));
    }

    #[test]
    fn a_draft_names_its_debt_by_subject_when_a_seat_owes_both() {
        let mut spec = base_spec();
        spec["protocols"]["work"]["steps"][0]["needs"][0]["roles"] = json!(["writer", "lead"]);
        let ask = json!({ "kind": "message", "case": "$c", "seat": "$w", "toRole": "lead", "messageKind": "ask", "payload": { "text": "ok?" } });
        let home = seed("t9a-draft-both", &spec, ask);
        let message = message_id(&home.trail());
        let path = home.root.join("draft.json");

        assert!(draft(&home, CASE, &path).status.success());
        let state = read(&path);
        assert_eq!(state["debt"]["shape"], "done-ans");
        assert!(state["debt"].get("message").is_none());

        let named = draft(&home, &message, &path);
        assert!(named.status.success(), "{}", stderr(&named));
        let mut ack = read(&path);
        assert_eq!(ack["debt"]["shape"], "ack");
        ack["answer"] = json!({ "_tag": "WillDo" });
        fs::write(&path, ack.to_string()).unwrap();
        assert!(answer(&home, &message, &path, &[]).status.success());

        assert_eq!(read_draft_shape(&home), "done-ans");
        let unknown = draft(&home, "f-999999", &path);
        assert!(stdout(&unknown).contains("DEBT_NOT_OPEN"));
        let malformed = draft(&home, "f- ", &path);
        assert!(stdout(&malformed).contains("INVALID_MESSAGE"));
    }

    fn read_draft_shape(home: &Home) -> String {
        let path: PathBuf = home.root.join("after.draft.json");
        assert!(draft(home, CASE, &path).status.success());
        read(&path)["debt"]["shape"].as_str().unwrap().to_owned()
    }
}
