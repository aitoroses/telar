#[cfg(test)]
mod tests {
    use crate::support::Home;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use telar_core::case::{
        CHECKPOINT_FORMAT_VERSION, DebtSubject, Engine, EngineCheckpoint, OpenCaseRequest,
    };
    use telar_core::protocol::{
        CaseId, JsonNumber, NonEmptyString, ProtocolName, RoleBinding, RoleName, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{ReadingsScope, Work, WorkEvidence};
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_store::sqlite::SqliteTrailStore;

    fn open_store(home: &Home) -> SqliteTrailStore {
        let dir = home.trail().parent().unwrap().to_path_buf();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = FilesPower::from_grant(grant).unwrap();
        SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap()
    }

    const RICH_SPEC: &str = r#"{
        "format": "telar.spec/1",
        "name": "fixture",
        "schemas": {
            "work-data": { "kind": "struct", "fields": {
                "title": { "schema": { "kind": "string", "nonEmpty": true } }
            }},
            "done": { "kind": "struct", "fields": {} },
            "empty": { "kind": "struct", "fields": {} }
        },
        "roles": {
            "lead": { "view": "all" },
            "worker": { "view": "blind" }
        },
        "classes": {},
        "checks": { "gate.ok": { "input": "empty" } },
        "actions": {},
        "messages": {},
        "roster": {
            "seating": {},
            "bindings": { "lead": { "by": "all" }, "worker": { "by": "case" } },
            "caps": {},
            "grants": {}
        },
        "root": "work",
        "protocols": {
            "work": {
                "data": "work-data",
                "display": {
                    "title": "{{title}}",
                    "fields": ["title"],
                    "sections": [{ "view": "case-sec", "args": { "c": "$case" } }]
                },
                "states": ["open", "waiting", "closed"],
                "start": "open",
                "final": ["closed"],
                "children": ["sub"],
                "steps": [
                    {
                        "name": "advance",
                        "from": "open",
                        "to": "waiting",
                        "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "done" }],
                        "then": []
                    },
                    {
                        "name": "finish",
                        "from": "waiting",
                        "to": "closed",
                        "needs": [{ "kind": "check", "check": "gate.ok", "args": {}, "expect": true }],
                        "then": []
                    }
                ]
            },
            "sub": {
                "data": "work-data",
                "display": { "title": "{{title}}", "fields": ["title"] },
                "states": ["open", "closed"],
                "start": "open",
                "final": ["closed"],
                "children": [],
                "steps": [{
                    "name": "close",
                    "from": "open",
                    "to": "closed",
                    "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "done" }],
                    "then": []
                }]
            }
        }
    }"#;

    fn ckpt_path(home: &Home) -> PathBuf {
        home.state_dir().join("engine-checkpoint.json")
    }

    fn strip_volatile_json(mut v: Value) -> Value {
        if let Some(arr) = v.get_mut("time").and_then(Value::as_array_mut) {
            arr.iter_mut()
                .filter_map(Value::as_object_mut)
                .for_each(|m| {
                    m.remove("durationMs");
                });
        }
        v
    }

    fn run_out(home: &Home, seat: Option<&str>, args: &[&str]) -> String {
        let mut cmd = seat.map_or_else(|| home.telar(), |s| home.seat(s));
        let out = cmd
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(out).unwrap()
    }

    fn run_json(home: &Home, seat: Option<&str>, args: &[&str]) -> Value {
        let txt = run_out(home, seat, args);
        strip_volatile_json(serde_json::from_str(&txt).unwrap())
    }

