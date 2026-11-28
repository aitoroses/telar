#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::path::Path;
    use telar_core::case::{CasePhase, CheckOutcome, Engine, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, InstallationSpec, ProtocolName, StoredInstallationSpec,
        ValidatorRegistry,
    };
    use telar_core::trail::{
        BoundResolution, Entry, StoreError, StoredEntry, StoredProvenance, TrailError, TrailStore,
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
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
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
            payload: json!({ "case_id": case_id, "reason": "cross-version" }),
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
        let spec_b = StoredInstallationSpec::from_value(spec_b_val)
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

    const BOUND_PARITY_JSON: &str =
        include_str!("../../../docs/design/examples/bound-resolution-parity.json");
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
        "bound-limit-reached|c-1|{\"case_id\":\"c-1\",\"bound\":{\"kind\":\"shared\",\"name\":\"exchanges\"},\"step\":\"talk\",\"limit\":2,\"owner_role\":\"lead\"}\n",
        "bound-resolved|c-1|{\"case_id\":\"c-1\",\"bound\":{\"kind\":\"inline\",\"step\":\"talk\"},\"step\":\"talk\",\"resolution\":\"hold\",\"note\":\"keep open\"}\n",
        "check-observed|c-1|{\"case_id\":\"c-1\",\"check\":\"release.ci-green\",\"args\":{\"version\":\"1\"},\"ok\":true}\n",
        "step-taken|c-1|{\"case_id\":\"c-1\",\"step\":\"verify-ci\",\"from\":\"boarded\",\"to\":\"verified\",\"visit\":1}\n",
        "case-closed|c-1|{\"case_id\":\"c-1\",\"state\":\"released\"}\n",
        "case-cancelled|c-2|{\"case_id\":\"c-2\",\"reason\":\"stopped\"}\n",
        "child-ended|c-1|{\"parent_case_id\":\"c-1\",\"child_case_id\":\"c-2\",\"protocol\":\"release\",\"outcome\":\"cancelled\"}\n",
    );

    #[test]
    fn t5a_all_fact_variants_round_trip_and_bound_parity() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let (hash, cases_json) = (
            spec.cases().cases_hash(),
            spec.cases().canonical_cases_json(),
        );
        let mut store = SqliteTrailStore::open_in_memory().unwrap();
        store
            .put_spec_artifact(hash, cases_json, TimestampMs::new(1))
            .unwrap();
        let prov = StoredProvenance {
            source: "engine".into(),
            r#ref: None,
            method: "test".into(),
        };
        let checked: Vec<Entry> = T5A_TRAIL_LINES
            .lines()
            .enumerate()
            .map(|(i, line)| {
                let mut p = line.splitn(3, '|');
                let (k, c, raw) = (p.next().unwrap(), p.next().unwrap(), p.next().unwrap());
                StoredEntry {
                    seq: None,
                    batch_id: "b-1".into(),
                    id: format!("f-{i:06}"),
                    at_ms: 10,
                    spec_version: hash.as_str().into(),
                    case_id: (c != "-").then(|| c.into()),
                    provenance: prov.clone(),
                    kind: k.into(),
                    payload: serde_json::from_str(raw).unwrap(),
                }
                .check()
                .unwrap()
            })
            .collect();
        store.append_batch(&checked).unwrap();
        let reloaded = store.read_all().unwrap();
        assert_eq!(reloaded.len(), checked.len());
        for (orig, raw) in checked.iter().zip(reloaded) {
            assert_eq!(raw.check().unwrap().fact(), orig.fact());
        }
        let mut bad = checked[5].to_stored();
        bad.case_id = Some("c-1".into());
        assert_eq!(bad.check().unwrap_err(), TrailError::CaseIdMismatch);
    }

    #[test]
    fn t5a_bound_resolution_parity() {
        let doc: Value = serde_json::from_str(BOUND_PARITY_JSON).unwrap();
        for item in doc["valid"].as_array().unwrap() {
            let parsed = BoundResolution::from_value(&item["payload"]).unwrap();
            assert_eq!(parsed.kind().as_str(), item["expectedKind"]);
            assert_eq!(parsed.note().as_str(), item["expectedNote"]);
        }
        for item in doc["invalid"].as_array().unwrap() {
            assert!(BoundResolution::from_value(&item["payload"]).is_err());
        }
    }
}
