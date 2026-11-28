#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use telar_core::case::{CasePhase, CheckOutcome, Engine, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, InstallationSpec, NamespacedName, ProtocolName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::{
        Entry, ExtensionObservation, ExtensionPoint, InputDigest, StepIndex, StoreError,
        StoredEntry, StoredProvenance, TrailStore,
    };
    use telar_core::world::{GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn files_power_for(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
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

    #[test]
    fn two_artifact_restart_replay_and_cross_artifact_rejection_via_checked_entry() {
        let dir = scratch("store-two-art").unwrap();
        let files = files_power_for(&dir);
        let spec_a = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut spec_b_val: Value = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        spec_b_val["name"] = json!("check-gated-release-v2");
        let spec_b = StoredInstallationSpec::from_json_str(&spec_b_val.to_string())
            .unwrap()
            .admit()
            .unwrap();
        let db = files.open_sqlite("multi.sqlite").unwrap();
        let mut store = SqliteTrailStore::open_granted(db).unwrap();
        store
            .put_spec_artifact(
                spec_b.cases().cases_hash(),
                spec_b.cases().canonical_cases_json(),
                TimestampMs::new(100),
            )
            .unwrap();
        let mut engine = Engine::new(
            spec_a,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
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
        let int_spec = r#"{"format":"telar.spec/1","name":"int-replay","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"count":{"schema":{"kind":"number","integer":true,"min":0}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"check","check":"ci","args":{"count":{"$field":"count"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let spec = InstallationSpec::from_json(int_spec).unwrap();
        let store = SqliteTrailStore::open_granted(files.open_sqlite("d.sqlite").unwrap()).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        engine
            .open_case(&ProtocolName::new("p").unwrap(), dm(&[("count", json!(1))]))
            .unwrap();
        drop(engine);

        let sql = |from: &str, to: &str| {
            let raw = Connection::open(dir.join("d.sqlite")).unwrap();
            raw.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS facts_no_update; UPDATE facts SET payload = replace(payload, '{from}', '{to}') WHERE kind = 'case-opened';"
            ))
            .unwrap();
        };
        let replay = || {
            let ro = files.open_existing_sqlite("d.sqlite").unwrap();
            replay_from_store(
                &SqliteTrailStore::open_existing_granted(ro).unwrap(),
                &ValidatorRegistry::new(),
            )
        };
        sql(r#""count":1"#, r#""count":1.00000000000000001"#);
        assert!(matches!(replay(), Err(ReplayError::InvalidCaseData { .. })));
        sql(r#""count":1.00000000000000001"#, r#""count":10e-1"#);
        assert!(replay().is_ok());
    }
}
