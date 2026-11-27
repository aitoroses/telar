#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CasePhase, CheckOutcome, Engine, EngineError, ReplayError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, ProtocolName, StateName, StepName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::trail::{
        BatchId, Entry, EntryParts, Fact, FactId, MemoryTrailStore, Provenance, StoredSpecArtifact,
        TrailStore,
    };
    use telar_core::world::{ManualClock, TimestampMs};

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn version_data(version: &str) -> DataMap {
        let mut map = BTreeMap::new();
        map.insert(String::from("version"), Value::String(version.to_owned()));
        map
    }

    fn base_spec_json(
        name: &str,
        checks: &Value,
        states: &Value,
        start: &str,
        steps: &Value,
    ) -> Value {
        json!({
            "format": "telar.spec/1",
            "name": name,
            "governedBy": "spec-change",
            "schemas": {
                "release-data": {
                    "kind": "struct",
                    "fields": { "version": { "schema": { "kind": "string", "nonEmpty": true } } }
                }
            },
            "classes": {
                "spec-change": { "authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false }
            },
            "roles": { "owner": { "view": "all" } },
            "checks": checks,
            "actions": {},
            "messages": {},
            "root": "release",
            "protocols": {
                "release": {
                    "states": states,
                    "start": start,
                    "final": ["released"],
                    "data": "release-data",
                    "children": [],
                    "steps": steps
                }
            },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        })
    }

    fn two_step_same_check_spec() -> InstallationSpec {
        let raw = base_spec_json(
            "same-check-steps",
            &json!({ "ci": { "input": "release-data" } }),
            &json!(["queued", "verified", "released"]),
            "queued",
            &json!([
                {
                    "name": "verify", "from": "queued", "to": "verified",
                    "needs": [{ "kind": "check", "check": "ci", "args": { "version": { "$field": "version" } } }],
                    "then": []
                },
                {
                    "name": "ship", "from": "verified", "to": "released",
                    "needs": [{ "kind": "check", "check": "ci", "args": { "version": { "$field": "version" } } }],
                    "then": []
                }
            ]),
        );
        StoredInstallationSpec::from_value(raw).admit().unwrap()
    }

    fn two_check_gate_spec() -> InstallationSpec {
        let raw = base_spec_json(
            "two-check-gate",
            &json!({ "ci": { "input": "release-data" }, "health": { "input": "release-data" } }),
            &json!(["boarded", "released"]),
            "boarded",
            &json!([{
                "name": "ship", "from": "boarded", "to": "released",
                "needs": [
                    { "kind": "check", "check": "ci", "args": { "version": { "$field": "version" } } },
                    { "kind": "check", "check": "health", "args": { "version": { "$field": "version" } } }
                ],
                "then": []
            }]),
        );
        StoredInstallationSpec::from_value(raw).admit().unwrap()
    }

    fn any_check_spec() -> InstallationSpec {
        let raw = base_spec_json(
            "any-check",
            &json!({ "ci": { "input": "release-data" }, "health": { "input": "release-data" } }),
            &json!(["boarded", "released"]),
            "boarded",
            &json!([{
                "name": "ship", "from": "boarded", "to": "released",
                "needs": [{
                    "kind": "any",
                    "of": [
                        { "kind": "check", "check": "ci", "args": { "version": { "$field": "version" } } },
                        { "kind": "check", "check": "health", "args": { "version": { "$field": "version" } } }
                    ]
                }],
                "then": []
            }]),
        );
        StoredInstallationSpec::from_value(raw).admit().unwrap()
    }

    fn make_entry(batch: &str, id: &str, spec: &InstallationSpec, fact: Fact) -> Entry {
        Entry::new(EntryParts {
            seq: None,
            batch_id: BatchId::new(batch).unwrap(),
            id: FactId::new(id).unwrap(),
            at: TimestampMs::new(1_000),
            spec_version: spec.version().cases().clone(),
            provenance: Provenance::engine("test"),
            fact,
        })
    }

    fn store_with_opened(
        spec: &InstallationSpec,
        case_id: &CaseId,
        version: &str,
    ) -> MemoryTrailStore {
        let mut store = MemoryTrailStore::new();
        store
            .put_spec_artifact(
                spec.version().cases(),
                spec.cases().canonical_cases_json(),
                TimestampMs::new(0),
            )
            .unwrap();
        let open = make_entry(
            "b-1",
            "f-1",
            spec,
            Fact::CaseOpened {
                case_id: case_id.clone(),
                protocol: ProtocolName::new("release").unwrap(),
                parent: None,
                data: version_data(version),
            },
        );
        store.append_batch(&[open]).unwrap();
        store
    }

    fn ci_obs(case_id: &CaseId, version: &str) -> Fact {
        Fact::CheckObserved {
            case_id: case_id.clone(),
            check: CheckId::new("ci").unwrap(),
            args: version_data(version),
            ok: true,
            hint: None,
        }
    }

    fn step_fact(case_id: &CaseId, step: &str, from: &str, to: &str, visit: u64) -> Fact {
        Fact::StepTaken {
            case_id: case_id.clone(),
            step: StepName::new(step).unwrap(),
            from: StateName::new(from).unwrap(),
            to: StateName::new(to).unwrap(),
            visit,
        }
    }

    #[test]
    fn f18_three_fact_batch_reusing_previous_visit_observation_is_rejected() {
        let spec = two_step_same_check_spec();
        let c1 = CaseId::new("c-000001").unwrap();
        let mut store = store_with_opened(&spec, &c1, "1.0.0");
        store
            .append_batch(&[
                make_entry("b-2", "f-2", &spec, ci_obs(&c1, "1.0.0")),
                make_entry(
                    "b-2",
                    "f-3",
                    &spec,
                    step_fact(&c1, "verify", "queued", "verified", 1),
                ),
                make_entry(
                    "b-2",
                    "f-4",
                    &spec,
                    step_fact(&c1, "ship", "verified", "released", 2),
                ),
            ])
            .unwrap();
        let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedTransition { ref step, .. } if step == "ship"),
            "expected UnjustifiedTransition on ship, got {err:?}"
        );
    }

    #[test]
    fn f18_positive_fresh_observation_after_first_step_passes() {
        let spec = two_step_same_check_spec();
        let c1 = CaseId::new("c-000001").unwrap();
        let mut store = store_with_opened(&spec, &c1, "1.0.0");
        store
            .append_batch(&[
                make_entry("b-2", "f-2", &spec, ci_obs(&c1, "1.0.0")),
                make_entry(
                    "b-2",
                    "f-3",
                    &spec,
                    step_fact(&c1, "verify", "queued", "verified", 1),
                ),
                make_entry("b-2", "f-4", &spec, ci_obs(&c1, "1.0.0")),
                make_entry(
                    "b-2",
                    "f-5",
                    &spec,
                    step_fact(&c1, "ship", "verified", "released", 2),
                ),
                make_entry(
                    "b-2",
                    "f-6",
                    &spec,
                    Fact::CaseClosed {
                        case_id: c1.clone(),
                        state: StateName::new("released").unwrap(),
                    },
                ),
            ])
            .unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let snap = world.cases().get(&c1).unwrap();
        assert_eq!(snap.state().as_str(), "released");
        assert_eq!(snap.phase(), CasePhase::Closed);
        assert_eq!(snap.visit(), 2);
    }

    #[test]
    fn f18_two_check_gate_uses_latest_observation_and_does_not_move_after_retraction() {
        let spec = two_check_gate_spec();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let proto = ProtocolName::new("release").unwrap();
        let case_id = engine
            .open_case(&proto, version_data("1.0.0"))
            .unwrap()
            .case_id;
        let ci = CheckId::new("ci").unwrap();
        let health = CheckId::new("health").unwrap();
        let args = version_data("1.0.0");

        engine
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        engine
            .observe_check(&ci, &args, CheckOutcome::Failed, None)
            .unwrap();
        engine
            .observe_check(&health, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(
            engine.snapshot(&case_id).unwrap().state().as_str(),
            "boarded"
        );
        assert_eq!(engine.snapshot(&case_id).unwrap().phase(), CasePhase::Open);

        engine
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(
            engine.snapshot(&case_id).unwrap().state().as_str(),
            "released"
        );
        assert_eq!(
            engine.snapshot(&case_id).unwrap().phase(),
            CasePhase::Closed
        );
        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &engine.snapshots());
    }

    #[test]
    fn f18_unjustified_step_and_impossible_step_are_rejected() {
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let c1 = CaseId::new("c-000001").unwrap();
        let store = store_with_opened(&spec, &c1, "1.0.0");

        let mut unjustified = store.clone();
        unjustified
            .append_batch(&[make_entry(
                "b-2",
                "f-2",
                &spec,
                step_fact(&c1, "verify-ci", "boarded", "verified", 1),
            )])
            .unwrap();
        let err1 = replay_from_store(&unjustified, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err1, ReplayError::UnjustifiedTransition { .. }));

        let mut impossible = store;
        impossible
            .append_batch(&[make_entry(
                "b-2",
                "f-2",
                &spec,
                step_fact(&c1, "verify-health", "verified", "released", 1),
            )])
            .unwrap();
        let err2 = replay_from_store(&impossible, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err2, ReplayError::ImpossibleTransition { .. }));
    }

    fn fast_release_variant_spec() -> InstallationSpec {
        let mut raw_b: Value = serde_json::from_str(GATED_SPEC).unwrap();
        raw_b["protocols"]["release"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "fast-release", "from": "boarded", "to": "released",
                "needs": [{ "kind": "check", "check": "release.ci-green", "args": { "version": { "$field": "version" } } }],
                "then": []
            }));
        StoredInstallationSpec::from_value(raw_b).admit().unwrap()
    }

    #[test]
    fn f4_two_artifact_replay_and_pinned_version_mismatch() {
        let spec_a = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let spec_b = fast_release_variant_spec();
        let c1 = CaseId::new("c-000001").unwrap();
        let c2 = CaseId::new("c-000002").unwrap();
        let mut store = store_with_opened(&spec_a, &c1, "1.0.0");
        store
            .put_spec_artifact(
                spec_b.version().cases(),
                spec_b.cases().canonical_cases_json(),
                TimestampMs::new(1),
            )
            .unwrap();
        store
            .append_batch(&[make_entry(
                "b-2",
                "f-2",
                &spec_b,
                Fact::CaseOpened {
                    case_id: c2.clone(),
                    protocol: ProtocolName::new("release").unwrap(),
                    parent: None,
                    data: version_data("2.0.0"),
                },
            )])
            .unwrap();
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().len(), 2);
        assert_eq!(
            replayed.cases().get(&c1).unwrap().spec_version(),
            spec_a.version().cases()
        );
        assert_eq!(
            replayed.cases().get(&c2).unwrap().spec_version(),
            spec_b.version().cases()
        );

        store
            .append_batch(&[make_entry(
                "b-3",
                "f-3",
                &spec_b,
                step_fact(&c1, "fast-release", "boarded", "released", 1),
            )])
            .unwrap();
        let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err, ReplayError::PinnedVersionMismatch { .. }));
    }

    #[test]
    fn split_batch_and_tampered_artifact_hash_are_rejected() {
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let c1 = CaseId::new("c-000001").unwrap();
        let c2 = CaseId::new("c-000002").unwrap();
        let mut store = store_with_opened(&spec, &c1, "1.0.0");
        store
            .append_batch(&[
                make_entry(
                    "b-2",
                    "f-2",
                    &spec,
                    Fact::CaseOpened {
                        case_id: c2,
                        protocol: ProtocolName::new("release").unwrap(),
                        parent: None,
                        data: version_data("2.0.0"),
                    },
                ),
                make_entry(
                    "b-1",
                    "f-3",
                    &spec,
                    Fact::CaseCancelled {
                        case_id: c1,
                        reason: String::from("split"),
                    },
                ),
            ])
            .unwrap();
        assert!(matches!(
            replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err(),
            ReplayError::SplitBatch { .. }
        ));

        let mut tampered = MemoryTrailStore::new();
        tampered.put_raw_artifact_for_replay(StoredSpecArtifact {
            cases_hash: spec.version().cases().as_str().to_owned(),
            canonical_json: String::from("{\"tampered\":true}"),
            stored_at_ms: 0,
        });
        assert!(matches!(
            replay_from_store(&tampered, &ValidatorRegistry::new()).unwrap_err(),
            ReplayError::ArtifactHashMismatch { .. }
        ));
    }

    #[test]
    fn any_check_step_advances_on_either_branch_and_replays() {
        let mut engine = Engine::new(
            any_check_spec(),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let proto = ProtocolName::new("release").unwrap();
        let c1 = engine
            .open_case(&proto, version_data("1.0.0"))
            .unwrap()
            .case_id;
        let health = CheckId::new("health").unwrap();
        engine
            .observe_check(&health, &version_data("1.0.0"), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(engine.snapshot(&c1).unwrap().state().as_str(), "released");
        assert_eq!(engine.snapshot(&c1).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &engine.snapshots());
    }

    #[test]
    fn check_gated_lifecycle_invalid_open_cancel_and_replay() {
        let spec = InstallationSpec::from_json(GATED_SPEC).unwrap();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::parse_iso_utc("2026-01-01T00:00:00Z").unwrap()),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let proto = ProtocolName::new("release").unwrap();
        let mut bad_data = BTreeMap::new();
        bad_data.insert(String::from("version"), json!(123));
        let err = engine.open_case(&proto, bad_data).unwrap_err();
        assert_eq!(err.code(), "INVALID_CASE_DATA");
        assert!(
            matches!(err, EngineError::InvalidCaseData { ref field, .. } if field == "version")
        );
        assert_eq!(engine.store().read_all().unwrap().len(), 0);

        let r1 = engine
            .open_case(&proto, version_data("1.0.0"))
            .unwrap()
            .case_id;
        let ci = CheckId::new("release.ci-green").unwrap();
        let health = CheckId::new("release.health-ok").unwrap();
        assert_eq!(
            engine
                .observe_check(&ci, &version_data("9.9.9"), CheckOutcome::Passed, None)
                .unwrap()
                .len(),
            0
        );
        engine.clock_mut().advance_ms(5_000).unwrap();
        engine
            .observe_check(&ci, &version_data("1.0.0"), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(engine.snapshot(&r1).unwrap().state().as_str(), "verified");
        engine
            .observe_check(&health, &version_data("1.0.0"), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(engine.snapshot(&r1).unwrap().phase(), CasePhase::Closed);

        let r2 = engine
            .open_case(&proto, version_data("1.1.0"))
            .unwrap()
            .case_id;
        engine
            .cancel_case(&r2, String::from("superseded by hotfix"))
            .unwrap();
        assert_eq!(engine.snapshot(&r2).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(engine.awaited_checks().len(), 0);
        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &engine.snapshots());
    }
}