    fn rich_module() -> String {
        format!(
            r#"import {{ defineInstallation, defineView }} from "telar/spec";
const any = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => ({{ value: v }}) }} }};
const nonEmpty = {{
  "~standard": {{
    version: 1,
    vendor: "test",
    validate: (v) => (typeof v === "string" && v.length > 0 ? {{ value: v }} : {{ issues: [{{ message: "required" }}] }})
  }}
}};
const views = [
  defineView({{ name: "case-sec", summary: "Case section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT :c AS id, COUNT(*) AS total FROM cases", row: any, columns: {{ id: "id", total: "count" }}, show: ["id", "total"] }}),
];
export const fixture = defineInstallation({{ name: "fixture", spec: () => ({RICH_SPEC}), views }});
export const declare = fixture.declare;
export const call = fixture.call;
"#
        )
    }

    fn work_with_usd(id: &str, cases: Vec<CaseId>, usd: &str) -> Work {
        Work {
            id: NonEmptyString::new(id).unwrap(),
            started_at: NonEmptyString::new("2026-12-11T00:00:00Z").unwrap(),
            ended_at: NonEmptyString::new("2026-12-11T00:00:10Z").unwrap(),
            evidence: Some(WorkEvidence {
                refs: Vec::new(),
                status: None,
                readings_scope: Some(ReadingsScope::Work),
                readings: BTreeMap::from([(
                    NonEmptyString::new("usd").unwrap(),
                    JsonNumber::parse(usd).unwrap(),
                )]),
            }),
            cases,
            outcome: None,
            profile: None,
            session: None,
        }
    }

    fn open_rich_engine(home: &Home) -> Engine<SqliteTrailStore, ManualClock> {
        Engine::open_existing(
            open_store(home),
            ManualClock::new(TimestampMs::new(1_796_947_205_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
        .with_role_bindings(BTreeMap::from([
            (RoleName::new("lead").unwrap(), RoleBinding::All),
            (RoleName::new("worker").unwrap(), RoleBinding::Case),
        ]))
    }

    fn seed_rich_home(tag: &str) -> Home {
        let home = Home::installed(tag, "fixture", &rich_module());
        let cfg = "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({\n  name: \"fixture\",\n  seating: { roles: { lead: { manual: true }, worker: { manual: true } } },\n});\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        let mut eng = open_rich_engine(&home);
        let data = |t: &str| {
            parse_exact_json(&format!(r#"{{"title":"{t}"}}"#))
                .unwrap()
                .as_object()
                .unwrap()
                .clone()
        };
        let work = ProtocolName::new("work").unwrap();
        let c1 = eng.open_case(&work, data("alpha")).unwrap().case_id;
        let c2 = eng.open_case(&work, data("beta")).unwrap().case_id;
        eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new("sub").unwrap(),
            parent: Some(c1.clone()),
            for_role: None,
            scope: None,
            data: data("child-of-1"),
        })
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: c1.clone(),
                },
            )
            .unwrap()
            .seat_id;
        let empty = parse_exact_json("{}").unwrap().as_object().unwrap().clone();
        let adm = eng
            .admit_answer(&c2, &lead, DebtSubject::State, &empty)
            .unwrap();
        eng.submit_answer(&lead, adm).unwrap();
        eng.record_work(&worker, work_with_usd("w-owned", vec![], "1.50"))
            .unwrap();
        eng.record_work(&lead, work_with_usd("w-shared", vec![c1, c2], "2.00"))
            .unwrap();
        eng.close_seat(&worker).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    fn snapshot_all_modes(home: &Home, case_id: &str, seat: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        for args in [
            vec!["case", case_id, "--json"],
            vec!["case", case_id, "--data", "--json"],
            vec!["case", case_id, "--story", "--json"],
            vec!["case", case_id, "--story", "--all", "--json"],
        ] {
            out.push(run_json(home, seat, &args));
        }
        for args in [
            vec!["case", case_id, "--story"],
            vec!["case", case_id, "--story", "--all"],
        ] {
            out.push(Value::String(run_out(home, seat, &args)));
        }
        out
    }

    #[test]
    fn f1c1_output_parity_all_modes_cold_vs_warm() {
        let home = seed_rich_home("cli-f1c1-parity-rich");
        let unobs = json!({
            "gate.ok|{}": { "why": "broken gate", "since": 1_796_947_205_000_i64 }
        });
        fs::write(
            home.state_dir().join("check-unobservable.json"),
            unobs.to_string(),
        )
        .unwrap();

        let warm_c1_host = snapshot_all_modes(&home, "c-000001", None);
        let warm_c1_scoped = snapshot_all_modes(&home, "c-000001", Some("s-000001"));
        let warm_c2_host = snapshot_all_modes(&home, "c-000002", None);
        let warm_c2_scoped = snapshot_all_modes(&home, "c-000002", Some("s-000001"));

        assert_ne!(warm_c1_host[0]["sections"].as_array().unwrap().len(), 0);
        assert_eq!(warm_c1_host[0]["cost"]["turns"], json!(2));
        assert_eq!(warm_c1_host[0]["cost"]["sharedTurns"], json!(1));
        assert_eq!(warm_c1_host[0]["cost"]["known"], json!(true));
        assert_eq!(warm_c1_host[0]["cost"]["usd"], json!(2.5));
        assert!(
            warm_c1_host[3]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| { e["summary"].as_str().is_some_and(|s| s.contains("closed")) })
        );
        assert_eq!(warm_c2_host[0]["status"]["kind"], json!("stuck"));
        assert!(
            warm_c2_host[0]["status"]["reason"]
                .as_str()
                .unwrap()
                .contains("gate broken (gate.ok {})")
        );
        assert_eq!(warm_c2_scoped[0]["status"]["kind"], json!("stuck"));
        assert!(
            warm_c2_scoped[0]["status"]["reason"]
                .as_str()
                .unwrap()
                .contains("gate broken (gate.ok):")
        );

        fs::remove_file(ckpt_path(&home)).unwrap();
        assert_eq!(warm_c1_host, snapshot_all_modes(&home, "c-000001", None));
        assert_eq!(
            warm_c1_scoped,
            snapshot_all_modes(&home, "c-000001", Some("s-000001"))
        );
        assert_eq!(warm_c2_host, snapshot_all_modes(&home, "c-000002", None));
        assert_eq!(
            warm_c2_scoped,
            snapshot_all_modes(&home, "c-000002", Some("s-000001"))
        );
    }

    fn home_150_cases(tag: &str) -> Home {
        let home = Home::checkable(tag);
        let cfg = "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({\n  name: \"fixture\",\n  initialCases: Array.from({ length: 150 }, () => ({ kind: \"open\", protocol: \"job\", data: {} })),\n  seating: { roles: { lead: { manual: true } } },\n});\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    #[test]
    fn f1c1_warm_150_cases_replays_zero_and_reads_only_target_case() {
        let home = home_150_cases("cli-f1c1-150-warm");
        let ckpt_bytes = fs::read_to_string(ckpt_path(&home)).unwrap();
        let ckpt: EngineCheckpoint = serde_json::from_str(&ckpt_bytes).unwrap();
        assert_eq!(ckpt.format_version(), CHECKPOINT_FORMAT_VERSION);

        let store = open_store(&home);
        let (eng_warm, delta) = Engine::open_from_checkpoint(
            store,
            ManualClock::new(TimestampMs::new(1_796_947_205_000)),
            ValidatorRegistry::new(),
            (&[], &ckpt),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(delta, 0);
        assert_eq!(eng_warm.facts_replayed(), 0);
        drop(eng_warm);

        fs::remove_file(ckpt_path(&home)).unwrap();
        let cold_1 = snapshot_all_modes(&home, "c-000001", None);
        let cold_75 = snapshot_all_modes(&home, "c-000075", None);
        fs::write(ckpt_path(&home), &ckpt_bytes).unwrap();

        let conn = Connection::open(home.trail()).unwrap();
        conn.execute("DROP TRIGGER facts_no_update", []).unwrap();
        let changed = conn
            .execute(
                "UPDATE facts SET payload = '{bad' WHERE case_id IS NOT NULL AND case_id NOT IN ('c-000001', 'c-000075')",
                [],
            )
            .unwrap();
        assert!(
            changed >= 148,
            "expected >= 148 corrupted rows, got {changed}"
        );
        drop(conn);

        home.telar().arg("replay").assert().failure();
        assert_eq!(snapshot_all_modes(&home, "c-000001", None), cold_1);
        assert_eq!(snapshot_all_modes(&home, "c-000075", None), cold_75);
    }

    #[test]
    fn f1c1_delta_replay_counts_only_new_entries_after_checkpoint() {
        let home = home_150_cases("cli-f1c1-delta-count");
        let ckpt_before: EngineCheckpoint =
            serde_json::from_str(&fs::read_to_string(ckpt_path(&home)).unwrap()).unwrap();
        let seq_before = ckpt_before.last_seq();
        let ans = home.root.join("ans.json");
        fs::write(&ans, "{}").unwrap();
        home.seat("s-000001")
            .args(["answer", "c-000001", ans.to_str().unwrap()])
            .assert()
            .success();
        let ckpt_after: EngineCheckpoint =
            serde_json::from_str(&fs::read_to_string(ckpt_path(&home)).unwrap()).unwrap();
        let expected_delta = ckpt_after.last_seq().saturating_sub(seq_before);
        assert!(
            expected_delta > 0 && expected_delta < 10,
            "delta={expected_delta}"
        );
        let store = open_store(&home);
        let (eng_delta, delta) = Engine::open_from_checkpoint(
            store,
            ManualClock::new(TimestampMs::new(1_796_947_205_000)),
            ValidatorRegistry::new(),
            (&[], &ckpt_before),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(delta, expected_delta);
        assert_eq!(eng_delta.facts_replayed(), expected_delta);
    }

    #[test]
    fn f1c1_seat_display_section_on_read_model_skips_facts_scan() {
        let home = Home::installed("cli-f1c1-seat-rm-section", "fixture", &rich_module());
        let cfg = "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({\n  name: \"fixture\",\n  seating: { roles: { lead: { manual: true }, worker: { manual: true } } },\n});\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        let mut eng = open_rich_engine(&home);
        let work = ProtocolName::new("work").unwrap();
        for idx in 0..30 {
            let data = parse_exact_json(&format!(r#"{{"title":"case-{idx}"}}"#))
                .unwrap()
                .as_object()
                .unwrap()
                .clone();
            eng.open_case(&work, data).unwrap();
        }
        drop(eng);
        home.telar().args(["host", "--once"]).assert().success();
        let warm_clean = run_json(&home, Some("s-000001"), &["case", "c-000001", "--json"]);
        assert_eq!(warm_clean["sections"][0]["rows"][0]["total"], json!(30));

        let conn = Connection::open(home.trail()).unwrap();
        conn.execute("DROP TRIGGER facts_no_update", []).unwrap();
        let changed = conn
            .execute(
                "UPDATE facts SET payload = '{bad' WHERE case_id IS NOT NULL AND case_id != 'c-000001'",
                [],
            )
            .unwrap();
        assert!(
            changed >= 29,
            "expected >= 29 corrupted rows, got {changed}"
        );
        drop(conn);

        let warm_corrupt = run_json(&home, Some("s-000001"), &["case", "c-000001", "--json"]);
        assert_eq!(warm_corrupt, warm_clean);
    }

    #[test]
    fn f1c1_seat_display_section_reading_facts_matches_cold_parity() {
        let module = format!(
            r#"import {{ defineInstallation, defineView }} from "telar/spec";
const any = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => ({{ value: v }}) }} }};
const nonEmpty = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => (typeof v === "string" && v.length > 0 ? {{ value: v }} : {{ issues: [{{ message: "required" }}] }}) }} }};
const views = [
  defineView({{ name: "case-sec", summary: "Facts section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT seq, kind FROM facts WHERE case_id = :c ORDER BY seq ASC", row: any, columns: {{ seq: "id", kind: "text" }}, show: ["seq", "kind"] }}),
];
export const fixture = defineInstallation({{ name: "fixture", spec: () => ({RICH_SPEC}), views }});
export const declare = fixture.declare;
export const call = fixture.call;
"#
        );
        let home = Home::installed("cli-f1c1-seat-facts-section", "fixture", &module);
        let cfg = "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({\n  name: \"fixture\",\n  seating: { roles: { lead: { manual: true }, worker: { manual: true } } },\n});\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        let mut eng = open_rich_engine(&home);
        let work = ProtocolName::new("work").unwrap();
        for idx in 0..30 {
            let data = parse_exact_json(&format!(r#"{{"title":"case-{idx}"}}"#))
                .unwrap()
                .as_object()
                .unwrap()
                .clone();
            eng.open_case(&work, data).unwrap();
        }
        drop(eng);
        home.telar().args(["host", "--once"]).assert().success();
        let warm = run_json(&home, Some("s-000001"), &["case", "c-000001", "--json"]);
        assert_eq!(warm["sections"][0]["rows"][0]["kind"], json!("case-opened"));
        let ckpt_bytes = fs::read_to_string(ckpt_path(&home)).unwrap();
        fs::remove_file(ckpt_path(&home)).unwrap();
        let cold = run_json(&home, Some("s-000001"), &["case", "c-000001", "--json"]);
        assert_eq!(warm, cold);

        fs::write(ckpt_path(&home), ckpt_bytes).unwrap();
        let conn = Connection::open(home.trail()).unwrap();
        conn.execute("DROP TRIGGER facts_no_update", []).unwrap();
        let changed = conn
            .execute(
                "UPDATE facts SET kind = 'child-ended', payload = '{bad' WHERE case_id IS NOT NULL AND case_id != 'c-000001'",
                [],
            )
            .unwrap();
        assert!(
            changed >= 29,
            "expected >= 29 corrupted rows, got {changed}"
        );
        drop(conn);

        let warm_corrupt = run_json(&home, Some("s-000001"), &["case", "c-000001", "--json"]);
        assert_eq!(warm_corrupt, warm);
    }

    #[test]
    fn f1c1_v1_and_corrupt_checkpoint_fallback_and_many_closed_seats_story() {
        let home = seed_rich_home("cli-f1c1-fallback-and-story");
        let mut eng = open_rich_engine(&home);
        let work = ProtocolName::new("work").unwrap();
        let role = RoleName::new("worker").unwrap();
        for idx in 0..35 {
            let data = parse_exact_json(&format!(r#"{{"title":"extra-{idx}"}}"#))
                .unwrap()
                .as_object()
                .unwrap()
                .clone();
            let cid = eng.open_case(&work, data).unwrap().case_id;
            let sid = eng
                .bind_seat(role.clone(), SeatKey::Case { case_id: cid })
                .unwrap()
                .seat_id;
            eng.close_seat(&sid).unwrap();
        }
        drop(eng);
        home.telar().args(["host", "--once"]).assert().success();

        let warm_story = run_json(
            &home,
            None,
            &["case", "c-000001", "--story", "--all", "--json"],
        );
        let warm_case = run_json(&home, None, &["case", "c-000001", "--json"]);
        let raw_ckpt = fs::read_to_string(ckpt_path(&home)).unwrap();

        fs::remove_file(ckpt_path(&home)).unwrap();
        let cold_story = run_json(
            &home,
            None,
            &["case", "c-000001", "--story", "--all", "--json"],
        );
        let cold_case = run_json(&home, None, &["case", "c-000001", "--json"]);
        assert_eq!(warm_story, cold_story);
        assert_eq!(warm_case, cold_case);

        for mutate_version in [true, false] {
            let mut val: Value = serde_json::from_str(&raw_ckpt).unwrap();
            if mutate_version {
                val["format_version"] = json!(1);
            } else {
                val["body_digest"] = json!("0".repeat(64));
            }
            fs::write(ckpt_path(&home), serde_json::to_string(&val).unwrap()).unwrap();
            let fallback = run_json(&home, None, &["case", "c-000001", "--json"]);
            assert_eq!(fallback, cold_case);
        }
    }

    const CONSULT_SHOW_SPEC: &str = r#"{
        "format": "telar.spec/1",
        "name": "fixture",
        "schemas": {
            "consult-data": { "kind": "struct", "fields": { "title": { "schema": { "kind": "string", "nonEmpty": true } } } },
            "consult-answer": { "kind": "struct", "fields": { "note": { "schema": { "kind": "string", "nonEmpty": true } } } }
        },
        "roles": { "architect": { "view": "all" } },
        "classes": {}, "checks": {}, "actions": {}, "messages": {},
        "roster": { "seating": {}, "bindings": { "architect": { "by": "all" } }, "caps": {}, "grants": {} },
        "root": "consult",
        "protocols": {
            "consult": {
                "data": "consult-data",
                "display": {
                    "title": "{{title}}",
                    "fields": ["title"],
                    "sections": [
                        { "view": "consult-decisions", "args": { "case": "$case" } },
                        { "view": "consult-tags", "args": { "case": "$case" } }
                    ]
                },
                "states": ["asked", "answered"], "start": "asked", "final": ["answered"], "children": [],
                "steps": [{
                    "name": "answer", "from": "asked", "to": "answered",
                    "needs": [{ "kind": "answer", "roles": ["architect"], "shape": "consult-answer" }],
                    "then": []
                }]
            }
        }
    }"#;

    fn consult_module() -> String {
        format!(
            r#"import {{ defineInstallation, defineView }} from "telar/spec";
const any = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => ({{ value: v }}) }} }};
const ne = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => (typeof v === "string" && v.length > 0 ? {{ value: v }} : {{ issues: [{{ message: "required" }}] }}) }} }};
const views = [
  defineView({{ name: "consult-decisions", summary: "Decisions via CTE+json_each", args: {{ case: {{ schema: ne }} }}, sql: "WITH recs AS (SELECT seq, kind, payload FROM facts WHERE case_id = :case) SELECT r.seq, e.key AS k, e.value AS v FROM recs r, json_each(r.payload) e WHERE e.key = 'protocol' ORDER BY r.seq, e.key", row: any, columns: {{ seq: "count", k: "id", v: "text" }}, show: ["seq", "k", "v"] }}),
  defineView({{ name: "consult-tags", summary: "Read-model json_each", args: {{ case: {{ schema: ne }} }}, sql: "SELECT c.id, e.key AS k, e.value AS v FROM cases c, json_each('[\"ok\"]') e WHERE c.id = :case OR json_extract(c.data, '$.title') = 'prior' ORDER BY c.id", row: any, columns: {{ id: "id", k: "count", v: "text" }}, show: ["id", "k", "v"] }})
];
export const fixture = defineInstallation({{ name: "fixture", spec: () => ({CONSULT_SHOW_SPEC}), views }});
export const declare = fixture.declare;
export const call = fixture.call;
"#
        )
    }

    #[test]
    fn f1c1_show_seat_owing_consult_answer_evaluates_json_each_sections() {
        let home = Home::installed(
            "cli-f1c1-show-consult-json-each",
            "fixture",
            &consult_module(),
        );
        let cfg = "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({ name: \"fixture\", seating: { roles: { architect: { manual: true } } } });\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        let mut eng = open_rich_engine(&home).with_role_bindings(BTreeMap::from([(
            RoleName::new("architect").unwrap(),
            RoleBinding::All,
        )]));
        let data = parse_exact_json(r#"{"title":"c1"}"#)
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        let consult = ProtocolName::new("consult").unwrap();
        let cid = eng.open_case(&consult, data.clone()).unwrap().case_id;
        let mut past_data = data;
        past_data.insert(
            String::from("title"),
            parse_exact_json(r#""prior""#).unwrap(),
        );
        let prior = eng.open_case(&consult, past_data).unwrap().case_id;
        eng.cancel_case(&prior, String::from("superseded")).unwrap();
        let arch = eng
            .bind_seat(RoleName::new("architect").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        drop(eng);
        let shown = run_json(&home, Some(arch.as_str()), &["show", "--json"]);
        let debts = shown["debts"].as_array().unwrap();
        assert_eq!(debts.len(), 1);
        assert_eq!(debts[0]["case"], json!(cid.as_str()));
        assert_eq!(debts[0]["shape"], json!("consult-answer"));
        assert_eq!(debts[0]["waiting"], json!(true));
        let secs = debts[0]["sections"].as_array().unwrap();
        assert_eq!(secs.len(), 2);
        assert_eq!(secs[0]["rows"][0]["v"], json!("consult"));
        assert_eq!(secs[1]["rows"][0]["v"], json!("ok"));
        assert_eq!(secs[1]["rows"][0]["id"], json!(cid.as_str()));
        assert_eq!(secs[1]["rows"][1]["id"], json!(prior.as_str()));
    }
}
