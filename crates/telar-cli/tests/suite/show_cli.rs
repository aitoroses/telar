#[cfg(test)]
mod tests {
    use crate::support::{Home, send_hook_installation};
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
    use telar_core::seat::SeatKey;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scenario::fixture::Stdio;
    use telar_store::sqlite::SqliteTrailStore;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const SCHEMA: &str = include_str!("../../../../docs/design/telar.show.v1.schema.json");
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

    fn trail(home: &Home, scenario: &str) -> PathBuf {
        home.place(
            Path::new(&format!("{FIXTURES}/{scenario}.scenario.json")),
            &[],
        )
    }

    fn show(home: &Home, seat: Option<&str>) -> Value {
        let (mut cmd, verb) = seat.map_or_else(
            || (home.telar(), &["status", "--json"][..]),
            |seat| (home.seat(seat), &["show"][..]),
        );
        let out = cmd.args(verb).assert().code(0).get_output().stdout.clone();
        let text = String::from_utf8(out).unwrap();
        let schema = parse_exact_json(SCHEMA).unwrap();
        let errors = validate_json_schema(&schema, &[], &parse_exact_json(&text).unwrap());
        assert!(errors.is_empty(), "{text} breaks telar.show/1: {errors:?}");
        serde_json::from_str(&text).unwrap()
    }

    fn read(home: &Home, seat: &str, message: &str) -> Assert {
        home.seat(seat).args(["read", message]).assert()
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
        let home = Home::fixture("show-blind");
        trail(&home, "base");
        let view = show(&home, Some(READER_1));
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
        let home = Home::fixture("show-check");
        trail(&home, "base");
        let base = show(&home, None);
        assert_eq!(
            base["awaitedChecks"],
            json!([{"check": "ci.green", "args": {"head": "abc123"}}])
        );
        assert_eq!(base["unseatedDebts"], json!([]));
        trail(&home, "checked");
        let checked = show(&home, None);
        assert_eq!(checked["awaitedChecks"], json!([]));
        assert_eq!(
            checked["unseatedDebts"],
            json!([{"case": OUTCOME, "role": "owner", "shape": "verdict", "variants": null, "waiting": true}])
        );
        trail(&home, "seated");
        assert_eq!(show(&home, None)["unseatedDebts"], json!([]));
        assert_eq!(
            ids(&show(&home, Some("s-000004"))["debts"], "case"),
            [json!(OUTCOME)]
        );
    }

