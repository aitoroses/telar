#[cfg(test)]
mod tests {
    use rusqlite::types::Value as SqlValue;
    use rusqlite::{Connection, Row};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use telar_core::case::{
        CasePhase, CheckOutcome, Engine, ReadScope, ReplayError, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, JsonInteger,
        JsonNumber, MessageKindName, NamespacedName, NonEmptyString, ProtocolName, RoleName,
        RulesSpec, StoredInstallationSpec, StrictJsonError, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{
        BoundResolution, Entry, ExtensionObservation, ExtensionPoint, Fact, InputDigest, StepIndex,
        StoreError, StoredEntry, StoredProvenance, TrailError, TrailStore,
    };
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, GateError, GrantIssuer, ManualClock,
        NoEvaluators, PowerKind, SendGate, SendInput, SendVerdict, TimestampMs,
    };
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::{ReadTable, SqliteTrailStore, ViewFilter};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");

    fn files_power_for(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn engine_without_evaluators(
        spec: InstallationSpec,
        store: SqliteTrailStore,
    ) -> Engine<SqliteTrailStore, ManualClock> {
        let clock = ManualClock::new(TimestampMs::new(100));
        let validators = ValidatorRegistry::new();
        Engine::new(
            spec,
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn dm(entries: &[(&str, Value)]) -> DataMap {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    #[test]
    fn f2_open_existing_rejects_unrelated_db_and_accepts_empty_initialized_trail() {
        let dir = scratch("store-f2").unwrap();
        let unrelated_path = dir.join("unrelated.sqlite");
        let conn = Connection::open(&unrelated_path).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (x INTEGER);")
            .unwrap();
        drop(conn);

        let files = files_power_for(&dir);
        let ro = files.open_existing_sqlite("unrelated.sqlite").unwrap();
        let err = SqliteTrailStore::open_existing_granted(ro).unwrap_err();
        assert!(matches!(err, StoreError::Backend { .. }));

        let empty_db = files.open_sqlite("empty.sqlite").unwrap();
        drop(SqliteTrailStore::open_granted(empty_db).unwrap());
        let ro_empty = files.open_existing_sqlite("empty.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(ro_empty).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases().len(), 0);
        assert_eq!(world.entries().len(), 0);
    }

    #[test]
    fn rules_artifacts_store_once_and_a_trail_without_the_table_gains_it_on_first_put() {
        let dir = scratch("store-rules").unwrap();
        let files = files_power_for(&dir);
        let rules = RulesSpec::from_data(dm(&[("tone", json!("plain"))])).unwrap();
        drop(SqliteTrailStore::open_granted(files.open_sqlite("old.sqlite").unwrap()).unwrap());
        let raw = Connection::open(dir.join("old.sqlite")).unwrap();
        raw.execute_batch("DROP TABLE rules_artifacts;").unwrap();
        drop(raw);
        let ro = files.open_existing_sqlite("old.sqlite").unwrap();
        let old = SqliteTrailStore::open_existing_granted(ro).unwrap();
        assert_eq!(old.read_rules_artifacts().unwrap().len(), 0);
        let rw = files.open_sqlite("old.sqlite").unwrap();
        let mut old = SqliteTrailStore::open_existing_granted(rw).unwrap();
        old.put_rules_artifact(&rules, TimestampMs::new(1)).unwrap();
        old.put_rules_artifact(&rules, TimestampMs::new(2)).unwrap();
        let stored = old.read_rules_artifacts().unwrap();
        assert_eq!((stored.len(), stored[0].stored_at_ms), (1, 1));
        assert_eq!(stored[0].clone().check().unwrap(), rules);
    }

    #[test]
    fn b3_put_spec_artifact_rejects_hash_mismatch_before_persisting() {
        let mut store = SqliteTrailStore::open_in_memory().unwrap();
        let bad_hash = CasesHash::new("a".repeat(64)).unwrap();
        let err = store
            .put_spec_artifact(
                &bad_hash,
                r#"{"format":"telar.spec/1"}"#,
                TimestampMs::new(1),
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::Constraint { .. }));
        assert_eq!(store.read_spec_artifacts().unwrap().len(), 0);
    }

    #[test]
    fn f4_duplicate_key_payload_in_sqlite_fails_replay_with_seq_number() {
        let dir = scratch("store-f4").unwrap();
        let files = files_power_for(&dir);
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let db = files.open_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        engine
            .open_case(
                &ProtocolName::new("release").unwrap(),
                dm(&[("version", json!("1.0.0"))]),
            )
            .unwrap();
        engine
            .observe_check(
                &CheckId::new("release.ci-green").unwrap(),
                &dm(&[("version", json!("1.0.0"))]),
                CheckOutcome::Passed,
                None,
            )
            .unwrap();
        drop(engine);

        let raw = Connection::open(dir.join("trail.sqlite")).unwrap();
        raw.execute_batch(
            r#"DROP TRIGGER facts_no_update;
               UPDATE facts SET payload = '{"args":{"version":"1.0.0"},"case_id":"c-000001","check":"release.ci-green","ok":false,"ok":true}' WHERE seq = 2;"#,
        )
        .unwrap();
        drop(raw);

        let ro = files.open_existing_sqlite("trail.sqlite").unwrap();
        let reopened = SqliteTrailStore::open_existing_granted(ro).unwrap();
        let err = replay_from_store(&reopened, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            err.to_string().contains("seq 2") && err.to_string().contains("duplicate object key"),
            "got: {err}"
        );
    }

    #[test]
    fn sqlite_refuses_update_delete_and_insert_or_replace_on_facts_and_artifacts() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let hash = spec.cases().cases_hash().as_str().to_owned();
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        engine
            .open_case(
                &ProtocolName::new("release").unwrap(),
                dm(&[("version", json!("1.0.0"))]),
            )
            .unwrap();
        let db = engine.store().handle();
        assert!(
            db.execute_batch("UPDATE facts SET kind = 'x' WHERE seq = 1;")
                .is_err()
        );
        assert!(
            db.execute_batch("DELETE FROM facts WHERE seq = 1;")
                .is_err()
        );
        assert!(
            db.execute_batch(&format!(
                "INSERT OR REPLACE INTO facts (seq, batch_id, id, at_ms, spec_version, case_id, source, method, kind, payload) VALUES (1, 'b-1', 'f-000001', 1, '{hash}', 'c-000001', 'engine', 'open', 'case-opened', '{{}}');"
            ))
            .is_err()
        );
        assert!(
            db.execute_batch("UPDATE spec_artifacts SET canonical_json = '{}';")
                .is_err()
        );
        assert!(db.execute_batch("DELETE FROM spec_artifacts;").is_err());
    }

    fn make_cross_entry(spec_hash: &str, case_id: &str) -> Entry {
        StoredEntry {
            seq: None,
            batch_id: String::from("b-000099"),
            id: String::from("f-000099"),
            at_ms: 200,
            spec_version: spec_hash.to_owned(),
            case_id: Some(case_id.to_owned()),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("cancel"),
            },
            kind: String::from("case-cancelled"),
            payload: parse_exact_json(&format!(
                r#"{{"case_id":"{case_id}","reason":"cross-version"}}"#
            ))
            .unwrap(),
        }
        .check()
        .unwrap()
    }

    fn admit_value(value: &Value) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(&value.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    #[test]
    fn two_artifact_restart_replay_and_cross_artifact_rejection_via_checked_entry() {
        let dir = scratch("store-two-art").unwrap();
        let files = files_power_for(&dir);
        let spec_a = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut spec_b_val: Value = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        spec_b_val["name"] = json!("check-gated-release-v2");
        let spec_b = admit_value(&spec_b_val);
        let mut store =
            SqliteTrailStore::open_granted(files.open_sqlite("multi.sqlite").unwrap()).unwrap();
        store
            .put_spec_artifact(
                spec_b.cases().cases_hash(),
                spec_b.cases().canonical_cases_json(),
                TimestampMs::new(100),
            )
            .unwrap();
        let mut engine = engine_without_evaluators(spec_a, store);
        let opened = engine
            .open_case(
                &ProtocolName::new("release").unwrap(),
                dm(&[("version", json!("1.0.0"))]),
            )
            .unwrap();
        drop(engine);

        let ro = files.open_existing_sqlite("multi.sqlite").unwrap();
        let replayed = replay_from_store(
            &SqliteTrailStore::open_existing_granted(ro).unwrap(),
            &ValidatorRegistry::new(),
        )
        .unwrap();
        assert_eq!(replayed.cases()[&opened.case_id].phase(), CasePhase::Open);

        let cross = make_cross_entry(
            spec_b.cases().cases_hash().as_str(),
            opened.case_id.as_str(),
        );
        let mut store2 =
            SqliteTrailStore::open_granted(files.open_sqlite("multi.sqlite").unwrap()).unwrap();
        store2.append_batch(&[cross]).unwrap();
        assert!(matches!(
            replay_from_store(&store2, &ValidatorRegistry::new()),
            Err(ReplayError::PinnedVersionMismatch { .. })
        ));
    }

    const BOUND_PARITY_JSON: &str =
        include_str!("../../../../docs/design/examples/bound-resolution-parity.json");
    const T5A_TRAIL_LINES: &str = concat!(
        "case-opened|c-1|{\"case_id\":\"c-1\",\"protocol\":\"release\",\"origin\":{\"kind\":\"external\"},\"data\":{\"version\":\"1\"}}\n",
        "case-opened|c-2|{\"case_id\":\"c-2\",\"protocol\":\"release\",\"parent\":\"c-1\",\"for_role\":\"lead\",\"scope\":\"alpha\",\"origin\":{\"kind\":\"child-effect\",\"parent_case_id\":\"c-1\",\"parent_step\":\"spawn\"},\"data\":{\"version\":\"2\"}}\n",
        "seat-bound|c-1|{\"seat_id\":\"s-1\",\"role\":\"lead\",\"binding\":{\"kind\":\"case\",\"case_id\":\"c-1\"}}\n",
        "seat-bound|-|{\"seat_id\":\"s-2\",\"role\":\"lead\",\"binding\":{\"kind\":\"scope\",\"scope\":\"alpha\"}}\n",
        "seat-bound|-|{\"seat_id\":\"s-3\",\"role\":\"owner\",\"binding\":{\"kind\":\"all\"}}\n",
        "seat-closed|-|{\"seat_id\":\"s-2\"}\n",
        "role-availability-changed|-|{\"role\":\"owner\",\"available\":false,\"reason\":\"away\"}\n",
        "answer-recorded|c-1|{\"case_id\":\"c-1\",\"seat_id\":\"s-1\",\"role\":\"lead\",\"shape\":\"bound-resolution\",\"payload\":{\"_tag\":\"Hold\",\"rationale\":\"wait\"}}\n",
        "authorization-recorded|c-1|{\"case_id\":\"c-1\",\"class\":\"money\",\"by_seat\":\"s-1\",\"by_role\":\"lead\",\"on_behalf_of\":\"owner\"}\n",
        "message-recorded|c-1|{\"case_id\":\"c-1\",\"origin\":{\"kind\":\"direct-seat\",\"from_seat\":\"s-1\"},\"from_role\":\"lead\",\"to_role\":\"owner\",\"message_kind\":\"note\",\"payload\":{\"text\":\"hi\"},\"rendered\":\"hi\"}\n",
        "message-recorded|c-1|{\"case_id\":\"c-1\",\"origin\":{\"kind\":\"step-effect\",\"step\":\"ask\"},\"to_role\":\"owner\",\"message_kind\":\"note\",\"payload\":{\"text\":\"yo\"},\"rendered\":\"yo\"}\n",
        "case-data-recorded|c-1|{\"case_id\":\"c-1\",\"field\":\"log\",\"mode\":\"append\",\"value\":{\"ok\":true}}\n",
        "bound-limit-reached|c-1|{\"case_id\":\"c-1\",\"bound\":{\"kind\":\"shared\",\"name\":\"exchanges\"},\"step\":\"talk\",\"limit\":2.0,\"owner_role\":\"lead\"}\n",
        "bound-resolved|c-1|{\"case_id\":\"c-1\",\"bound\":{\"kind\":\"inline\",\"step\":\"talk\"},\"step\":\"talk\",\"resolution\":\"hold\",\"note\":\"keep open\"}\n",
        "check-observed|c-1|{\"case_id\":\"c-1\",\"check\":\"release.ci-green\",\"args\":{\"version\":\"1\"},\"ok\":true}\n",
        "step-taken|c-1|{\"case_id\":\"c-1\",\"step\":\"verify-ci\",\"from\":\"boarded\",\"to\":\"verified\",\"visit\":1}\n",
        "case-closed|c-1|{\"case_id\":\"c-1\",\"state\":\"released\"}\n",
        "case-cancelled|c-2|{\"case_id\":\"c-2\",\"reason\":\"stopped\"}\n",
        "child-ended|c-1|{\"parent_case_id\":\"c-1\",\"child_case_id\":\"c-2\",\"protocol\":\"release\",\"outcome\":\"cancelled\"}\n",
    );

    fn sqlite_round_trip(lines: &str) -> Vec<Entry> {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut store = SqliteTrailStore::open_in_memory().unwrap();
        let hash = spec.cases().cases_hash();
        store
            .put_spec_artifact(
                hash,
                spec.cases().canonical_cases_json(),
                TimestampMs::new(1),
            )
            .unwrap();
        let hash = hash.as_str();
        let checked: Vec<Entry> = lines
            .lines()
            .enumerate()
            .map(|(i, line)| {
                let mut p = line.splitn(3, '|');
                let (k, c, raw) = (p.next().unwrap(), p.next().unwrap(), p.next().unwrap());
                let mut row = make_cross_entry(hash, "c-1").to_stored();
                (row.batch_id, row.id, row.case_id, row.kind, row.payload) = (
                    "b-1".into(),
                    format!("f-{i:06}"),
                    (c != "-").then(|| c.into()),
                    k.into(),
                    parse_exact_json(raw).unwrap(),
                );
                row.check().unwrap()
            })
            .collect();
        store.append_batch(&checked).unwrap();
        let reloaded = store.read_all().unwrap();
        assert_eq!(reloaded.len(), checked.len());
        for (orig, raw) in checked.iter().zip(reloaded) {
            assert_eq!(raw.check().unwrap().fact(), orig.fact());
        }
        checked
    }

    #[test]
    fn t5a_all_fact_variants_round_trip_and_bound_parity() {
        let checked = sqlite_round_trip(T5A_TRAIL_LINES);
        let mut bad = checked[5].to_stored();
        bad.case_id = Some("c-1".into());
        assert_eq!(bad.check().unwrap_err(), TrailError::CaseIdMismatch);
    }

    const T9A_TRAIL_LINES: &str = concat!(
        "clock-advanced|-|{\"at_ms\":500}\n",
        "message-read|c-1|{\"case_id\":\"c-1\",\"message\":\"f-000002\",\"seat_id\":\"s-1\"}\n",
        "message-acked|c-1|{\"case_id\":\"c-1\",\"message\":\"f-000002\",\"seat_id\":\"s-1\",\"role\":\"lead\",\"payload\":{\"_tag\":\"Cannot\",\"reason\":\"busy\"}}\n",
        "ack-missed|c-1|{\"case_id\":\"c-1\",\"message\":\"f-000002\",\"attempt\":2,\"action\":\"open\"}\n",
        "case-opened|c-3|{\"case_id\":\"c-3\",\"protocol\":\"release\",\"for_role\":\"lead\",\"origin\":{\"kind\":\"ack-missed\",\"message\":\"f-000002\",\"attempt\":2},\"data\":{\"version\":\"3\"}}\n",
        "ack-miss-open-refused|c-1|{\"case_id\":\"c-1\",\"message\":\"f-000002\",\"attempt\":3,\"code\":\"INVALID_CASE_DATA\",\"problems\":[\"note: not reviewed\"]}\n",
    );

    #[test]
    fn t9a_ack_facts_round_trip_through_sqlite() {
        let checked = sqlite_round_trip(T9A_TRAIL_LINES);
        let mut bad = checked[0].to_stored();
        bad.case_id = Some("c-1".into());
        assert_eq!(bad.check().unwrap_err(), TrailError::CaseIdMismatch);
    }

    #[test]
    fn t5a_bound_resolution_parity() {
        let doc = parse_exact_json(BOUND_PARITY_JSON).unwrap();
        for item in doc.get("valid").unwrap().as_array().unwrap() {
            let p = BoundResolution::from_exact(item.get("payload").unwrap()).unwrap();
            let g = |k| item.get(k).and_then(ExactJson::as_str);
            assert_eq!(Some(p.kind().as_str()), g("expectedKind"));
            assert_eq!(Some(p.note().as_str()), g("expectedNote"));
        }
        for item in doc.get("invalid").unwrap().as_array().unwrap() {
            assert!(BoundResolution::from_exact(item.get("payload").unwrap()).is_err());
        }
        let mut bad_lim = make_cross_entry(&"a".repeat(64), "c-1").to_stored();
        let raw = r#"{"case_id":"c-1","bound":{"kind":"shared","name":"exchanges"},"step":"talk","limit":1.0000000000000002,"owner_role":"lead"}"#;
        bad_lim.kind = "bound-limit-reached".into();
        bad_lim.payload = parse_exact_json(raw).unwrap();
        assert!(bad_lim.check().is_err());
    }

    fn write_extension_trail(
        path: &Path,
        name: &str,
    ) -> (FilesPower, ExtensionObservation, ExtensionObservation) {
        let files = files_power_for(path);
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let store = SqliteTrailStore::open_granted(files.open_sqlite(name).unwrap()).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        engine
            .open_case(
                &ProtocolName::new("release").unwrap(),
                dm(&[("version", json!("1.0.0"))]),
            )
            .unwrap();
        let point = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest = InputDigest::from_call(&json!({"kind": "guild.config-check"}), None).unwrap();
        let ext = BTreeMap::from([(
            NamespacedName::new("guild.config-errors").unwrap(),
            json!([]),
        )]);
        let obs = ExtensionObservation::new(
            StepIndex::new(0).unwrap(),
            point.clone(),
            digest.clone(),
            ext,
        )
        .unwrap();
        let err_obs = ExtensionObservation::new_error(
            StepIndex::new(1).unwrap(),
            point,
            digest,
            String::from("BAD"),
            String::from("sample error"),
        )
        .unwrap();
        engine
            .record_extension_observation(obs.clone(), Some(String::from("guild-config")))
            .unwrap();
        engine
            .record_extension_observation(err_obs.clone(), Some(String::from("guild-config")))
            .unwrap();
        (files, obs, err_obs)
    }

    const EXT_TAMPER_CASES: &[(&str, &str)] = &[
        (
            "case_id",
            "DROP TRIGGER facts_no_update; UPDATE facts SET case_id = 'c-000001' WHERE kind = 'extension-observed';",
        ),
        (
            "extra",
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '}', ',\"extra\":1}') WHERE kind = 'extension-observed';",
        ),
        (
            "frac",
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '\"step_index\":0', '\"step_index\":0.5') WHERE kind = 'extension-observed';",
        ),
        (
            "near_int",
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '\"step_index\":0', '\"step_index\":0.99999999999999999') WHERE kind = 'extension-observed';",
        ),
        (
            "ns",
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, 'guild.config-errors', 'other.config-errors') WHERE kind = 'extension-observed';",
        ),
        (
            "dup",
            "INSERT INTO facts (batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload) SELECT 'b-000099', 'f-000099', at_ms, spec_version, NULL, source, ref, method, kind, payload FROM facts WHERE kind = 'extension-observed' LIMIT 1;",
        ),
    ];

    #[test]
    fn extension_observed_sqlite_round_trip_and_tamper_rejection() {
        let dir = scratch("store-ext-obs").unwrap();
        let (files, obs, err_obs) = write_extension_trail(&dir, "ext.sqlite");
        let ro = files.open_existing_sqlite("ext.sqlite").unwrap();
        let world = replay_from_store(
            &SqliteTrailStore::open_existing_granted(ro).unwrap(),
            &ValidatorRegistry::new(),
        )
        .unwrap();
        assert_eq!(world.cases().len(), 1);
        let ext_map = world.extension_observations();
        assert_eq!(ext_map.get(&StepIndex::new(0).unwrap()), Some(&obs));
        assert_eq!(ext_map.get(&StepIndex::new(1).unwrap()), Some(&err_obs));

        for (label, sql) in EXT_TAMPER_CASES {
            let copy = format!("{label}.sqlite");
            fs::copy(dir.join("ext.sqlite"), dir.join(&copy)).unwrap();
            let raw = Connection::open(dir.join(&copy)).unwrap();
            raw.execute_batch(sql).unwrap();
            drop(raw);
            let reopened =
                SqliteTrailStore::open_existing_granted(files.open_existing_sqlite(&copy).unwrap())
                    .unwrap();
            assert!(
                replay_from_store(&reopened, &ValidatorRegistry::new()).is_err(),
                "tamper case {label} unexpectedly replayed"
            );
        }
    }

    #[test]
    fn f1_t2_sqlite_replay_rejects_near_integer_visit_and_accepts_integral_float() {
        let dir = scratch("store-exact-visit").unwrap();
        let files = files_power_for(&dir);
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let store = SqliteTrailStore::open_granted(files.open_sqlite("v.sqlite").unwrap()).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let ver = dm(&[("version", json!("1.0.0"))]);
        engine
            .open_case(&ProtocolName::new("release").unwrap(), ver.clone())
            .unwrap();
        engine
            .observe_check(
                &CheckId::new("release.ci-green").unwrap(),
                &ver,
                CheckOutcome::Passed,
                None,
            )
            .unwrap();
        drop(engine);

        let sql = |from: &str, to: &str| {
            let raw = Connection::open(dir.join("v.sqlite")).unwrap();
            raw.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS facts_no_update; UPDATE facts SET payload = replace(payload, '{from}', '{to}') WHERE kind = 'step-taken';"
            ))
            .unwrap();
        };
        let replay = || {
            let ro = files.open_existing_sqlite("v.sqlite").unwrap();
            replay_from_store(
                &SqliteTrailStore::open_existing_granted(ro).unwrap(),
                &ValidatorRegistry::new(),
            )
        };
        sql(r#""visit":1"#, r#""visit":0.99999999999999999"#);
        assert!(replay().is_err());
        sql(r#""visit":0.99999999999999999"#, r#""visit":1.0"#);
        assert!(replay().is_ok());
    }

    #[test]
    fn n4_sqlite_replay_rejects_near_integer_case_data_and_accepts_exact_exponent() {
        let dir = scratch("store-exact-data").unwrap();
        let files = files_power_for(&dir);
        let int_spec = r#"{"format":"telar.spec/1","name":"int-replay","schemas":{"d":{"kind":"struct","fields":{"count":{"schema":{"kind":"number","integer":true,"min":0}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"check","check":"ci","args":{"count":{"$field":"count"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let spec = InstallationSpec::from_json(int_spec).unwrap();
        let store = SqliteTrailStore::open_granted(files.open_sqlite("d.sqlite").unwrap()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng = Engine::new(
            spec,
            store,
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.open_case(&ProtocolName::new("p").unwrap(), dm(&[("count", json!(1))]))
            .unwrap();
        drop(eng);
        let sql = |from: &str, to: &str| {
            let q = format!(
                "DROP TRIGGER IF EXISTS facts_no_update; UPDATE facts SET payload = replace(payload, '{from}', '{to}') WHERE kind = 'case-opened';"
            );
            Connection::open(dir.join("d.sqlite"))
                .unwrap()
                .execute_batch(&q)
                .unwrap();
        };
        let replay = || {
            let ro = SqliteTrailStore::open_existing_granted(
                files.open_existing_sqlite("d.sqlite").unwrap(),
            )
            .unwrap();
            replay_from_store(&ro, &ValidatorRegistry::new())
        };
        sql(r#""count":1"#, r#""count":1.0000000000000002"#);
        assert!(matches!(replay(), Err(ReplayError::InvalidCaseData { .. })));
        sql(
            r#""count":1.0000000000000002"#,
            r#""count":1.00000000000000001"#,
        );
        assert!(matches!(replay(), Err(ReplayError::Store(_))));
        sql(r#""count":1.00000000000000001"#, r#""count":10e-1"#);
        assert!(replay().is_ok());
    }

    #[test]
    fn f1_typed_case_data_enforces_canonical_number_write_read_replay_contract() {
        let num_spec = r#"{"format":"telar.spec/1","name":"num-replay","schemas":{"d":{"kind":"struct","fields":{"budget":{"schema":{"kind":"number","exclusiveMin":0}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"}},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"check","check":"ci","args":{"budget":{"$field":"budget"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let spec = InstallationSpec::from_json(num_spec).unwrap();
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        assert_eq!(
            JsonNumber::from_u64(9_007_199_254_740_993),
            Err(StrictJsonError::NonCanonicalNumber {
                path: String::new(),
                raw: String::from("9007199254740993"),
            })
        );
        let exact_u64 = JsonNumber::from_u64(9_007_199_254_740_992).unwrap();
        let safe_int = JsonNumber::from_json_integer(JsonInteger::from_u64(42).unwrap());
        for budget in [exact_u64, safe_int] {
            let opened = engine
                .open_case(
                    &ProtocolName::new("work").unwrap(),
                    BTreeMap::from([(String::from("budget"), ExactJson::Number(budget))]),
                )
                .unwrap();
            assert_eq!(opened.entries.len(), 1);
        }
        let rows = engine.store().read_all().unwrap();
        assert_eq!(rows.len(), 2);
        let world = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases().len(), 2);
    }

    #[test]
    fn f2_typed_extension_observation_refuses_non_canonical_and_replays_canonical_sqlite() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let point = ExtensionPoint::parse("input:guild.check").unwrap();
        let digest = InputDigest::parse(&"a".repeat(64)).unwrap();
        let bad = ExtensionObservation::new(
            StepIndex::new(0).unwrap(),
            point.clone(),
            digest.clone(),
            BTreeMap::from([(
                NamespacedName::new("guild.n").unwrap(),
                json!(9_007_199_254_740_993_u64),
            )]),
        );
        assert!(matches!(
            bad,
            Err(TrailError::MalformedPayload { ref message, .. })
                if message.contains("extensions.guild.n") && message.contains("9007199254740993")
        ));
        assert_eq!(engine.store().read_all().unwrap().len(), 0);

        let good = ExtensionObservation::new(
            StepIndex::new(0).unwrap(),
            point,
            digest,
            BTreeMap::from([(
                NamespacedName::new("guild.n").unwrap(),
                json!(9_007_199_254_740_992_u64),
            )]),
        )
        .unwrap();
        engine
            .record_extension_observation(good.clone(), Some(String::from("guild-check")))
            .unwrap();
        let rows = engine.store().read_all().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].payload.as_object().is_some());
        let world = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            world
                .extension_observations()
                .get(&StepIndex::new(0).unwrap()),
            Some(&good)
        );
    }

    struct SqliteDenyGate;

    impl SendGate for SqliteDenyGate {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            if !input.rendered.contains("deny") {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("policy").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    #[test]
    fn delivery_facts_and_send_hook_observation_round_trip_sqlite() {
        let spec_str = r#"{"format":"telar.spec/1","name":"sqlite-deliv","hooks":{"send":"guild.send"},"schemas":{"d":{"kind":"struct","fields":{}},"m":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{},"actions":{},"messages":{"note":{"payload":"m","template":"{{text}}","ack":{"kind":"none"}}},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"done","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"m"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;
        let spec = InstallationSpec::from_json(spec_str).unwrap();
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), Some(Box::new(SqliteDenyGate))),
        )
        .unwrap();
        let cid = engine
            .open_case(&ProtocolName::new("p").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        let sid = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        for text in ["allow", "deny"] {
            let payload =
                BTreeMap::from([(String::from("text"), ExactJson::String(text.to_owned()))]);
            engine
                .send_message(SendMessageRequest {
                    case_id: cid.clone(),
                    seat_id: sid.clone(),
                    to_role: RoleName::new("lead").unwrap(),
                    message_kind: MessageKindName::new("note").unwrap(),
                    payload,
                })
                .unwrap();
        }
        let world = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert!(
            world
                .entries()
                .iter()
                .any(|e| matches!(e.fact(), Fact::MessageDelivered(_)))
        );
        assert!(
            world
                .entries()
                .iter()
                .any(|e| matches!(e.fact(), Fact::MessageWithheld { .. }))
        );
    }

    #[derive(Debug)]
    struct Holds;

    impl CheckEvaluator for Holds {
        fn evaluate(&mut self, _: &EvaluatorId, _: &DataMap) -> Result<Evaluation, EvaluatorError> {
            Ok(Evaluation::pass(None))
        }
    }

    const PLUGIN_SPEC: &str = r#"{"format":"telar.spec/1","name":"method","schemas":{"d":{"kind":"struct","fields":{"count":{"schema":{"kind":"number"}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"vote":{"input":"d","evaluator":"guild.majority"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"check","check":"vote","args":{"count":{"$field":"count"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[test]
    fn check_method_round_trips_and_a_plugin_check_replays_without_its_plugin() {
        let dir = scratch("store-method").unwrap();
        let files = files_power_for(&dir);
        let store = SqliteTrailStore::open_granted(files.open_sqlite("m.sqlite").unwrap()).unwrap();
        let spec = InstallationSpec::from_json(PLUGIN_SPEC).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng = Engine::new(
            spec,
            store,
            clock,
            ValidatorRegistry::new(),
            (Box::new(Holds), None),
        )
        .unwrap();
        eng.open_case(&ProtocolName::new("p").unwrap(), dm(&[("count", json!(2))]))
            .unwrap();
        drop(eng);
        let reopen = || {
            let db = files.open_existing_sqlite("m.sqlite").unwrap();
            SqliteTrailStore::open_existing_granted(db).unwrap()
        };
        let facts = reopen().read_all().unwrap();
        let method = facts.iter().find_map(|e| e.payload.get("method")).unwrap();
        let text = |key: &str| {
            method
                .get(key)
                .and_then(ExactJson::as_str)
                .map(str::to_owned)
        };
        assert_eq!(text("evaluator").as_deref(), Some("guild.majority"));
        let keys: Vec<&str> = method
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["evaluator", "kind"]);
        assert!(replay_from_store(&reopen(), &ValidatorRegistry::new()).is_ok());
        let forge = "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '\"args\":{\"count\":2}', '\"args\":{\"count\":3}') WHERE kind = 'check-observed';";
        Connection::open(dir.join("m.sqlite"))
            .unwrap()
            .execute_batch(forge)
            .unwrap();
        let replayed = replay_from_store(&reopen(), &ValidatorRegistry::new());
        assert!(
            matches!(replayed, Err(ReplayError::UnjustifiedTransition { .. })),
            "{replayed:?}"
        );
    }

    type RawFact = (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static str,
    );

    const VIEW_FACTS: [RawFact; 12] = [
        ("f-1", "case-opened", Some("c1"), "{}"),
        ("f-2", "message-recorded", Some("c1"), "{}"),
        (
            "f-3",
            "message-delivered",
            Some("c1"),
            r#"{"message":"f-2","seat_id":"s-a"}"#,
        ),
        ("f-4", "message-recorded", Some("c1"), "{}"),
        (
            "f-5",
            "message-delivered",
            Some("c1"),
            r#"{"message":"f-4","seat_id":"s-b"}"#,
        ),
        ("f-6", "ack-missed", Some("c1"), r#"{"message":"f-4"}"#),
        (
            "f-7",
            "message-read",
            Some("c1"),
            r#"{"message":"f-2","seat_id":"s-a"}"#,
        ),
        (
            "f-8",
            "child-ended",
            Some("c1"),
            r#"{"child_case_id":"c2"}"#,
        ),
        (
            "f-9",
            "child-ended",
            Some("c1"),
            r#"{"child_case_id":"c3"}"#,
        ),
        ("f-10", "case-opened", Some("c2"), "{}"),
        ("f-11", "seat-bound", None, r#"{"seat_id":"s-a"}"#),
        ("f-12", "seat-bound", None, r#"{"seat_id":"s-z"}"#),
    ];

    fn view_ids(store: &SqliteTrailStore, seat: Option<&str>, upto: u64) -> Vec<String> {
        let cases: BTreeSet<String> = ["c1", "c3"].map(String::from).into();
        let seats: BTreeSet<String> = ["s-a"].map(String::from).into();
        let filter = ViewFilter {
            cases: &cases,
            seats: &seats,
            seat,
            upto,
        };
        let view = store.view(&filter).unwrap();
        view.handle()
            .query_rows("SELECT id FROM facts ORDER BY seq", &[], |row| row.get(0))
            .unwrap()
    }

    fn cells(row: &Row<'_>) -> rusqlite::Result<Vec<String>> {
        let count = row.as_ref().column_count();
        (0..count)
            .map(|i| row.get::<_, SqlValue>(i).map(|v| format!("{v:?}")))
            .collect()
    }

    fn fact_row(store: &SqliteTrailStore, id: &str) -> Vec<Vec<String>> {
        store
            .handle()
            .query_rows("SELECT * FROM facts WHERE id = ?1", &[&id], cells)
            .unwrap()
    }

    #[test]
    fn a_view_copies_only_the_facts_its_reader_may_see_with_every_column() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let db = store.handle();
        db.execute_batch("INSERT INTO spec_artifacts VALUES ('h', '{}', 0)")
            .unwrap();
        for (id, kind, case, payload) in VIEW_FACTS {
            db.execute(
                "INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload) VALUES ('b', ?1, 7, ?2, ?3, 'h', 'src', 'r', 'm', ?4)",
                &[&id, &kind, &case, &payload],
            )
            .unwrap();
        }
        assert_eq!(
            view_ids(&store, Some("s-a"), 12),
            ["f-1", "f-2", "f-3", "f-7", "f-9", "f-11"]
        );
        assert_eq!(view_ids(&store, Some("s-a"), 2), ["f-1"]);
        assert_eq!(view_ids(&store, None, 4), ["f-1", "f-2", "f-3", "f-4"]);
        assert_eq!(
            view_ids(&store, None, 12),
            [
                "f-1", "f-2", "f-3", "f-4", "f-5", "f-6", "f-7", "f-9", "f-11"
            ]
        );
        let cases: BTreeSet<String> = ["c1"].map(String::from).into();
        let none = BTreeSet::new();
        let view = store
            .view(&ViewFilter {
                cases: &cases,
                seats: &none,
                seat: None,
                upto: 12,
            })
            .unwrap();
        assert_eq!(fact_row(&view, "f-1"), fact_row(&store, "f-1"));
    }

    #[test]
    fn select_many_fills_read_model_once_across_multiple_queries() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let tables = [ReadTable {
            name: "items",
            columns: &["id", "val"],
        }];
        let empty = serde_json::Map::new();
        let queries = [
            ("SELECT id FROM items ORDER BY id", &empty),
            ("SELECT COUNT(*) AS n FROM items", &empty),
            ("SELECT val FROM items WHERE id = 'b'", &empty),
        ];
        let mut fill_calls = 0usize;
        let mut fill = |_: &BTreeSet<String>| {
            fill_calls = fill_calls.saturating_add(1);
            Ok(vec![vec![
                vec![json!("a"), json!(1)],
                vec![json!("b"), json!(2)],
            ]])
        };
        let results = store.select_many(&queries, &tables, &mut fill).unwrap();
        assert_eq!(fill_calls, 1);
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].as_ref().unwrap().len(), 2);
        assert_eq!(results[1].as_ref().unwrap()[0]["n"], json!(2));
        assert_eq!(results[2].as_ref().unwrap()[0]["val"], json!(2));
    }
}
