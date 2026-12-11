#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::Value;
    use std::path::Path;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    struct Run {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    fn base(tag: &str) -> Home {
        let home = Home::fixture(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn telar(home: &Home, args: &[&str]) -> Run {
        let output = home.telar().args(args).output().unwrap();
        Run {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn doc(home: &Home, case: &str) -> Value {
        let out = telar(home, &["case", case, "--json"]);
        assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
        serde_json::from_str(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", out.stdout))
    }

    fn leaves<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => out.push(text),
            Value::Array(items) => items.iter().for_each(|item| leaves(item, out)),
            Value::Object(map) => map.values().for_each(|item| leaves(item, out)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn is_hex64(text: &str) -> bool {
        text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
    }

    #[test]
    fn case_json_is_telar_case_1_with_the_ordered_fields() {
        let home = base("case-proof-json");
        let doc = doc(&home, "c-000001");
        assert_eq!(doc["format"], "telar.case/1", "{doc}");
        assert_eq!(doc["case"], "c-000001");
        assert_eq!(doc["protocol"], "outcome");
        assert_eq!(doc["state"], "open");
        for key in [
            "stateSince",
            "openedAt",
            "title",
            "titleSource",
            "waitingOn",
            "links",
            "time",
            "repeated",
            "children",
            "spec",
            "fields",
        ] {
            assert!(doc.get(key).is_some(), "telar.case/1 lacks {key}: {doc}");
        }
        for key in ["stateSince", "openedAt"] {
            let at = doc[key]
                .as_str()
                .unwrap_or_else(|| panic!("{key} not a string: {doc}"));
            assert!(
                at.len() >= 20 && at.as_bytes()[10] == b'T' && at.ends_with('Z'),
                "{key} {at}"
            );
        }
    }

    #[test]
    fn time_per_state_has_one_current_row_and_the_spec_is_a_full_hash() {
        let home = base("case-proof-time");
        let doc = doc(&home, "c-000001");
        let time = doc["time"].as_array().unwrap();
        assert_ne!(time.len(), 0);
        assert_eq!(
            time.iter().filter(|row| row["current"] == true).count(),
            1,
            "{doc}"
        );
        assert_eq!(time.last().unwrap()["state"], "open");
        assert!(
            time.iter()
                .all(|row| row["durationMs"].is_number() && row["from"].is_string())
        );
        assert!(
            is_hex64(doc["spec"]["version"].as_str().unwrap_or("")),
            "{doc}"
        );
        assert!(
            doc["fields"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "head"),
            "{doc}"
        );
    }

    #[test]
    fn titles_are_the_fallback_and_say_so() {
        let home = base("case-proof-title");
        let root = doc(&home, "c-000001");
        assert_eq!(root["title"], "outcome");
        assert_eq!(root["titleSource"], "fallback");
        let child = doc(&home, "c-000002");
        assert_eq!(child["title"], "reading of c-000001");
        assert_eq!(child["titleSource"], "fallback");
        assert_eq!(child["parent"], "c-000001");
        assert_eq!(child["protocol"], "reading");
    }

    #[test]
    fn waiting_on_and_children_come_from_the_engine() {
        let home = base("case-proof-waiting");
        let child = doc(&home, "c-000002");
        let waiting = child["waitingOn"].as_array().unwrap();
        assert_eq!(waiting.len(), 1, "{child}");
        assert_eq!(waiting[0]["role"], "reader");
        assert_eq!(waiting[0]["seat"], "s-000002");
        assert!(waiting[0]["shape"].is_string() && waiting[0]["since"].is_string());
        let root = doc(&home, "c-000001");
        let children = root["children"].as_array().unwrap();
        let ids: Vec<_> = children.iter().map(|c| c["case"].clone()).collect();
        assert_eq!(ids, ["c-000002", "c-000003"], "{root}");
        assert!(
            children
                .iter()
                .all(|c| c["protocol"] == "reading" && c["state"].is_string())
        );
    }

    #[test]
    fn state_follows_the_trail_after_it_moves() {
        let home = base("case-proof-truth");
        assert_eq!(doc(&home, "c-000001")["state"], "open");
        home.place(Path::new(&format!("{FIXTURES}/checked.scenario.json")), &[]);
        let moved = doc(&home, "c-000001");
        assert_eq!(moved["state"], "checked", "{moved}");
        let time = moved["time"].as_array().unwrap();
        let states: Vec<_> = time.iter().map(|row| row["state"].clone()).collect();
        assert_eq!(states, ["open", "checked"], "{moved}");
        assert_eq!(moved["waitingOn"].as_array().unwrap()[0]["role"], "owner");
    }

    #[test]
    fn text_shows_what_json_holds_and_abbreviates_hashes_to_12_hex() {
        let home = base("case-proof-text");
        let text = telar(&home, &["case", "c-000001"]);
        assert_eq!(text.code, Some(0), "{}{}", text.stdout, text.stderr);
        assert_eq!(text.stderr, "");
        assert!(
            serde_json::from_str::<Value>(&text.stdout).is_err(),
            "{}",
            text.stdout
        );
        assert!(!text.stdout.contains('\u{1b}'), "escape codes on a pipe");
        let first = text.stdout.lines().next().unwrap();
        assert!(first.starts_with("c-000001"), "{first}");
        assert!(
            first.contains("outcome") && first.contains("open"),
            "{first}"
        );
        assert!(text.stdout.contains("c-000002") && text.stdout.contains("c-000003"));
        let doc = doc(&home, "c-000001");
        let mut all = Vec::new();
        leaves(&doc, &mut all);
        let hashes: Vec<_> = all.iter().filter(|s| is_hex64(s)).collect();
        assert!(!hashes.is_empty(), "no hash in the document");
        for hash in hashes {
            assert!(
                text.stdout.contains(hash.get(..12).unwrap()),
                "text lacks {}",
                hash.get(..12).unwrap()
            );
            assert!(!text.stdout.contains(*hash), "text prints the full {hash}");
        }
        for label in ["waiting on", "children", "time", "spec", "fields"] {
            assert!(
                text.stdout.lines().any(|line| line.starts_with(label)),
                "no `{label}` line in:\n{}",
                text.stdout
            );
        }
    }

    #[test]
    fn text_includes_next_steps_and_cost_and_no_later_slice_lines() {
        let home = base("case-proof-scope");
        let text = telar(&home, &["case", "c-000001"]).stdout;
        for label in ["next steps", "cost"] {
            assert!(
                text.lines().any(|line| line.starts_with(label)),
                "missing `{label}` line:\n{text}"
            );
        }
        for label in ["story", "decisions"] {
            assert!(
                !text.lines().any(|line| line.starts_with(label)),
                "`{label}` is a later slice:\n{text}"
            );
        }
        let doc = doc(&home, "c-000001");
        assert!(doc.get("nextSteps").is_some(), "{doc}");
        assert!(doc.get("cost").is_some(), "{doc}");
        assert!(doc.get("story").is_none(), "{doc}");
    }

    #[test]
    fn an_unknown_case_refuses_not_found_on_stdout_with_the_nearest_id() {
        let home = base("case-proof-notfound");
        let text = telar(&home, &["case", "c-00002"]);
        assert_eq!(text.code, Some(1), "{}", text.stdout);
        assert_eq!(text.stderr, "");
        assert!(text.stdout.starts_with("error: "), "{}", text.stdout);
        assert!(
            text.stdout.contains("NOT_FOUND") || text.stdout.contains("c-00002"),
            "{}",
            text.stdout
        );
        assert!(
            text.stdout.contains("\n  try: telar case c-000002"),
            "{}",
            text.stdout
        );
        let json = telar(&home, &["case", "c-00002", "--json"]);
        assert_eq!(json.code, Some(1));
        assert_eq!(json.stderr, "");
        let error = &serde_json::from_str::<Value>(&json.stdout).unwrap()["error"];
        assert_eq!(error["code"], "NOT_FOUND", "{}", json.stdout);
        assert!(
            error["fix"].as_str().unwrap().contains("c-000002"),
            "{}",
            json.stdout
        );
    }

    #[test]
    fn bare_telar_prints_the_status_view_and_help_stays_on_help() {
        let home = base("case-proof-home");
        let bare = telar(&home, &[]);
        assert_eq!(bare.code, Some(0), "{}{}", bare.stdout, bare.stderr);
        assert!(
            bare.stdout.starts_with("fixture · host "),
            "{}",
            bare.stdout
        );
        assert!(
            !bare.stdout.to_lowercase().contains("usage"),
            "{}",
            bare.stdout
        );
        assert!(!bare.stdout.contains('\u{1b}'));
        assert!(
            !bare
                .stdout
                .lines()
                .any(|line| line.starts_with("your turn")),
            "empty your turn should be hidden:\n{}",
            bare.stdout
        );
        for section in ["stuck", "running", "waiting"] {
            assert!(
                bare.stdout.lines().any(|line| line.starts_with(section)),
                "bare telar lacks {section}:\n{}",
                bare.stdout
            );
        }
        assert!(
            bare.stdout.contains("waiting on check ci.green"),
            "{}",
            bare.stdout
        );
        assert!(
            bare.stdout.contains("next: telar case <id>"),
            "{}",
            bare.stdout
        );
        let help = telar(&home, &["--help"]);
        assert_eq!(help.code, Some(0));
        assert!(help.stdout.to_lowercase().contains("usage"));
        assert!(!help.stdout.starts_with("fixture · host "));
    }

    #[test]
    fn title_match_fields_data_and_story_work_through_cli() {
        let home = base("case-proof-s2a");
        let unique = telar(&home, &["case", "outcome", "--json"]);
        assert_eq!(unique.code, Some(0), "{}", unique.stdout);
        let udoc: Value = serde_json::from_str(&unique.stdout).unwrap();
        assert_eq!(udoc["case"], "c-000001");

        let amb = telar(&home, &["case", "reading"]);
        assert_eq!(amb.code, Some(1), "{}", amb.stdout);
        assert!(amb.stdout.contains("AMBIGUOUS_CASE"), "{}", amb.stdout);
        assert!(
            amb.stdout.contains("c-000002") && amb.stdout.contains("c-000003"),
            "{}",
            amb.stdout
        );

        let data = telar(&home, &["case", "c-000001", "--data", "--json"]);
        assert_eq!(data.code, Some(0), "{}", data.stdout);
        let ddoc: Value = serde_json::from_str(&data.stdout).unwrap();
        assert!(ddoc["data"].is_object(), "{ddoc}");

        let fields = telar(
            &home,
            &["case", "c-000001", "--fields", "case,state", "--json"],
        );
        assert_eq!(fields.code, Some(0), "{}", fields.stdout);
        let fdoc: Value = serde_json::from_str(&fields.stdout).unwrap();
        assert_eq!(
            fdoc,
            serde_json::json!({"case": "c-000001", "state": "open"})
        );

        let bad_field = telar(&home, &["case", "c-000001", "--fields", "stat"]);
        assert_eq!(bad_field.code, Some(1), "{}", bad_field.stdout);
        assert!(
            bad_field.stdout.contains("UNKNOWN_FIELD") && bad_field.stdout.contains("state"),
            "{}",
            bad_field.stdout
        );

        let story = telar(&home, &["case", "c-000002", "--story", "--json"]);
        assert_eq!(story.code, Some(0), "{}", story.stdout);
        let sdoc: Value = serde_json::from_str(&story.stdout).unwrap();
        assert_eq!(sdoc["format"], "telar.story/1");
        assert_eq!(sdoc["all"], false);

        let both = telar(&home, &["case", "c-000002", "--story", "--data"]);
        assert_eq!(both.code, Some(2), "{}", both.stdout);
    }

    #[test]
    fn qualifier_conflict_exits_2_and_blind_seat_hides_out_of_view_cases() {
        let home = base("case-proof-seat-view");
        let conflict = telar(&home, &["case", "-i", "fixture", "other/c-000001"]);
        assert_eq!(conflict.code, Some(2), "{}", conflict.stdout);

        let run_seat = |seat: &str, args: &[&str]| {
            let out = home
                .telar()
                .env("TELAR_SEAT", seat)
                .args(args)
                .output()
                .unwrap();
            (out.status.code(), String::from_utf8(out.stdout).unwrap())
        };
        let (c3, s3) = run_seat("fixture/s-000002", &["case", "c-000003"]);
        let (c7, s7) = run_seat("fixture/s-000002", &["case", "c-000777"]);
        assert_eq!(c3, Some(1));
        assert_eq!(c7, Some(1));
        assert_eq!(
            s3.replace("c-000003", "ID"),
            s7.replace("c-000777", "ID"),
            "out-of-view case must read identically to absent case"
        );
        assert!(s3.contains("NOT_FOUND"), "{s3}");
        let (c2, s2) = run_seat("fixture/s-000002", &["case", "c-000002"]);
        assert_eq!(c2, Some(0), "{s2}");
        assert!(s2.starts_with("c-000002 reading"), "{s2}");
    }

    #[test]
    fn seat_qualified_ids_allow_own_instance_and_refuse_foreign_instances() {
        let home = base("case-proof-seat-qual");
        let run = |seat: &str, args: &[&str]| {
            let out = home
                .telar()
                .env("TELAR_SEAT", seat)
                .args(args)
                .output()
                .unwrap();
            (out.status.code(), String::from_utf8(out.stdout).unwrap())
        };
        for own in [
            &["case", "fixture/c-000002"][..],
            &["-i", "fixture", "case", "c-000002"][..],
        ] {
            let (code, stdout) = run("fixture/s-000002", own);
            assert_eq!(code, Some(0), "own instance {own:?}: {stdout}");
            assert!(stdout.starts_with("c-000002 reading"), "{stdout}");
        }
        let (hidden_code, hidden_out) = run("fixture/s-000002", &["case", "fixture/c-000003"]);
        assert_eq!(hidden_code, Some(1), "{hidden_out}");
        assert!(hidden_out.contains("NOT_FOUND"), "{hidden_out}");

        for seat in ["fixture/s-000002", "fixture/s-000001"] {
            for foreign in [
                &["case", "other/c-000001"][..],
                &["-i", "other", "case", "c-000001"][..],
            ] {
                let (code, stdout) = run(seat, foreign);
                assert_eq!(code, Some(1), "{seat} {foreign:?}: {stdout}");
                assert!(
                    stdout.contains("SEAT_VIEW_REFUSED"),
                    "{seat} {foreign:?}: {stdout}"
                );
            }
        }
    }
}