    #[test]
    fn a_read_by_its_seat_clears_the_unread_delivery_and_meets_the_ack() {
        let home = Home::fixture("show-read");
        trail(&home, "base");
        let unread = |seat, case, message| json!({"seat": seat, "messages": [{"case": case, "message": message}]});
        let before = show(&home, None);
        assert_eq!(
            before["unreadSeats"],
            json!([
                unread(READER_1, READING_1, BRIEF_1),
                unread(READER_2, READING_2, BRIEF_2)
            ])
        );
        assert_eq!(before["openReceipts"].as_array().unwrap().len(), 2);
        read(&home, READER_1, BRIEF_2)
            .code(1)
            .stderr(contains("UNKNOWN_MESSAGE"));
        assert_eq!(show(&home, None)["unreadSeats"], before["unreadSeats"]);
        read(&home, READER_1, BRIEF_1)
            .code(0)
            .stdout(contains(format!(
                "READ_RECORDED {READING_1} {READER_1} {BRIEF_1}"
            )));
        let after = show(&home, None);
        assert_eq!(
            after["unreadSeats"],
            json!([unread(READER_2, READING_2, BRIEF_2)])
        );
        assert_eq!(ids(&after["openReceipts"], "message"), [json!(BRIEF_2)]);
        let message = &show(&home, Some(READER_1))["messages"][0];
        assert_eq!(
            (&message["read"], &message["ack"]),
            (&json!(true), &json!("met"))
        );
        home.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn show_and_read_take_no_context_flags() {
        let home = Home::fixture("show-usage");
        let show = ["show", "--trail", "t.sqlite"];
        let read = ["read", "--trail", "t.sqlite", "--seat", READER_1];
        for (args, usage) in [
            (&show[..], "usage: telar show"),
            (&["show", "--json"][..], "usage: telar show"),
            (&read[..], "usage: telar read"),
            (&["read"][..], "usage: telar read"),
        ] {
            home.telar()
                .args(args)
                .assert()
                .code(1)
                .stderr(contains(usage));
        }
    }

    #[test]
    fn a_seat_whose_cases_have_all_ended_is_listed() {
        let home = Home::fixture("show-ended");
        trail(&home, "base");
        assert_eq!(show(&home, None)["endedSeats"], json!([]));
        let draft = home.root.join("draft.json");
        let printed = home
            .seat(READER_1)
            .args(["answer", READING_1])
            .assert()
            .code(0);
        fs::write(&draft, &printed.get_output().stdout).unwrap();
        home.seat(READER_1)
            .args(["answer", READING_1])
            .arg(&draft)
            .assert()
            .code(0);
        assert_eq!(show(&home, None)["endedSeats"], json!([READER_1]));
    }

    #[test]
    fn host_counts_a_variant_as_seated_when_any_seat_can_pay_it() {
        let home = Home::fixture("show-rungs");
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
        trail(&home, "rung-none");
        assert_eq!(show(&home, None)["unseatedDebts"], json!([cheap, strong]));
        trail(&home, "rung-one");
        assert_eq!(show(&home, None)["unseatedDebts"], json!([strong]));
        trail(&home, "rung-both");
        assert_eq!(show(&home, None)["unseatedDebts"], json!([]));
    }

    fn spec_file(path: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn inputs(body: &str) -> Vec<Value> {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn host_lists_seat_label_on_unseated_debt_until_a_matching_seat_is_bound() {
        let home = Home::fixture("show-label");
        let spec = spec_file(&format!("{FIXTURES}/label.spec.json"));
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
        home.apply(Some(&spec), &inputs(open));
        assert_eq!(show(&home, None)["unseatedDebts"], expected);
        home.apply(None, &inputs(plain));
        assert_eq!(show(&home, None)["unseatedDebts"], expected);
        home.apply(None, &inputs(wrong));
        assert_eq!(show(&home, None)["unseatedDebts"], expected);
        home.apply(None, &inputs(cheap));
        assert_eq!(show(&home, None)["unseatedDebts"], json!([]));
        assert_eq!(show(&home, Some("s-000003"))["debts"], expected);
    }

    #[test]
    fn a_closed_seat_keeps_its_withheld_message_after_the_redelivery() {
        let home = Home::installed(
            "show-withheld",
            "guild",
            &send_hook_installation(
                r#"frame => JSON.stringify(frame).includes("m-1") ? { allow: false, reason: "held" } : { allow: true }"#,
            ),
        );
        let hold = Stdio {
            namespace: "guild",
            exec: "/bin/sh",
            args: &["-c", HOLD_M1],
        };
        let scenario = PathBuf::from(format!("{FIXTURES}/withheld.scenario.json"));
        home.place(&scenario, &[hold]);
        let view = show(&home, Some(READER_1));
        assert_eq!(view["seat"]["phase"], json!("closed"));
        assert_eq!(
            view["messages"],
            json!([{"case": OUTCOME, "message": "f-000005", "kind": "brief", "ack": "open",
                    "delivery": "withheld", "text": null, "read": false}])
        );
        read(&home, READER_1, "f-000005")
            .code(1)
            .stderr(contains("SEAT_CLOSED"));
    }

    fn waiting_spec_json() -> Value {
        let empty = json!({"kind": "struct", "fields": {}});
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        json!({
            "format": "telar.spec/1", "name": "show-waiting",            "schemas": {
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
            "roster": {"seating": {}, "bindings": {"cos": {"by": "all"}, "lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn show_marks_waiting_for_shaped_go_and_false_for_closing_reopen_or_pending_check() {
        let home = Home::fixture("show-waiting");
        let spec = waiting_spec_json();
        let init = r#"[
            {"kind":"open","protocol":"conv","data":{}},
            {"kind":"bind-seat","role":"cos","binding":"all"},
            {"kind":"bind-seat","role":"lead","binding":"all"},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Order"}},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"CloseRequest"}}
        ]"#;
        home.apply(Some(&spec), &inputs(init));
        let cos_view = show(&home, Some("s-000001"));
        assert_eq!(cos_view["debts"][0]["case"], json!("c-000001"));
        assert_eq!(cos_view["debts"][0]["waiting"], json!(false));
        let lead_shaped = show(&home, Some("s-000002"));
        assert_eq!(lead_shaped["debts"][0]["case"], json!("c-000002"));
        assert_eq!(lead_shaped["debts"][0]["waiting"], json!(true));
        let go =
            r#"[{"kind":"answer","case":"c-000002","seat":"s-000002","payload":{"_tag":"Go"}}]"#;
        home.apply(None, &inputs(go));
        let lead_merging = show(&home, Some("s-000002"));
        assert_eq!(lead_merging["debts"][0]["waiting"], json!(false));
        let check = r#"[{"kind":"world-event","event":{"kind":"check","check":"ci.green","args":{"head":"h1"},"ok":true}}]"#;
        home.apply(None, &inputs(check));
        let lead_green = show(&home, Some("s-000002"));
        assert_eq!(lead_green["debts"][0]["waiting"], json!(true));
    }

    fn guided_spec_json(v: &str) -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let file = json!({"schema": {"kind": "string", "brand": "File", "nonEmpty": true}});
        let empty = json!({"kind": "struct", "fields": {}});
        json!({
            "format": "telar.spec/1", "name": "guided", "root": "work",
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

    fn check_draft_with(home: &Home, draft: &Path, answer: Value) -> Output {
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(draft).unwrap()).unwrap();
        doc["answer"] = answer;
        fs::write(draft, doc.to_string()).unwrap();
        home.seat("s-000001")
            .args(["answer", "c-000001"])
            .arg(draft)
            .arg("--dry-run")
            .assert()
            .code(1)
            .get_output()
            .clone()
    }

    #[test]
    fn show_composes_brief_and_check_refusal_carries_condition_guide() {
        let home = Home::fixture("show-brief");
        let init = r#"[
            {"kind":"open","protocol":"work","data":{"item":"alpha","branch":"main","file":"src/a.rs"}},
            {"kind":"bind-seat","role":"worker","binding":"all"}
        ]"#;
        let mut spec = guided_spec_json("v1");
        spec["roster"]["bindings"] = json!({"worker": {"by": "all"}});
        home.apply(Some(&spec), &inputs(init));
        let view = show(&home, Some("s-000001"));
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
        let draft = home.root.join("bad.draft.json");
        let printed = home
            .seat("s-000001")
            .args(["answer", "c-000001"])
            .assert()
            .code(0);
        fs::write(&draft, &printed.get_output().stdout).unwrap();
        let bad_out = check_draft_with(&home, &draft, json!({"_tag": "Finish", "note": ""}));
        let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
        assert_eq!(bad_json["code"], json!("INVALID_ANSWER_SHAPE"));
        assert_eq!(bad_json["guide"], json!("v1-finish-contract"));

        let err_out = check_draft_with(&home, &draft, json!({"_tag": "Finish", "note": "ready"}));
        let err_text = String::from_utf8(err_out.stderr).unwrap();
        let mut lines = err_text.lines();
        assert!(lines.next().unwrap().starts_with("UNSATISFIED_NEED"));
        let refusal: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(refusal["code"], json!("UNSATISFIED_NEED"));
        assert_eq!(refusal["guide"], json!("v1-check on main"));
    }

    fn governed_spec(v: &str) -> InstallationSpec {
        let mut spec = guided_spec_json(v);
        spec["roles"]["lead"] = json!({"view": "all"});
        spec["classes"]["go"]["authorizedRoles"] = json!(["worker", "lead"]);
        spec["roster"]["bindings"] = json!({"lead": {"by": "all"}});
        InstallationSpec::from_json(&spec.to_string()).unwrap()
    }

    fn seed_p3_trail(home: &Home) -> (String, String) {
        let root = home.share_dir().to_str().unwrap().to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        let (v1, v2) = (governed_spec("v1"), governed_spec("v2"));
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
            .bind_seat(worker.clone(), SeatKey::Case { case_id: c1 })
            .unwrap()
            .seat_id;
        eng.adopt_spec(v2, None).unwrap();
        let c2 = eng
            .open_case(
                &work,
                json_obj(&json!({"item": "beta", "branch": "dev", "file": "v2.rs"})),
            )
            .unwrap()
            .case_id;
        let s2 = eng
            .bind_seat(worker, SeatKey::Case { case_id: c2 })
            .unwrap()
            .seat_id;
        (s1.as_str().to_owned(), s2.as_str().to_owned())
    }

    #[test]
    fn show_p3_renders_v1_guides_for_v1_case_after_v2_adoption() {
        let home = Home::fixture("show-p3");
        let (s1, s2) = seed_p3_trail(&home);
        let v1_view = show(&home, Some(&s1));
        let v2_view = show(&home, Some(&s2));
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

    fn after_spec_json() -> Value {
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "work-ans", "variants": [tag]});
        let refs = json!({"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}});
        json!({
            "format": "telar.spec/1", "name": "show-after",            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "case-ref": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"},
                "work-data": {"kind": "struct", "fields": {
                    "title": {"schema": {"kind": "ref", "schema": "str"}},
                    "after": {"schema": refs, "optional": true}}},
                "work-open": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "work-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Plan": {"kind": "struct", "fields": {"after": {"schema": refs}}},
                    "Done": {"kind": "struct", "fields": {}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "watch": {"view": "lineage"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {"work": {
                "states": ["queued", "ready", "done"], "start": "queued", "final": ["done"],
                "data": "work-data", "openData": "work-open", "children": [],
                "engineManagedFields": {"after": {"allowFromParentEffect": false}},
                "steps": [
                    {"name": "plan", "from": "queued", "to": "queued", "needs": [lead("Plan")],
                     "bound": {"max": 3, "onLimit": "lead"},
                     "then": [{"kind": "record-data", "mode": "set", "targetField": "after", "fromAnswerField": "after"}]},
                    {"name": "release", "from": "queued", "to": "ready", "then": [],
                     "needs": [{"kind": "cases-ended", "field": "after"}]},
                    {"name": "finish", "from": "ready", "to": "done", "then": [], "needs": [lead("Done")]}
                ]}},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn case_entry(view: &Value, id: &str) -> Value {
        let cases = view["cases"].as_array().unwrap();
        cases.iter().find(|c| c["id"] == json!(id)).unwrap().clone()
    }

    #[test]
    fn a_waiting_case_names_the_cases_it_waits_on_and_marks_the_ones_its_reader_cannot_see() {
        let home = Home::fixture("show-after");
        let init = r#"[
            {"kind":"open","protocol":"work","data":{"title":"a"}},
            {"kind":"open","protocol":"work","data":{"title":"b"}},
            {"kind":"bind-seat","role":"lead","binding":"all"},
            {"kind":"bind-seat","role":"watch","binding":"case","case":"c-000002"},
            {"kind":"answer","case":"c-000002","seat":"s-000001","payload":{"_tag":"Plan","after":["c-000001","c-000099"]}}
        ]"#;
        home.apply(Some(&after_spec_json()), &inputs(init));
        let lead = show(&home, Some("s-000001"));
        let open_a = json!({"case": "c-000001", "phase": "open"});
        let unknown = json!({"case": "c-000099", "phase": null});
        assert_eq!(
            case_entry(&lead, "c-000002")["awaits"],
            json!([open_a, unknown])
        );
        assert_eq!(case_entry(&lead, "c-000001").get("awaits"), None);
        let hidden_a = json!({"case": "c-000001", "phase": null});
        let watch = show(&home, Some("s-000002"));
        assert_eq!(
            case_entry(&watch, "c-000002")["awaits"],
            json!([hidden_a, unknown])
        );
        let end_a = r#"[
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Plan","after":[]}},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Done"}}
        ]"#;
        home.apply(None, &inputs(end_a));
        let stalled = case_entry(&show(&home, Some("s-000001")), "c-000002");
        assert_eq!(stalled["state"], json!("queued"));
        assert_eq!(stalled["awaits"], json!([unknown]));
        let blind = case_entry(&show(&home, Some("s-000002")), "c-000002");
        assert_eq!(blind["awaits"], json!([hidden_a, unknown]));
    }

    #[test]
    fn default_brief_omits_duplicate_pieces_while_cases_and_messages_stay_intact() {
        let home = Home::fixture("show-default-brief");
        trail(&home, "base");
        let view = show(&home, Some(READER_1));
        assert_eq!(
            view["brief"]["pieces"],
            json!(["you", "owes", "guide", "file"])
        );
        assert!(view["brief"].get("you").is_some());
        assert!(view["brief"].get("owes").is_some());
        assert!(view["brief"].get("guide").is_some());
        assert!(view["brief"].get("file").is_some());
        assert!(view["brief"].get("parentOrder").is_none());
        assert!(view["brief"].get("summary").is_none());
        assert!(view["brief"].get("asked").is_none());
        assert_eq!(
            case_entry(&view, OUTCOME)["data"],
            json!({"head": "abc123"})
        );
        assert_eq!(case_entry(&view, READING_1)["parent"], json!(OUTCOME));
        assert_eq!(view["messages"][0]["message"], json!(BRIEF_1));
    }

    fn binding_kinds_spec_json() -> Value {
        let empty = json!({"kind": "struct", "fields": {}});
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        json!({
            "format": "telar.spec/1", "name": "show-ended-bindings",
            "schemas": {"empty": empty, "work-data": {"kind": "struct", "fields": {"project": text}}},
            "classes": {"ops": {"authorizedRoles": ["by-case"], "requires": [], "admitsImpossible": false}},
            "roles": {
                "by-case": {"view": "all"}, "by-ancestor": {"view": "all"},
                "by-field": {"view": "all"}, "by-all": {"view": "all"}
            },
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {"work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "work-data", "children": [],
                "steps": [{"name": "finish", "from": "open", "to": "done",
                    "needs": [{"kind": "answer", "roles": ["by-case"], "shape": "empty"}], "then": []}]
            }},
            "roster": {
                "seating": {}, "caps": {}, "grants": {},
                "bindings": {
                    "by-case": {"by": "case"},
                    "by-ancestor": {"by": "ancestor", "protocol": "work"},
                    "by-field": {"by": "field", "field": "project"},
                    "by-all": {"by": "all"}
                }
            }
        })
    }

    #[test]
    fn ended_seats_lists_only_case_and_ancestor_bindings() {
        let home = Home::fixture("show-ended-bindings");
        let setup = r#"[
            {"kind":"open","protocol":"work","data":{"project":"alpha"}},
            {"kind":"bind-seat","role":"by-case","binding":"case","case":"c-000001"},
            {"kind":"bind-seat","role":"by-ancestor","binding":"ancestor","protocol":"work","case":"c-000001"},
            {"kind":"bind-seat","role":"by-field","binding":"field","field":"project","value":"alpha"},
            {"kind":"bind-seat","role":"by-all","binding":"all"}
        ]"#;
        home.apply(Some(&binding_kinds_spec_json()), &inputs(setup));
        assert_eq!(show(&home, None)["endedSeats"], json!([]));
        let close = r#"[{"kind":"answer","case":"c-000001","seat":"s-000001","payload":{}}]"#;
        home.apply(None, &inputs(close));
        assert_eq!(
            show(&home, None)["endedSeats"],
            json!(["s-000001", "s-000002"])
        );
    }
}
