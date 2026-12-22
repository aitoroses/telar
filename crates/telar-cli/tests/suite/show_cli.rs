#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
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
    const STATUS_SCHEMA: &str = include_str!("../../../../docs/design/telar.status.v2.schema.json");
    const SCHEMA_V2: &str = include_str!("../../../../docs/design/telar.show.v2.schema.json");
    const OUTCOME: &str = "c-000001";
    const READING_1: &str = "c-000002";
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
        let (mut cmd, verb, raw_schema, label) = seat.map_or_else(
            || {
                (
                    home.telar(),
                    &["status", "--json"][..],
                    STATUS_SCHEMA,
                    "telar.status/2",
                )
            },
            |seat| {
                (
                    home.seat(seat),
                    &["show", "--json", "--full"][..],
                    SCHEMA_V2,
                    "telar.show/2",
                )
            },
        );
        let out = cmd.args(verb).assert().code(0).get_output().stdout.clone();
        let text = String::from_utf8(out).unwrap();
        let schema = parse_exact_json(raw_schema).unwrap();
        let errors = validate_json_schema(&schema, &[], &parse_exact_json(&text).unwrap());
        assert!(errors.is_empty(), "{text} breaks {label}: {errors:?}");
        serde_json::from_str(&text).unwrap()
    }

    fn open_engine(home: &Home) -> Engine<SqliteTrailStore, ManualClock> {
        let root = home.share_dir().to_str().unwrap().to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(0)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn case_json(home: &Home, case_id: &str) -> Value {
        let out = home
            .telar()
            .args(["case", case_id, "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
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
            ids(&view["cases"], "case"),
            [json!(OUTCOME), json!(READING_1)]
        );
        assert_eq!(ids(&view["debts"], "case"), [json!(READING_1)]);
        assert_eq!(
            view["unread"],
            json!([{"case": READING_1, "message": BRIEF_1, "kind": "brief", "ack": "open",
                    "delivery": "delivered", "text": "read the head blind", "read": false,
                    "command": format!("telar read {BRIEF_1}")}])
        );
    }

    #[test]
    fn host_lists_the_awaited_check_and_the_unseated_debt_until_each_is_met() {
        let home = Home::fixture("show-check");
        trail(&home, "base");
        let base = show(&home, None);
        assert_eq!(ids(&base["waiting"], "case"), [json!(OUTCOME)]);
        assert!(
            base["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("ci.green"),
            "{base}"
        );
        trail(&home, "checked");
        let checked = show(&home, None);
        assert_eq!(checked["waiting"], json!([]));
        let checked_waiting = case_json(&home, OUTCOME)["waitingOn"].clone();
        assert_eq!(checked_waiting[0]["role"], json!("owner"));
        assert_eq!(checked_waiting[0]["shape"], json!("verdict"));
        assert_eq!(checked_waiting[0]["seat"], json!(null));
        trail(&home, "seated");
        let seated = show(&home, None);
        assert_eq!(seated["waiting"], json!([]));
        let seated_waiting = case_json(&home, OUTCOME)["waitingOn"].clone();
        assert_eq!(seated_waiting[0]["role"], json!("owner"));
        assert_eq!(seated_waiting[0]["seat"], json!("s-000004"));
        assert_eq!(
            ids(&show(&home, Some("s-000004"))["debts"], "case"),
            [json!(OUTCOME)]
        );
    }

    #[test]
    fn a_read_by_its_seat_clears_the_unread_delivery_and_meets_the_ack() {
        let home = Home::fixture("show-read");
        trail(&home, "base");
        drop(show(&home, None));
        assert_eq!(
            ids(&show(&home, Some(READER_1))["unread"], "message"),
            [json!(BRIEF_1)]
        );
        assert_eq!(
            ids(&show(&home, Some(READER_2))["unread"], "message"),
            [json!(BRIEF_2)]
        );
        assert_eq!(open_engine(&home).open_receipts().len(), 2);
        read(&home, READER_1, BRIEF_2)
            .code(1)
            .stdout(contains("UNKNOWN_MESSAGE"));
        assert_eq!(open_engine(&home).open_receipts().len(), 2);
        for _ in 0..2 {
            read(&home, READER_1, BRIEF_1)
                .code(0)
                .stdout(contains(format!(
                    "READ_RECORDED {READING_1} {READER_1} {BRIEF_1}"
                )))
                .stdout(contains("\nread the head blind\n"));
        }
        drop(show(&home, None));
        let receipts = open_engine(&home).open_receipts();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].message().as_str(), BRIEF_2);
        assert_eq!(show(&home, Some(READER_1))["unread"], json!([]));
        assert_eq!(
            ids(&show(&home, Some(READER_2))["unread"], "message"),
            [json!(BRIEF_2)]
        );
        home.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn show_and_read_take_no_context_flags() {
        let home = Home::fixture("show-usage");
        let show = ["show", "--trail", "t.sqlite"];
        let read = ["read", "--trail", "t.sqlite", "--seat", READER_1];
        for (args, usage) in [
            (&show[..], "Usage: telar show"),
            (&read[..], "Usage: telar read"),
            (&["read"][..], "Usage: telar read"),
        ] {
            home.telar()
                .args(args)
                .assert()
                .code(2)
                .stdout(contains(usage));
        }
    }

    #[test]
    fn a_seat_whose_cases_have_all_ended_is_listed() {
        let home = Home::fixture("show-ended");
        trail(&home, "base");
        let before = show(&home, None);
        assert!(ids(&before["running"], "case").contains(&json!(READING_1)));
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
        let after = show(&home, None);
        assert!(!ids(&after["running"], "case").contains(&json!(READING_1)));
        assert_eq!(show(&home, Some(READER_1))["debts"], json!([]));
    }

    #[test]
    fn host_counts_a_variant_as_seated_when_any_seat_can_pay_it() {
        let home = Home::fixture("show-rungs");
        trail(&home, "rung-none");
        drop(show(&home, None));
        assert_eq!(
            ids(&case_json(&home, OUTCOME)["waitingOn"], "seat"),
            [json!(null), json!(null)]
        );
        trail(&home, "rung-one");
        drop(show(&home, None));
        assert_eq!(
            ids(&show(&home, Some("s-000001"))["debts"], "variants"),
            [json!(["Cheap"])]
        );
        trail(&home, "rung-both");
        drop(show(&home, None));
        assert_eq!(
            ids(&show(&home, Some("s-000001"))["debts"], "variants"),
            [json!(["Cheap"])]
        );
        assert_eq!(
            ids(&show(&home, Some("s-000002"))["debts"], "variants"),
            [json!(["Strong"])]
        );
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
        home.apply(Some(&spec), &inputs(open));
        drop(show(&home, None));
        assert_eq!(
            ids(&case_json(&home, OUTCOME)["waitingOn"], "seat"),
            [json!(null)]
        );
        home.apply(None, &inputs(plain));
        assert_eq!(show(&home, Some("s-000001"))["debts"], json!([]));
        home.apply(None, &inputs(wrong));
        assert_eq!(show(&home, Some("s-000002"))["debts"], json!([]));
        home.apply(None, &inputs(cheap));
        drop(show(&home, None));
        assert_eq!(
            ids(&case_json(&home, OUTCOME)["waitingOn"], "seat"),
            [json!("s-000003")]
        );
        let seat_debts = show(&home, Some("s-000003"))["debts"].clone();
        assert_eq!(seat_debts.as_array().unwrap().len(), 1);
        assert_eq!(seat_debts[0]["case"], json!(OUTCOME));
        assert_eq!(seat_debts[0]["role"], json!("reviewer"));
        assert_eq!(seat_debts[0]["shape"], json!("verdict"));
        assert_eq!(seat_debts[0]["waiting"], json!(true));
        assert_eq!(
            seat_debts[0]["seatLabel"],
            json!({"key": "rung", "values": ["cheap"]})
        );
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
        assert_eq!(view["unread"], json!([]));
        read(&home, READER_1, "f-000005")
            .code(1)
            .stdout(contains("SEAT_CLOSED"));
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
        assert_eq!(view["guide"], json!("v1-role"));
        let debt_guide = view["debts"][0]["guide"].as_str().unwrap();
        assert!(debt_guide.contains("v1-step for alpha"), "{debt_guide}");
        assert!(debt_guide.contains("v1-check on main"), "{debt_guide}");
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
        let refusal = parse_refusal(&err_out.stdout);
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
        assert_eq!(v1_view["guide"], json!("v1-role"));
        assert_eq!(v2_view["guide"], json!("v2-role"));
        let v1_debt = &v1_view["debts"][0];
        let v2_debt = &v2_view["debts"][0];
        assert_eq!(v1_debt["case"], json!("c-000001"));
        assert_eq!(v2_debt["case"], json!("c-000002"));
        let v1_guide = v1_debt["guide"].as_str().unwrap();
        let v2_guide = v2_debt["guide"].as_str().unwrap();
        assert!(v1_guide.contains("v1-step for alpha"), "{v1_guide}");
        assert!(v2_guide.contains("v2-step for beta"), "{v2_guide}");
        assert!(v1_guide.contains("v1-check on main"), "{v1_guide}");
        assert!(v2_guide.contains("v2-check on dev"), "{v2_guide}");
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
        cases
            .iter()
            .find(|c| c["case"] == json!(id))
            .unwrap()
            .clone()
    }

    #[test]
    fn a_waiting_case_respects_reader_visibility_and_blocks_until_after_ends() {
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
        assert_eq!(
            ids(&lead["cases"], "case"),
            [json!("c-000001"), json!("c-000002")]
        );
        let watch = show(&home, Some("s-000002"));
        assert_eq!(ids(&watch["cases"], "case"), [json!("c-000002")]);
        let end_a = r#"[
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Plan","after":[]}},
            {"kind":"answer","case":"c-000001","seat":"s-000001","payload":{"_tag":"Done"}}
        ]"#;
        home.apply(None, &inputs(end_a));
        let stalled = case_entry(&show(&home, Some("s-000001")), "c-000002");
        assert_eq!(stalled["state"], json!("queued"));
    }

    #[test]
    fn default_show_v2_omits_cases_and_guide_while_full_includes_them() {
        let home = Home::fixture("show-default-brief");
        trail(&home, "base");
        let compact_out = home
            .seat(READER_1)
            .args(["show", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let compact: Value = serde_json::from_slice(&compact_out).unwrap();
        assert_eq!(compact["format"], json!("telar.show/2"));
        assert!(compact.get("cases").is_none());
        assert!(compact.get("guide").is_none());
        assert_eq!(compact["unread"][0]["message"], json!(BRIEF_1));

        let full = show(&home, Some(READER_1));
        assert_eq!(case_entry(&full, READING_1)["parent"], json!(OUTCOME));
        assert_eq!(full["unread"][0]["message"], json!(BRIEF_1));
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
        assert_eq!(ids(&show(&home, None)["running"], "case"), [json!(OUTCOME)]);
        let close = r#"[{"kind":"answer","case":"c-000001","seat":"s-000001","payload":{}}]"#;
        home.apply(None, &inputs(close));
        assert_eq!(show(&home, None)["running"], json!([]));
    }

    #[test]
    fn blind_seat_show_and_case_do_not_leak_out_of_view_waits() {
        let home = Home::fixture("show-blind-wait-isolation");
        let init = r#"[
            {"kind":"open","protocol":"work","data":{"title":"a"}},
            {"kind":"open","protocol":"work","data":{"title":"b"}},
            {"kind":"bind-seat","role":"lead","binding":"all"},
            {"kind":"bind-seat","role":"watch","binding":"case","case":"c-000002"},
            {"kind":"answer","case":"c-000002","seat":"s-000001","payload":{"_tag":"Plan","after":["c-000001","c-000099"]}}
        ]"#;
        home.apply(Some(&after_spec_json()), &inputs(init));
        let watch_show_json = show(&home, Some("s-000002")).to_string();
        assert!(!watch_show_json.contains("c-000001"), "{watch_show_json}");
        assert!(!watch_show_json.contains("c-000099"), "{watch_show_json}");
        let watch_case_out = home
            .seat("s-000002")
            .args(["case", "c-000002", "--json"])
            .assert()
            .code(0);
        let watch_case = String::from_utf8(watch_case_out.get_output().stdout.clone()).unwrap();
        assert!(!watch_case.contains("c-000001"), "{watch_case}");
        assert!(!watch_case.contains("c-000099"), "{watch_case}");
    }

    #[test]
    fn blind_seat_parent_case_hides_sibling_ids_and_other_seat_state() {
        let base_home = Home::fixture("show-blind-parent-state");
        trail(&base_home, "checked");
        trail(&base_home, "seated");
        let turns_dir = base_home.state_dir().join("turns");
        let seats_dir = base_home.state_dir().join("seats");
        fs::create_dir_all(&turns_dir).unwrap();
        fs::create_dir_all(&seats_dir).unwrap();
        fs::write(
            turns_dir.join("s-000004.json"),
            r#"{"seat":"s-000004","thread":"secret-thread","digest":"d","toldTurn":"t1","phase":"stuck","cases":["c-000001"],"reason":{"kind":"ended-idle-without-acting"}}"#,
        )
        .unwrap();
        fs::write(
            seats_dir.join("s-000004.json"),
            r#"{"lastReply":"SECRET_REPLY"}"#,
        )
        .unwrap();

        let host_parent = case_json(&base_home, OUTCOME).to_string();
        assert!(host_parent.contains("secret-thread"), "{host_parent}");
        assert!(host_parent.contains("SECRET_REPLY"), "{host_parent}");
        let blind_out = base_home
            .seat(READER_1)
            .args(["case", OUTCOME, "--json"])
            .assert()
            .code(0);
        let blind_parent = String::from_utf8(blind_out.get_output().stdout.clone()).unwrap();
        assert!(!blind_parent.contains("c-000003"), "{blind_parent}");
        assert!(!blind_parent.contains("secret-thread"), "{blind_parent}");
        assert!(!blind_parent.contains("SECRET_REPLY"), "{blind_parent}");
    }

    #[test]
    fn blind_seat_parent_waiting_on_children_omits_hidden_sibling_ids() {
        let home = Home::fixture("show-blind-children-wait");
        let empty = json!({"kind": "struct", "fields": {}});
        let spec = json!({
            "format": "telar.spec/1", "name": "show-blind-children", "root": "parent",
            "schemas": {"empty": empty},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "reader": {"view": "blind"}},
            "checks": {}, "actions": {}, "messages": {},
            "protocols": {
                "parent": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": ["reading"],
                    "steps": [{"name": "finish", "from": "open", "to": "done",
                        "needs": [{"kind": "children", "protocol": "reading", "condition": "ended", "allowEmpty": false}], "then": []}]
                },
                "reading": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "steps": [{"name": "close", "from": "open", "to": "done",
                        "needs": [{"kind": "answer", "roles": ["reader"], "shape": "empty"}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        let init = r#"[
            {"kind":"open","protocol":"parent","data":{}},
            {"kind":"open","protocol":"reading","parent":"c-000001","data":{}},
            {"kind":"open","protocol":"reading","parent":"c-000001","data":{}},
            {"kind":"bind-seat","role":"reader","binding":"case","case":"c-000002"}
        ]"#;
        home.apply(Some(&spec), &inputs(init));
        let host_parent = case_json(&home, OUTCOME).to_string();
        assert!(host_parent.contains("c-000002") && host_parent.contains("c-000003"));
        let blind_out = home
            .seat("s-000001")
            .args(["case", OUTCOME, "--json"])
            .assert()
            .code(0);
        let blind_parent = String::from_utf8(blind_out.get_output().stdout.clone()).unwrap();
        assert!(blind_parent.contains("c-000002"), "{blind_parent}");
        assert!(!blind_parent.contains("c-000003"), "{blind_parent}");
        assert!(blind_parent.contains("+1 other"), "{blind_parent}");
    }
}
