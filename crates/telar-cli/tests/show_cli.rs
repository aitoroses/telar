#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use telar_core::case::Engine;
    use telar_core::protocol::{
        DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName, ValidatorRegistry,
        parse_exact_json, validate_json_schema,
    };
    use telar_core::seat::SeatBinding;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const SCHEMA: &str = include_str!("../../../docs/design/telar.show.v1.schema.json");
    const OUTCOME: &str = "c-000001";
    const READING_1: &str = "c-000002";
    const READING_2: &str = "c-000003";
    const READER_1: &str = "s-000002";
    const READER_2: &str = "s-000003";
    const BRIEF_1: &str = "f-000004";
    const BRIEF_2: &str = "f-000007";
    const HOLD_M1: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do "#,
        r#"id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"case "$line" in *m-1*) printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":"held"}}\n' "$id";;"#,
        r#"*) printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id";; esac; done"#
    );

    fn telar() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn trail(dir: &Path, scenario: &str) -> PathBuf {
        let trail = dir.join(format!("{scenario}.sqlite"));
        telar()
            .args(["scenario", "run", "--trail"])
            .arg(&trail)
            .arg(format!("{FIXTURES}/{scenario}.scenario.json"))
            .assert()
            .code(0)
            .stdout(contains("replay ok"));
        trail
    }

    fn show(trail: &Path, seat: Option<&str>) -> Value {
        let mut cmd = telar();
        cmd.args(["show", "--trail"]).arg(trail);
        if let Some(seat) = seat {
            cmd.args(["--seat", seat]);
        }
        let out = cmd
            .arg("--json")
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let text = String::from_utf8(out).unwrap();
        let schema = parse_exact_json(SCHEMA).unwrap();
        let errors = validate_json_schema(&schema, &[], &parse_exact_json(&text).unwrap());
        assert!(errors.is_empty(), "{text} breaks telar.show/1: {errors:?}");
        serde_json::from_str(&text).unwrap()
    }

    fn read(trail: &Path, seat: &str, message: &str) -> Assert {
        telar()
            .args(["read", "--trail"])
            .arg(trail)
            .args(["--seat", seat, "--message", message])
            .assert()
    }

    fn ids(items: &Value, key: &str) -> Vec<Value> {
        items
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item[key].clone())
            .collect()
    }

    #[test]
    fn a_blind_reader_sees_only_its_case_and_the_parent() {
        let dir = scratch("show-blind").unwrap();
        let view = show(&trail(&dir, "base"), Some(READER_1));
        assert_eq!(
            view["seat"]["binding"],
            json!({"kind": "case", "case": READING_1})
        );
        assert_eq!(
            ids(&view["cases"], "id"),
            [json!(OUTCOME), json!(READING_1)]
        );
        assert_eq!(ids(&view["debts"], "case"), [json!(READING_1)]);
        assert_eq!(
            view["messages"],
            json!([{"case": READING_1, "message": BRIEF_1, "kind": "brief", "ack": "open",
                    "delivery": "delivered", "text": "read the head blind", "read": false}])
        );
    }

    #[test]
    fn host_lists_the_awaited_check_and_the_unseated_debt_until_each_is_met() {
        let dir = scratch("show-check").unwrap();
        let base = show(&trail(&dir, "base"), None);
        assert_eq!(
            base["awaitedChecks"],
            json!([{"check": "ci.green", "args": {"head": "abc123"}}])
        );
        assert_eq!(base["unseatedDebts"], json!([]));
        let checked = show(&trail(&dir, "checked"), None);
        assert_eq!(checked["awaitedChecks"], json!([]));
        assert_eq!(
            checked["unseatedDebts"],
            json!([{"case": OUTCOME, "role": "owner", "shape": "verdict", "variants": null, "waiting": true}])
        );
        let seated = trail(&dir, "seated");
        assert_eq!(show(&seated, None)["unseatedDebts"], json!([]));
        assert_eq!(
            ids(&show(&seated, Some("s-000004"))["debts"], "case"),
            [json!(OUTCOME)]
        );
    }

    #[test]
    fn a_read_by_its_seat_clears_the_unread_delivery_and_meets_the_ack() {
        let dir = scratch("show-read").unwrap();
        let trail = trail(&dir, "base");
        let unread = |seat, case, message| json!({"seat": seat, "messages": [{"case": case, "message": message}]});
        let before = show(&trail, None);
        assert_eq!(
            before["unreadSeats"],
            json!([
                unread(READER_1, READING_1, BRIEF_1),
                unread(READER_2, READING_2, BRIEF_2)
            ])
        );
        assert_eq!(before["openReceipts"].as_array().unwrap().len(), 2);
        read(&trail, READER_1, BRIEF_2)
            .code(1)
            .stderr(contains("UNKNOWN_MESSAGE"));
        assert_eq!(show(&trail, None)["unreadSeats"], before["unreadSeats"]);
        read(&trail, READER_1, BRIEF_1)
            .code(0)
            .stdout(contains(format!(
                "READ_RECORDED {READING_1} {READER_1} {BRIEF_1}"
            )));
        let after = show(&trail, None);
        assert_eq!(
            after["unreadSeats"],
            json!([unread(READER_2, READING_2, BRIEF_2)])
        );
        assert_eq!(ids(&after["openReceipts"], "message"), [json!(BRIEF_2)]);
        let message = &show(&trail, Some(READER_1))["messages"][0];
        assert_eq!(
            (&message["read"], &message["ack"]),
            (&json!(true), &json!("met"))
        );
        telar()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .code(0);
    }

    #[test]
    fn show_and_read_refuse_missing_flags() {
        let show = ["show", "--trail", "t.sqlite"];
        let read = ["read", "--trail", "t.sqlite", "--seat", READER_1];
        for (args, usage) in [
            (&show[..], "usage: telar show"),
            (&read[..], "usage: telar read"),
        ] {
            telar().args(args).assert().code(1).stderr(contains(usage));
        }
    }

    #[test]
    fn a_seat_whose_cases_have_all_ended_is_listed() {
        let dir = scratch("show-ended").unwrap();
        let trail = trail(&dir, "base");
        assert_eq!(show(&trail, None)["endedSeats"], json!([]));
        let draft = dir.join("draft.json");
        let seat = ["--seat", READER_1, "--case", READING_1, "--out"];
        telar()
            .args(["draft", "--trail"])
            .arg(&trail)
            .args(seat)
            .arg(&draft)
            .assert()
            .code(0);
        telar()
            .args(["answer", "--trail"])
            .arg(&trail)
            .arg(&draft)
            .assert()
            .code(0);
        assert_eq!(show(&trail, None)["endedSeats"], json!([READER_1]));
    }

    #[test]
    fn host_counts_a_variant_as_seated_when_any_seat_can_pay_it() {
        let dir = scratch("show-rungs").unwrap();
        let cheap = json!({
            "case": OUTCOME,
            "role": "writer",
            "shape": "pick",
            "variants": ["Cheap"],
            "waiting": true,
            "seatLabel": {"key": "rung", "values": ["cheap"]}
        });
        let strong = json!({
            "case": OUTCOME,
            "role": "writer",
            "shape": "pick",
            "variants": ["Strong"],
            "waiting": true,
            "seatLabel": {"key": "rung", "values": ["strong"]}
        });
        assert_eq!(
            show(&trail(&dir, "rung-none"), None)["unseatedDebts"],
            json!([cheap, strong])
        );
        assert_eq!(
            show(&trail(&dir, "rung-one"), None)["unseatedDebts"],
            json!([strong])
        );
        assert_eq!(
            show(&trail(&dir, "rung-both"), None)["unseatedDebts"],
            json!([])
        );
    }

    fn apply_json(trail: &Path, spec: Option<&str>, dir: &Path, name: &str, body: &str) {
        let inputs = dir.join(format!("{name}.json"));
        fs::write(&inputs, body).unwrap();
        let mut cmd = telar();
        cmd.args(["apply", "--trail"]).arg(trail);
        if let Some(spec) = spec {
            cmd.args(["--spec", spec]);
        }
        cmd.arg(&inputs).assert().code(0);
    }

    #[test]
    fn host_lists_seat_label_on_unseated_debt_until_a_matching_seat_is_bound() {
        let dir = scratch("show-label").unwrap();
        let trail = dir.join("label.sqlite");
        let spec = format!("{FIXTURES}/label.spec.json");
        let open = r#"[{"kind":"open","protocol":"judge","data":{}}]"#;
        let plain =
            r#"[{"kind":"bind-seat","role":"reviewer","binding":"case","case":"c-000001"}]"#;
        let wrong = r#"[{"kind":"bind-seat","role":"reviewer","binding":"case","case":"c-000001","labels":{"rung":"strong"}}]"#;
        let cheap = r#"[{"kind":"bind-seat","role":"reviewer","binding":"case","case":"c-000001","labels":{"rung":"cheap"}}]"#;
        let expected = json!([{
            "case": OUTCOME,
            "role": "reviewer",
            "shape": "verdict",
            "variants": null,
            "waiting": true,
            "seatLabel": {"key": "rung", "values": ["cheap"]}
        }]);
        apply_json(&trail, Some(&spec), &dir, "open", open);
        assert_eq!(show(&trail, None)["unseatedDebts"], expected);
        apply_json(&trail, None, &dir, "plain", plain);
        assert_eq!(show(&trail, None)["unseatedDebts"], expected);
        apply_json(&trail, None, &dir, "wrong", wrong);
        assert_eq!(show(&trail, None)["unseatedDebts"], expected);
        apply_json(&trail, None, &dir, "cheap", cheap);
        assert_eq!(show(&trail, None)["unseatedDebts"], json!([]));
        assert_eq!(show(&trail, Some("s-000003"))["debts"], expected);
    }

    fn hooked(verb: &str, trail: &Path) -> Command {
        let mut cmd = telar();
        cmd.args([verb, "--trail"]).arg(trail);
        cmd.args([
            "--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c", "--arg", HOLD_M1,
        ]);
        cmd
    }

    #[test]
    fn a_closed_seat_keeps_its_withheld_message_after_the_redelivery() {
        let dir = scratch("show-withheld").unwrap();
        let trail = dir.join("withheld.sqlite");
        telar()
            .args(["scenario", "run", "--trail"])
            .arg(&trail)
            .args([
                "--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c", "--arg", HOLD_M1,
            ])
            .arg(format!("{FIXTURES}/withheld.scenario.json"))
            .assert()
            .code(0);
        let out = hooked("show", &trail)
            .args(["--seat", READER_1, "--json"])
            .assert()
            .code(0);
        let view: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(view["seat"]["phase"], json!("closed"));
        assert_eq!(
            view["messages"],
            json!([{"case": OUTCOME, "message": "f-000005", "kind": "brief", "ack": "open",
                    "delivery": "withheld", "text": null, "read": false}])
        );
        let read = hooked("read", &trail)
            .args(["--seat", READER_1, "--message", "f-000005"])
            .assert();
        read.code(1).stderr(contains("SEAT_CLOSED"));
    }

    fn waiting_spec_json() -> Value {
        let empty = json!({"kind": "struct", "fields": {}});
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        json!({
            "format": "telar.spec/1", "name": "show-waiting", "governedBy": "go",
            "schemas": {
                "empty": empty,
                "out-data": {"kind": "struct", "fields": {"head": text}},
                "head-args": {"kind": "struct", "fields": {"head": text}},
                "conv-ans": {"kind": "union", "tag": "_tag", "variants": {"Order": empty, "CloseRequest": empty}},
                "reopen-req": {"kind": "struct", "fields": {"reason": text}},
                "lead-ans": {"kind": "union", "tag": "_tag", "variants": {"Go": empty, "Escalate": empty, "Merge": empty}}
            },
            "classes": {"go": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"cos": {"view": "all"}, "lead": {"view": "all"}},
            "checks": {"ci.green": {"input": "head-args"}},
            "actions": {}, "messages": {}, "root": "conv",
            "protocols": {
                "conv": {
                    "states": ["talking", "closing", "closed"], "start": "talking", "final": ["closed"],
                    "data": "empty", "children": ["outcome"],
                    "steps": [
                        {"name": "order", "from": "talking", "to": "talking", "bound": {"max": 5, "onLimit": "cos"},
                         "needs": [{"kind": "answer", "roles": ["cos"], "shape": "conv-ans", "variants": ["Order"]}],
                         "then": [{"kind": "open-child", "protocol": "outcome", "forRole": "lead", "dataMap": {"head": {"$literal": "h1"}}}]},
                        {"name": "begin-close", "from": "talking", "to": "closing",
                         "needs": [{"kind": "answer", "roles": ["cos"], "shape": "conv-ans", "variants": ["CloseRequest"]}], "then": []},
                        {"name": "reopen-close", "from": "closing", "to": "talking", "bound": {"max": 5, "onLimit": "cos"},
                         "needs": [{"kind": "answer", "roles": ["cos"], "shape": "reopen-req"}], "then": []},
                        {"name": "finish", "from": "closing", "to": "closed",
                         "needs": [{"kind": "children", "condition": "ended", "allowEmpty": true}], "then": []}
                    ]
                },
                "outcome": {
                    "states": ["shaped", "merging", "closed"], "start": "shaped", "final": ["closed"],
                    "data": "out-data", "children": [],
                    "steps": [
                        {"name": "go", "from": "shaped", "to": "merging",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "lead-ans", "variants": ["Go"]}, {"kind": "authorization", "class": "go"}], "then": []},
                        {"name": "escalate-shaped", "from": "shaped", "to": "shaped", "bound": {"max": 5, "onLimit": "lead"},
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "lead-ans", "variants": ["Escalate"]}], "then": []},
                        {"name": "merge", "from": "merging", "to": "closed",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "lead-ans", "variants": ["Merge"]},
                                   {"kind": "check", "check": "ci.green", "args": {"head": {"$field": "head"}}}], "then": []},
                        {"name": "escalate-merging", "from": "merging", "to": "merging", "bound": {"max": 5, "onLimit": "lead"},
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "lead-ans", "variants": ["Escalate"]}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn show_marks_waiting_for_shaped_go_and_false_for_closing_reopen_or_pending_check() {
        let dir = scratch("show-waiting").unwrap();
        let trail = dir.join("waiting.sqlite");
        let spec_path = dir.join("waiting.spec.json");
        fs::write(&spec_path, waiting_spec_json().to_string()).unwrap();
        let init = r#"[
            {"kind":"open","protocol":"conv","data":{}},
            {"kind":"bind-seat","role":"cos","binding":"all"},
            {"kind":"bind-seat","role":"lead","binding":"all"},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Order"}},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"CloseRequest"}}
        ]"#;
        apply_json(
            &trail,
            Some(spec_path.to_str().unwrap()),
            &dir,
            "init",
            init,
        );
        let cos_view = show(&trail, Some("s-000001"));
        assert_eq!(cos_view["debts"][0]["case"], json!("c-000001"));
        assert_eq!(cos_view["debts"][0]["waiting"], json!(false));
        let lead_shaped = show(&trail, Some("s-000002"));
        assert_eq!(lead_shaped["debts"][0]["case"], json!("c-000002"));
        assert_eq!(lead_shaped["debts"][0]["waiting"], json!(true));
        let go =
            r#"[{"kind":"answer","case":"c-000002","seat":"s-000002","payload":{"_tag":"Go"}}]"#;
        apply_json(&trail, None, &dir, "go", go);
        let lead_merging = show(&trail, Some("s-000002"));
        assert_eq!(lead_merging["debts"][0]["waiting"], json!(false));
        let check = r#"[{"kind":"world-event","event":{"kind":"check","check":"ci.green","args":{"head":"h1"},"ok":true}}]"#;
        apply_json(&trail, None, &dir, "check", check);
        let lead_green = show(&trail, Some("s-000002"));
        assert_eq!(lead_green["debts"][0]["waiting"], json!(true));
    }

    fn guided_spec_json(v: &str) -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let file = json!({"schema": {"kind": "string", "brand": "File", "nonEmpty": true}});
        let empty = json!({"kind": "struct", "fields": {}});
        json!({
            "format": "telar.spec/1", "name": "guided", "governedBy": "go", "root": "work",
            "schemas": {
                "work-data": {"kind": "struct", "fields": {"item": text, "branch": text, "file": file}},
                "check-in": {"kind": "struct", "fields": {"ref": text}},
                "act": {"kind": "union", "tag": "_tag", "guide": format!("{v}-contract"), "variants": {
                    "Finish": {"kind": "struct", "guide": format!("{v}-finish-contract"), "fields": {"note": text}},
                    "Hold": empty
                }}
            },
            "classes": {"go": {"authorizedRoles": ["worker"], "requires": [], "admitsImpossible": false}},
            "roles": {"worker": {"view": "all", "guide": format!("{v}-role"), "brief": ["you", "owes", "guide", "file"]}},
            "checks": {"ci.green": {"input": "check-in"}},
            "actions": {}, "messages": {},
            "protocols": {"work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "work-data", "children": [],
                "steps": [
                    {"name": "finish", "from": "open", "to": "done", "then": [],
                     "guide": format!("{v}-step for {{{{item}}}}"),
                     "needs": [
                         {"kind": "answer", "roles": ["worker"], "shape": "act", "variants": ["Finish"]},
                         {"kind": "check", "check": "ci.green", "args": {"ref": {"$field": "branch"}},
                          "guide": format!("{v}-check on {{{{ref}}}}")}
                     ]},
                    {"name": "hold", "from": "open", "to": "open", "then": [],
                     "bound": {"max": 3, "onLimit": "worker"},
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "act", "variants": ["Hold"]}]}
                ]
            }},
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn json_obj(val: &Value) -> DataMap {
        let ExactJson::Object(map) = parse_exact_json(&val.to_string()).unwrap() else {
            panic!("expected object");
        };
        map
    }

    fn check_draft_with(trail: &Path, draft: &Path, answer: Value) -> Output {
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(draft).unwrap()).unwrap();
        doc["answer"] = answer;
        fs::write(draft, doc.to_string()).unwrap();
        telar()
            .args(["check", "--trail"])
            .arg(trail)
            .arg(draft)
            .assert()
            .code(1)
            .get_output()
            .clone()
    }

    #[test]
    fn show_composes_brief_and_check_refusal_carries_condition_guide() {
        let dir = scratch("show-brief").unwrap();
        let trail = dir.join("brief.sqlite");
        let spec_path = dir.join("brief.spec.json");
        fs::write(&spec_path, guided_spec_json("v1").to_string()).unwrap();
        let init = r#"[
            {"kind":"open","protocol":"work","data":{"item":"alpha","branch":"main","file":"src/a.rs"}},
            {"kind":"bind-seat","role":"worker","binding":"all"}
        ]"#;
        apply_json(
            &trail,
            Some(spec_path.to_str().unwrap()),
            &dir,
            "init",
            init,
        );
        let view = show(&trail, Some("s-000001"));
        assert_eq!(
            view["brief"]["pieces"],
            json!(["you", "owes", "guide", "file"])
        );
        assert!(view["brief"].get("asked").is_none());
        assert_eq!(view["brief"]["you"]["guide"], json!("v1-role"));
        assert_eq!(view["brief"]["file"][0]["path"], json!("src/a.rs"));
        assert_eq!(
            view["brief"]["guide"]["cases"][0]["steps"][0]["guide"],
            json!("v1-step for alpha")
        );
        let draft = dir.join("bad.draft.json");
        telar()
            .args(["draft", "--trail"])
            .arg(&trail)
            .args(["--seat", "s-000001", "--case", "c-000001", "--out"])
            .arg(&draft)
            .assert()
            .code(0);
        let bad_out = check_draft_with(&trail, &draft, json!({"_tag": "Finish", "note": ""}));
        let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
        assert_eq!(bad_json["code"], json!("INVALID_ANSWER_SHAPE"));
        assert_eq!(bad_json["guide"], json!("v1-finish-contract"));

        let err_out = check_draft_with(&trail, &draft, json!({"_tag": "Finish", "note": "ready"}));
        let err_text = String::from_utf8(err_out.stderr).unwrap();
        let mut lines = err_text.lines();
        assert!(lines.next().unwrap().starts_with("UNSATISFIED_NEED"));
        let refusal: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(refusal["code"], json!("UNSATISFIED_NEED"));
        assert_eq!(refusal["guide"], json!("v1-check on main"));
    }

    fn seed_p3_trail(dir: &Path) -> (PathBuf, String, String) {
        let trail = dir.join("p3.sqlite");
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("p3.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        let v1 = InstallationSpec::from_json(&guided_spec_json("v1").to_string()).unwrap();
        let v2 = InstallationSpec::from_json(&guided_spec_json("v2").to_string()).unwrap();
        let mut eng = Engine::new(
            v1,
            store,
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let work = ProtocolName::new("work").unwrap();
        let worker = RoleName::new("worker").unwrap();
        let c1 = eng
            .open_case(
                &work,
                json_obj(&json!({"item": "alpha", "branch": "main", "file": "v1.rs"})),
            )
            .unwrap()
            .case_id;
        let s1 = eng
            .bind_seat(worker.clone(), SeatBinding::Case { case_id: c1 })
            .unwrap()
            .seat_id;
        let gov = eng
            .bind_seat(worker.clone(), SeatBinding::All)
            .unwrap()
            .seat_id;
        eng.adopt_spec(v2, &gov, None).unwrap();
        let c2 = eng
            .open_case(
                &work,
                json_obj(&json!({"item": "beta", "branch": "dev", "file": "v2.rs"})),
            )
            .unwrap()
            .case_id;
        let s2 = eng
            .bind_seat(worker, SeatBinding::Case { case_id: c2 })
            .unwrap()
            .seat_id;
        (trail, s1.as_str().to_owned(), s2.as_str().to_owned())
    }

    #[test]
    fn show_p3_renders_v1_guides_for_v1_case_after_v2_adoption() {
        let dir = scratch("show-p3").unwrap();
        let (trail, s1, s2) = seed_p3_trail(&dir);
        let v1_view = show(&trail, Some(&s1));
        let v2_view = show(&trail, Some(&s2));
        assert_eq!(v1_view["brief"]["you"]["guide"], json!("v1-role"));
        assert_eq!(v2_view["brief"]["you"]["guide"], json!("v2-role"));
        let v1_case = &v1_view["brief"]["guide"]["cases"][0];
        let v2_case = &v2_view["brief"]["guide"]["cases"][1];
        assert_eq!(v1_case["case"], json!("c-000001"));
        assert_eq!(v2_case["case"], json!("c-000002"));
        assert_eq!(v1_case["steps"][0]["guide"], json!("v1-step for alpha"));
        assert_eq!(v2_case["steps"][0]["guide"], json!("v2-step for beta"));
        assert_eq!(v1_case["conditions"][0]["guide"], json!("v1-check on main"));
        assert_eq!(v2_case["conditions"][0]["guide"], json!("v2-check on dev"));
    }
}
