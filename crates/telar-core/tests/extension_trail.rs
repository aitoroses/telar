#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::collections::BTreeMap;
    use telar_core::case::{Engine, EngineError, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CasesHash, InstallationSpec, Namespace, NamespacedName, ValidatorRegistry,
        parse_exact_json, parse_strict_json, validate_json_schema,
    };
    use telar_core::trail::{
        Entry, ExtensionObservation, ExtensionOutput, ExtensionPoint, Fact, InputDigest, Seq,
        StepIndex, StoreError, StoredEntry, StoredProvenance, StoredSpecArtifact, TrailError,
        TrailStore,
    };
    use telar_core::world::{AllowedCommand, ManualClock, TimestampMs};

    const STDIO_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.stdio.v1.schema.json");
    const STDIO_FRAMES_JSON: &str =
        include_str!("../../../docs/design/examples/t4a-stdio-frames.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    #[derive(Default)]
    struct MemStore(Vec<StoredSpecArtifact>, Vec<StoredEntry>);

    impl TrailStore for MemStore {
        fn put_spec_artifact(
            &mut self,
            cases_hash: &CasesHash,
            canonical_cases_json: &str,
            stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.0.push(StoredSpecArtifact {
                cases_hash: cases_hash.as_str().to_owned(),
                canonical_json: canonical_cases_json.to_owned(),
                stored_at_ms: stored_at.as_i64(),
            });
            Ok(())
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.0.clone())
        }
        fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            entries
                .iter()
                .map(|entry| {
                    let seq = u64::try_from(self.1.len()).map_or(0, |n| n.saturating_add(1));
                    let mut stored = entry.to_stored();
                    stored.seq = Some(seq);
                    self.1.push(stored);
                    Ok(Seq::new(seq))
                })
                .collect()
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.1.clone())
        }
        fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self
                .1
                .iter()
                .filter(|e| e.seq > Some(after.as_u64()))
                .cloned()
                .collect())
        }
    }

    fn sample_observation(step: u64) -> ExtensionObservation {
        let point = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest =
            InputDigest::from_call(&json!({"kind": "guild.config-check", "b": 1, "a": 2}), None)
                .unwrap();
        let entries = BTreeMap::from([(
            NamespacedName::new("guild.config-errors").unwrap(),
            json!([]),
        )]);
        ExtensionObservation::new(StepIndex::new(step), point, digest, entries).unwrap()
    }

    #[test]
    fn stdio_v1_schema_matches_all_valid_and_invalid_frame_fixtures() {
        let schema = parse_strict_json(STDIO_SCHEMA_JSON).unwrap();
        let fixtures = parse_exact_json(STDIO_FRAMES_JSON).unwrap();
        let valid = fixtures.get("validFrames").unwrap().as_array().unwrap();
        assert_ne!(valid, []);
        for case in valid {
            let name = case.get("name").unwrap().as_str().unwrap();
            let errs = validate_json_schema(&schema, &[], case.get("frame").unwrap());
            assert!(errs.is_empty(), "valid fixture {name} failed: {errs:?}");
        }
        let invalid = fixtures.get("invalidFrames").unwrap().as_array().unwrap();
        assert_ne!(invalid, []);
        for case in invalid {
            let name = case.get("name").unwrap().as_str().unwrap();
            let errs = validate_json_schema(&schema, &[], case.get("frame").unwrap());
            assert!(
                !errs.is_empty(),
                "invalid fixture {name} unexpectedly passed"
            );
        }
    }

    #[test]
    fn extension_types_and_allowed_command_enforce_invariants() {
        assert!(Namespace::new("guild").is_ok());
        assert!(Namespace::new("Guild").is_err() && Namespace::new("a.b").is_err());
        let nn = NamespacedName::new("guild.config-check").unwrap();
        assert_eq!(
            (nn.namespace().as_str(), nn.name()),
            ("guild", "config-check")
        );
        assert!(NamespacedName::new("guild.a.b").is_err());
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        assert_eq!(pt.to_string(), "input:guild.config-check");
        assert!(ExtensionPoint::parse("guild.config-check").is_err());

        let foreign = BTreeMap::from([(NamespacedName::new("other.key").unwrap(), json!(1))]);
        assert!(ExtensionOutput::new(pt.namespace(), foreign.clone()).is_err());
        let d1 = InputDigest::from_call(&json!({"b": 1, "a": 2}), None).unwrap();
        let d2 = InputDigest::from_call(&json!({"a": 2, "b": 1}), None).unwrap();
        assert_eq!(d1, d2);
        assert!(ExtensionObservation::new(StepIndex::new(0), pt, d1, foreign).is_err());

        assert!(
            AllowedCommand::new("", vec![]).is_err()
                && AllowedCommand::new(" node", vec![]).is_err()
        );
        let cmd = AllowedCommand::new("node", vec![String::from("p.js")]).unwrap();
        assert!(cmd.matches("node", &[String::from("p.js")]));
        assert!(!cmd.matches("node", &[String::from("q.js")]));
    }

    #[test]
    fn stored_entry_enforces_nullable_case_id_and_extension_payload_shape() {
        let obs = sample_observation(0);
        let base = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: None,
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: Some(String::from("guild-config")),
                method: String::from("extension-observed"),
            },
            kind: String::from("extension-observed"),
            payload: Fact::ExtensionObserved(obs.clone()).to_payload_value(),
        };
        let checked = base.clone().check().unwrap();
        assert_eq!(checked.fact().case_id(), None);
        assert_eq!(checked.fact(), &Fact::ExtensionObserved(obs));

        let mut with_case = base.clone();
        with_case.case_id = Some(String::from("c-000001"));
        assert_eq!(with_case.check().unwrap_err(), TrailError::CaseIdMismatch);

        for bad_payload in [
            json!({"step_index": 0, "point": "input:guild.config-check", "input_digest": "a".repeat(64), "extensions": {}, "extra": 1}),
            json!({"step_index": 1.5, "point": "input:guild.config-check", "input_digest": "a".repeat(64), "extensions": {}}),
            json!({"step_index": 0, "point": "bad-point", "input_digest": "a".repeat(64), "extensions": {}}),
            json!({"step_index": 0, "point": "input:guild.config-check", "input_digest": "a".repeat(64), "extensions": {"other.x": 1}}),
        ] {
            let mut tampered = base.clone();
            tampered.payload = bad_payload;
            assert!(matches!(
                tampered.check().unwrap_err(),
                TrailError::MalformedPayload { .. }
            ));
        }
    }

    #[test]
    fn engine_record_extension_observation_replays_and_rejects_duplicate_step() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut engine = Engine::new(
            spec,
            MemStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let obs = sample_observation(0);
        let entry = engine
            .record_extension_observation(obs.clone(), Some(String::from("guild-config")))
            .unwrap();
        assert_eq!(
            (entry.seq(), entry.provenance().reference()),
            (Some(Seq::new(1)), Some("guild-config"))
        );
        assert_eq!(
            engine.extension_observations().get(&StepIndex::new(0)),
            Some(&obs)
        );
        let dup = engine
            .record_extension_observation(obs.clone(), None)
            .unwrap_err();
        assert!(matches!(
            dup,
            EngineError::Replay(ReplayError::DuplicateExtensionObservation { step_index: 0 })
        ));
        let replayed = replay_from_store(engine.store(), engine.validators()).unwrap();
        assert_eq!(
            replayed.extension_observations().get(&StepIndex::new(0)),
            Some(&obs)
        );
    }
}
