#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use telar_scratch::scratch;

    const SPEC: &str = include_str!("../../../docs/design/examples/t9a-ack.spec.json");

    fn telar() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn base_spec() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec.as_object_mut().unwrap().remove("hooks");
        spec
    }

    fn seed(dir: &Path, spec: &Value, last: Value) -> PathBuf {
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
        let path = dir.join("seed.scenario.json");
        fs::write(&path, scenario.to_string()).unwrap();
        let trail = dir.join("trail.sqlite");
        telar()
            .args(["scenario", "run", "--trail"])
            .arg(&trail)
            .arg(&path)
            .assert()
            .success();
        trail
    }

    fn message_id(trail: &Path) -> String {
        let conn = Connection::open(trail).unwrap();
        let sql = "SELECT id FROM facts WHERE kind = 'message-recorded'";
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn draft(trail: &Path, out: &Path, extra: &[&str]) -> Output {
        telar()
            .args(["draft", "--trail"])
            .arg(trail)
            .args(["--seat", "s-000002", "--case", "c-000001"])
            .args(extra)
            .arg("--out")
            .arg(out)
            .output()
            .unwrap()
    }

    fn file_cmd(sub: &str, trail: &Path, file: &Path) -> Output {
        telar()
            .args([sub, "--trail"])
            .arg(trail)
            .arg(file)
            .output()
            .unwrap()
    }

    fn read(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn stderr(out: &Output) -> String {
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    #[test]
    fn a_seat_owing_only_an_ack_debt_drafts_checks_and_answers_it() {
        let dir = scratch("t9a-draft-ack").unwrap();
        let close = json!({ "kind": "answer", "case": "$c", "seat": "$w", "payload": {} });
        let trail = seed(&dir, &base_spec(), close);
        let message = message_id(&trail);
        let path = dir.join("ack.draft.json");

        assert!(draft(&trail, &path, &[]).status.success());
        let mut doc = read(&path);
        assert_eq!(doc["debt"]["shape"], "ack");
        assert_eq!(doc["debt"]["message"], json!(message));
        assert_eq!(doc["answer"], json!({ "_tag": null }));

        assert!(!file_cmd("check", &trail, &path).status.success());
        doc["answer"] = json!({ "_tag": "Cannot", "reason": "busy" });
        fs::write(&path, doc.to_string()).unwrap();
        assert!(file_cmd("check", &trail, &path).status.success());

        let answered = file_cmd("answer", &trail, &path);
        assert!(answered.status.success(), "{}", stderr(&answered));
        telar()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .success();
        let again = file_cmd("check", &trail, &path);
        assert!(stderr(&again).contains("DEBT_NOT_OPEN"));
    }

    #[test]
    fn a_draft_names_its_debt_by_subject_when_a_seat_owes_both() {
        let dir = scratch("t9a-draft-both").unwrap();
        let mut spec = base_spec();
        spec["protocols"]["work"]["steps"][0]["needs"][0]["roles"] = json!(["writer", "lead"]);
        let ask = json!({ "kind": "message", "case": "$c", "seat": "$w", "toRole": "lead", "messageKind": "ask", "payload": { "text": "ok?" } });
        let trail = seed(&dir, &spec, ask);
        let message = message_id(&trail);
        let path = dir.join("draft.json");

        assert!(draft(&trail, &path, &[]).status.success());
        let state = read(&path);
        assert_eq!(state["debt"]["shape"], "done-ans");
        assert!(state["debt"].get("message").is_none());

        let named = draft(&trail, &path, &["--message", &message]);
        assert!(named.status.success(), "{}", stderr(&named));
        let mut ack = read(&path);
        assert_eq!(ack["debt"]["shape"], "ack");
        ack["answer"] = json!({ "_tag": "WillDo" });
        fs::write(&path, ack.to_string()).unwrap();
        assert!(file_cmd("answer", &trail, &path).status.success());

        assert_eq!(read_draft_shape(&trail, &dir), "done-ans");
        let unknown = draft(&trail, &path, &["--message", "f-999999"]);
        assert!(stderr(&unknown).contains("DEBT_NOT_OPEN"));
        let malformed = draft(&trail, &path, &["--message", " "]);
        assert!(stderr(&malformed).contains("INVALID_MESSAGE"));
    }

    fn read_draft_shape(trail: &Path, dir: &Path) -> String {
        let path = dir.join("after.draft.json");
        assert!(draft(trail, &path, &[]).status.success());
        read(&path)["debt"]["shape"].as_str().unwrap().to_owned()
    }
}
