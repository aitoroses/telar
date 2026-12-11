#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Map, Value, json};
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use telar_core::case::{Engine, RecordNoticeRequest};
    use telar_core::protocol::{
        DataMap, ExactJson, InstallationSpec, MessageKindName, PatternMatcher, ProtocolName,
        RoleName, Sha256Hex, ValidatorRegistry, parse_exact_json,
        validate_json_schema_with_patterns,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{Fact, MemoryTrailStore, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};
    use telar_scratch::scratch;

    const SCHEMA: &str = include_str!("../../../../docs/design/telar.trail.v1.schema.json");
    const TRAIL_DOC: &str = include_str!("../../../../docs/reference/trail.md");
    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    const TABLES: [&str; 3] = ["facts", "rules_artifacts", "spec_artifacts"];
    const SCENARIOS: &[&str] = &[
        "crates/telar-cli/tests/fixtures/query/judgment-accuracy.scenario.json",
        "crates/telar-cli/tests/fixtures/show/base.scenario.json",
        "crates/telar-cli/tests/fixtures/show/checked.scenario.json",
        "crates/telar-cli/tests/fixtures/show/rung-both.scenario.json",
        "crates/telar-cli/tests/fixtures/show/rung-none.scenario.json",
        "crates/telar-cli/tests/fixtures/show/rung-one.scenario.json",
        "crates/telar-cli/tests/fixtures/show/seated.scenario.json",
        "crates/telar-cli/tests/fixtures/show/withheld.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/ack-shapes.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/blind-child.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/bound-hold.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/clean.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/clock-receipt.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/conjoined-variants.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/labelled-steps.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/live-seat.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/locked-message.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/missed-ack-for-lead.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/split-by-rung.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/two-leads.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/two-readers.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/two-stranded.scenario.json",
        "crates/telar-scenario/tests/fixtures/explore/zero-part-split.scenario.json",
        "crates/telar-scenario/tests/fixtures/t8a-gated-same-state-hold.scenario.json",
        "crates/telar-scenario/tests/fixtures/t8a-gated-same-state-remedy.scenario.json",
        "crates/telar-scenario/tests/fixtures/t8a-wrong-state-hold.scenario.json",
        "crates/telar-cli/tests/fixtures/trail/kinds.scenario.json",
        "crates/telar-cli/tests/fixtures/trail/wait-withdraw.scenario.json",
        "docs/design/examples/t2-gated-check.scenario.json",
        "docs/design/examples/t9a-ack-two-misses.scenario.json",
    ];

    fn scenario(rel: &str) -> Value {
        let path = Path::new(ROOT).join(rel);
        let mut scenario: Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        if let Some(spec) = scenario["spec"].as_str() {
            let spec_path = path.parent().unwrap().join(spec);
            scenario["spec"] =
                serde_json::from_str(&fs::read_to_string(spec_path).unwrap()).unwrap();
        }
        scenario
    }

    fn installation(tests: &Value) -> String {
        format!(
            r#"
const tests = {tests};
const spec = tests[0].scenario.spec;
export const guild = {{ config: (settings) => settings }};
export const declare = {{ type: "declare", v: 1, name: "guild", capabilities: [], opens: [], fills: ["hook:guild.send"], wraps: [] }};
export function call(frame) {{
  const answer = (value) => ({{ type: "answer", id: frame.id, value }});
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  if (frame.point === "install:query-rows") return answer(frame.args.rows);
  if (frame.point === "hook:guild.send") return answer(JSON.stringify(frame).includes("m-1") ? {{ allow: false, reason: "held" }} : {{ allow: true }});
  return {{ type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point }};
}}
"#
        )
    }

    fn id_pattern(prefix: char) -> impl Fn(&str) -> bool {
        move |value| {
            value
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|digits| {
                    digits.len() >= 6 && digits.bytes().all(|b| b.is_ascii_digit())
                })
        }
    }

    fn patterns() -> Vec<(&'static str, PatternMatcher)> {
        vec![
            ("^[0-9a-f]{64}$", |v| Sha256Hex::new(v).is_ok()),
            ("^b-[0-9]{6,}$", |v| id_pattern('b')(v)),
            ("^c-[0-9]{6,}$", |v| id_pattern('c')(v)),
            ("^s-[0-9]{6,}$", |v| id_pattern('s')(v)),
            ("^f-[0-9]{6,}$", |v| id_pattern('f')(v)),
            ("^(input|hook):.+$", |v| {
                ["input:", "hook:"]
                    .iter()
                    .any(|p| v.strip_prefix(p).is_some_and(|rest| !rest.is_empty()))
            }),
            (
                "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$",
                |v| TimestampMs::parse_canonical_iso_utc(v).is_ok(),
            ),
        ]
    }

    type Dumped = (String, Map<String, Value>);

    fn trails_from(stderr: &str) -> Vec<Dumped> {
        let mut trails: Vec<Dumped> = Vec::new();
        let mut lines = stderr.lines();
        while let Some(line) = lines.next() {
            let Some((test, table)) = line
                .strip_prefix("FAILED ")
                .and_then(|rest| rest.split_once(": proof "))
                .and_then(|(test, rest)| Some((test, rest.strip_suffix(": rows differ")?)))
            else {
                continue;
            };
            lines.next();
            let rows = lines
                .next()
                .and_then(|l| l.trim_start().strip_prefix("actual:"))
                .unwrap();
            let rows: Value = serde_json::from_str(rows.trim()).unwrap();
            if trails.last().is_none_or(|(name, _)| name != test) {
                trails.push((test.to_owned(), Map::new()));
            }
            trails.last_mut().unwrap().1.insert(table.to_owned(), rows);
        }
        trails
    }

    fn decode_payloads(trail: &mut Map<String, Value>) {
        for fact in trail["facts"].as_array_mut().unwrap() {
            let text = fact["payload"].as_str().unwrap().to_owned();
            fact["payload"] = serde_json::from_str(&text).unwrap();
        }
    }

    fn validate(trail: &Value) -> Vec<String> {
        let schema = parse_exact_json(SCHEMA).unwrap();
        let doc = parse_exact_json(&trail.to_string()).unwrap();
        validate_json_schema_with_patterns(&schema, &[], &patterns(), &doc)
            .into_iter()
            .map(|err| format!("{}: {}", err.path, err.message))
            .collect()
    }

    fn trails() -> Vec<(String, Value)> {
        let proofs: Vec<Value> = TABLES
            .iter()
            .map(
                |table| json!({"query": table, "sql": format!("SELECT * FROM {table}"), "params": {}, "rows": []}),
            )
            .collect();
        let tests: Vec<Value> = SCENARIOS
            .iter()
            .map(|rel| json!({"scenario": scenario(rel), "proofs": proofs}))
            .collect();
        let dir = scratch("trail-schema").unwrap();
        fs::write(
            dir.join("installation.mjs"),
            installation(&Value::from(tests)),
        )
        .unwrap();
        let telar = || {
            let mut cmd = Command::cargo_bin("telar").unwrap();
            cmd.current_dir(&*dir)
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", dir.join(".xdg-config"))
                .env("XDG_DATA_HOME", dir.join(".xdg-data"))
                .env("XDG_STATE_HOME", dir.join(".xdg-state"))
                .env(
                    "XDG_CACHE_HOME",
                    dir.join(".xdg-state").with_file_name("xdg-cache"),
                );
            cmd
        };
        telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        let out = telar().arg("test").output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        let trails = trails_from(&stderr);
        assert_eq!(
            trails.len(),
            SCENARIOS.len(),
            "every scenario must pass and dump its trail:\n{stderr}"
        );
        trails
            .into_iter()
            .map(|(test, mut trail)| {
                trail.entry("rules_artifacts").or_insert_with(|| json!([]));
                assert_eq!(trail.len(), TABLES.len(), "{test}: {stderr}");
                decode_payloads(&mut trail);
                (test, Value::Object(trail))
            })
            .collect()
    }

    #[test]
    fn trails_written_by_telar_test_match_telar_trail_v1() {
        let trails = trails();
        let mut kinds = BTreeSet::new();
        for (test, trail) in &trails {
            for fact in trail["facts"].as_array().unwrap() {
                kinds.insert(fact["kind"].as_str().unwrap());
            }
            let errors = validate(trail);
            assert!(errors.is_empty(), "{test} breaks telar.trail/1: {errors:?}");
        }
        let missing: Vec<_> = Fact::KINDS
            .iter()
            .filter(|kind| !kinds.contains(*kind))
            .collect();
        assert!(
            missing.is_empty(),
            "the scenarios no longer write {missing:?}"
        );

        let (test, trail) = &trails[0];
        let mut renamed = trail.clone();
        let payload = renamed["facts"][0]["payload"].as_object_mut().unwrap();
        let seat = payload.remove("seat_id").unwrap();
        payload.insert(String::from("seat"), seat);
        assert!(
            !validate(&renamed).is_empty(),
            "{test}: a renamed payload field must break telar.trail/1"
        );
    }

    #[test]
    fn the_schema_names_exactly_the_fact_kinds_the_codec_writes() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let codec: BTreeSet<&str> = Fact::KINDS.iter().copied().collect();
        let fact = &schema["$defs"]["fact"];
        let listed: BTreeSet<&str> = fact["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind.as_str().unwrap())
            .collect();
        let branched: BTreeSet<&str> = fact["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| branch["properties"]["kind"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(listed, codec, "fact.kind enum vs Fact::KINDS");
        assert_eq!(branched, codec, "fact.oneOf kinds vs Fact::KINDS");
        let undefined: Vec<_> = codec
            .iter()
            .filter(|kind| schema["$defs"].get(**kind).is_none())
            .collect();
        assert!(undefined.is_empty(), "no $defs payload for {undefined:?}");
    }

    fn parse_trail_doc_fact_kinds(markdown: &str) -> Vec<String> {
        let mut kinds = Vec::new();
        let mut in_section = false;
        for line in markdown.lines() {
            let trimmed = line.trim();
            if trimmed == "## Fact kinds" {
                in_section = true;
                continue;
            }
            if in_section && trimmed.starts_with("## ") {
                break;
            }
            if !in_section || !trimmed.starts_with('|') {
                continue;
            }
            let Some(cell) = trimmed.split('|').nth(1).map(str::trim) else {
                continue;
            };
            if let Some(kind) = cell.strip_prefix('`').and_then(|s| s.strip_suffix('`')) {
                kinds.push(kind.to_owned());
            }
        }
        kinds
    }

    #[test]
    fn trail_doc_fact_kind_table_matches_fact_kinds() {
        let codec: BTreeSet<&str> = Fact::KINDS.iter().copied().collect();
        let documented = parse_trail_doc_fact_kinds(TRAIL_DOC);
        let documented_set: BTreeSet<&str> = documented.iter().map(String::as_str).collect();
        assert_eq!(
            documented.len(),
            documented_set.len(),
            "docs/reference/trail.md lists duplicate fact kinds"
        );
        assert_eq!(
            documented_set, codec,
            "docs/reference/trail.md Fact kinds table drifted from Fact::KINDS"
        );

        let drifted = TRAIL_DOC.replacen("| `action-completed` |", "| `removed-row` |", 1);
        assert_ne!(drifted, TRAIL_DOC);
        let drifted_set: BTreeSet<String> =
            parse_trail_doc_fact_kinds(&drifted).into_iter().collect();
        assert_ne!(
            drifted_set
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            codec,
            "parser failed to detect a drifted fact kind row"
        );
    }

    fn system_notice_fact_rows(store: &MemoryTrailStore) -> Vec<Value> {
        store
            .read_all()
            .unwrap()
            .into_iter()
            .map(|e| {
                json!({
                    "seq": e.seq.unwrap(),
                    "batch_id": e.batch_id,
                    "id": e.id,
                    "at_ms": e.at_ms,
                    "kind": e.kind,
                    "case_id": e.case_id,
                    "spec_version": e.spec_version,
                    "source": e.provenance.source,
                    "ref": e.provenance.r#ref,
                    "method": e.provenance.method,
                    "payload": e.payload.to_value(),
                })
            })
            .collect()
    }

    fn build_system_notice_trail() -> Value {
        let raw_spec = json!({
            "format": "telar.spec/1", "name": "acme",
            "roles": { "worker": { "view": "all" }, "chief": { "view": "all" } },
            "classes": { "ops": { "authorizedRoles": ["worker", "chief"], "requires": [], "admitsImpossible": false } },
            "schemas": { "empty": { "kind": "struct", "fields": {} } },
            "checks": {}, "actions": {}, "messages": {},
            "protocols": { "work": { "data": "empty", "states": ["open", "done"], "start": "open", "final": ["done"], "children": [], "steps": [{ "name": "finish", "from": "open", "to": "done", "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "empty" }], "then": [] }] } },
            "root": "work",
            "roster": { "seating": {}, "caps": {}, "bindings": { "chief": { "by": "all" } }, "grants": {} }
        });
        let spec = InstallationSpec::from_json(&raw_spec.to_string()).unwrap();
        let cases_hash = spec.cases().cases_hash().as_str().to_owned();
        let clock = ManualClock::new(TimestampMs::new(1_700_000_000_000));
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let opened = engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        engine
            .bind_seat(RoleName::new("chief").unwrap(), SeatKey::All)
            .unwrap();
        engine
            .record_notice(RecordNoticeRequest {
                case_id: opened.case_id,
                to_role: RoleName::new("chief").unwrap(),
                message_kind: MessageKindName::new("stuck-notice").unwrap(),
                payload: DataMap::from([(
                    String::from("seat"),
                    ExactJson::String(String::from("s-000001")),
                )]),
                rendered: String::from("telar stuck notice: case c-000001"),
            })
            .unwrap();
        json!({
            "facts": system_notice_fact_rows(engine.store()),
            "spec_artifacts": [{
                "cases_hash": cases_hash,
                "canonical_json": "{}",
                "stored_at_ms": 1_700_000_000_000_i64
            }],
            "rules_artifacts": []
        })
    }

    #[test]
    fn system_origin_notice_fact_validates_against_telar_trail_v1() {
        let mut trail = build_system_notice_trail();
        assert!(trail["facts"].as_array().unwrap().iter().any(|f| {
            f["kind"] == json!("message-recorded")
                && f["payload"]["origin"] == json!({"kind": "system"})
        }));
        let errors = validate(&trail);
        assert!(errors.is_empty(), "system origin rejected: {errors:?}");

        let msg = trail["facts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["kind"] == json!("message-recorded"))
            .unwrap();
        msg["payload"]["origin"] = json!({ "kind": "system", "from_seat": "s-000001" });
        assert_ne!(validate(&trail), Vec::<String>::new());
    }

    #[test]
    fn work_recorded_cases_validates_against_telar_trail_v1() {
        let mut trail = build_system_notice_trail();
        let spec_version = trail["spec_artifacts"][0]["cases_hash"]
            .as_str()
            .unwrap()
            .to_owned();
        trail["facts"].as_array_mut().unwrap().push(json!({
            "seq": 99,
            "batch_id": "b-000099",
            "id": "f-000099",
            "at_ms": 1_700_000_000_100_i64,
            "kind": "work-recorded",
            "case_id": null,
            "spec_version": spec_version,
            "source": "engine",
            "ref": null,
            "method": "record-work",
            "payload": {
                "seat_id": "s-000001",
                "work_id": "w-1",
                "started_at": "2026-11-30T10:00:00.000Z",
                "ended_at": "2026-11-30T10:00:05.000Z",
                "cases": ["c-000001"]
            }
        }));
        let errors = validate(&trail);
        assert!(
            errors.is_empty(),
            "work-recorded cases rejected: {errors:?}"
        );
    }

    #[test]
    fn observed_invalid_args_method_validates_against_telar_trail_v1() {
        let mut trail = build_system_notice_trail();
        let spec_version = trail["spec_artifacts"][0]["cases_hash"]
            .as_str()
            .unwrap()
            .to_owned();
        trail["facts"].as_array_mut().unwrap().push(json!({
            "seq": 99,
            "batch_id": "b-000099",
            "id": "f-000099",
            "at_ms": 1_700_000_000_100_i64,
            "kind": "check-observed",
            "case_id": "c-000001",
            "spec_version": spec_version,
            "source": "engine",
            "ref": null,
            "method": "world-event:check",
            "payload": {
                "case_id": "c-000001",
                "check": "release.ci-green",
                "args": { "version": "1.0.0" },
                "ok": false,
                "hint": "invalid args: version: expected number",
                "method": { "kind": "observed", "invalid_args": true }
            }
        }));
        let errors = validate(&trail);
        assert!(
            errors.is_empty(),
            "observed invalid_args rejected: {errors:?}"
        );
        for bad in [
            json!({ "kind": "observed" }),
            json!({ "kind": "observed", "invalid_args": true, "evaluator": "telar.std/eq/1" }),
        ] {
            let mut invalid = trail.clone();
            invalid["facts"].as_array_mut().unwrap().last_mut().unwrap()["payload"]["method"] = bad;
            assert_ne!(validate(&invalid), Vec::<String>::new());
        }
    }
}
