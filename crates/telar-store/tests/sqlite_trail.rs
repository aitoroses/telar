#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::path::Path;
    use telar_core::case::{CasePhase, CheckOutcome, Engine, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, ProtocolName, StateName, StepName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::trail::{
        BatchId, Entry, EntryParts, Fact, FactId, Provenance, TrailError, TrailStore,
    };
    use telar_core::world::{GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn files_power_for(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn version_data(version: &str) -> DataMap {
        let mut map = BTreeMap::new();
        map.insert(String::from("version"), Value::String(version.to_owned()));
        map
    }

    fn fast_release_spec() -> InstallationSpec {
        let mut raw: Value = serde_json::from_str(GATED_SPEC).unwrap();
        raw["protocols"]["release"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "fast-release", "from": "boarded", "to": "released",
                "needs": [{ "kind": "check", "check": "release.ci-green", "args": { "version": { "$field": "version" } } }],
                "then": []
            }));
        StoredInstallationSpec::from_value(raw).admit().unwrap()
    }

    #[test]
    fn sqlite_refuses_update_delete_and_insert_or_replace_on_facts_and_artifacts() {
        let dir = scratch("sqlite-append-only").unwrap();
        let power = files_power_for(&dir);
        let store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let proto = ProtocolName::new("release").unwrap();
        let opened = engine.open_case(&proto, version_data("1.0.0")).unwrap();
        let orig_seq = opened.entries[0].seq().unwrap().as_u64();
        let orig_seq_i64 = i64::try_from(orig_seq).unwrap();
        drop(engine);

        let raw = Connection::open(dir.join("trail.sqlite")).unwrap();
        raw.execute_batch("PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;")
            .unwrap();
        assert!(
            raw.execute(
                "UPDATE facts SET kind = 'tampered' WHERE seq = ?1",
                [orig_seq_i64]
            )
            .is_err()
        );
        assert!(
            raw.execute("DELETE FROM facts WHERE seq = ?1", [orig_seq_i64])
                .is_err()
        );
        assert!(
            raw.execute(
                "INSERT OR REPLACE INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload)
                 SELECT batch_id, id, at_ms, 'tampered', case_id, spec_version, source, ref, method, '{}' FROM facts WHERE seq = ?1",
                [orig_seq_i64],
            )
            .is_err()
        );
        assert!(
            raw.execute("UPDATE spec_artifacts SET canonical_json = '{}'", [])
                .is_err()
        );
        assert!(raw.execute("DELETE FROM spec_artifacts", []).is_err());

        let reopened =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        let rows = reopened.read_all().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].seq, Some(orig_seq));
        assert_eq!(rows[0].kind, "case-opened");
    }

    fn append_second_spec_case(power: &FilesPower, spec_b: &InstallationSpec, r2: &CaseId) {
        let mut store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        store
            .put_spec_artifact(
                spec_b.version().cases(),
                spec_b.cases().canonical_cases_json(),
                TimestampMs::new(200),
            )
            .unwrap();
        let open_b = Entry::new(EntryParts {
            seq: None,
            batch_id: BatchId::new("b-000002").unwrap(),
            id: FactId::new("f-000002").unwrap(),
            at: TimestampMs::new(200),
            spec_version: spec_b.version().cases().clone(),
            provenance: Provenance::engine("open"),
            fact: Fact::CaseOpened {
                case_id: r2.clone(),
                protocol: ProtocolName::new("release").unwrap(),
                parent: None,
                data: version_data("2.0.0"),
            },
        });
        store.append_batch(&[open_b]).unwrap();
    }

    #[test]
    fn two_artifact_restart_replay_and_cross_artifact_rejection_on_sqlite() {
        let dir = scratch("two-artifact").unwrap();
        let power = files_power_for(&dir);
        let spec_a = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let spec_b = fast_release_spec();

        let r1 = {
            let store =
                SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
            let mut eng = Engine::new(
                spec_a,
                store,
                ManualClock::new(TimestampMs::new(100)),
                ValidatorRegistry::new(),
            )
            .unwrap();
            eng.open_case(
                &ProtocolName::new("release").unwrap(),
                version_data("1.0.0"),
            )
            .unwrap()
            .case_id
        };
        let r2 = CaseId::new("c-000002").unwrap();
        append_second_spec_case(&power, &spec_b, &r2);

        let mut store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().len(), 2);
        assert_eq!(replayed.cases().get(&r1).unwrap().phase(), CasePhase::Open);
        assert_eq!(replayed.cases().get(&r2).unwrap().phase(), CasePhase::Open);

        let cross = Entry::new(EntryParts {
            seq: None,
            batch_id: BatchId::new("b-000003").unwrap(),
            id: FactId::new("f-000003").unwrap(),
            at: TimestampMs::new(300),
            spec_version: spec_b.version().cases().clone(),
            provenance: Provenance::engine("tamper"),
            fact: Fact::StepTaken {
                case_id: r1,
                step: StepName::new("fast-release").unwrap(),
                from: StateName::new("boarded").unwrap(),
                to: StateName::new("released").unwrap(),
                visit: 1,
            },
        });
        store.append_batch(&[cross]).unwrap();
        let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err, ReplayError::PinnedVersionMismatch { .. }));
    }

    #[test]
    fn malformed_sqlite_row_is_rejected_at_a7_boundary_during_replay() {
        let dir = scratch("malformed-row").unwrap();
        let power = files_power_for(&dir);
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let hash = spec.version().cases().as_str().to_owned();
        let mut store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        store
            .put_spec_artifact(
                spec.version().cases(),
                spec.cases().canonical_cases_json(),
                TimestampMs::new(0),
            )
            .unwrap();
        drop(store);

        let raw = Connection::open(dir.join("trail.sqlite")).unwrap();
        raw.execute(
            "INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload)
             VALUES ('b-1', 'f-1', 100, 'case-opened', 'c-1', ?1, 'engine', NULL, 'open', '{\"bad\":true}')",
            [hash],
        )
        .unwrap();
        drop(raw);

        let reopened =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        let err = replay_from_store(&reopened, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(
            err,
            ReplayError::InvalidTrailEntry(TrailError::MalformedPayload { .. })
        ));
    }

    #[test]
    fn in_memory_sqlite_runs_engine_and_replays_cleanly() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let mut engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let proto = ProtocolName::new("release").unwrap();
        let r1 = engine
            .open_case(&proto, version_data("1.0.0"))
            .unwrap()
            .case_id;
        let ci = CheckId::new("release.ci-green").unwrap();
        let health = CheckId::new("release.health-ok").unwrap();
        engine
            .observe_check(&ci, &version_data("1.0.0"), CheckOutcome::Passed, None)
            .unwrap();
        engine
            .observe_check(&health, &version_data("1.0.0"), CheckOutcome::Passed, None)
            .unwrap();
        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&r1).unwrap().phase(),
            CasePhase::Closed
        );
        assert_eq!(replayed.cases(), &engine.snapshots());
    }
}
