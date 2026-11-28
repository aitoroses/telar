#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::collections::BTreeMap;
    use telar_core::case::{Engine, EngineError, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CasesHash, InstallationSpec, JsonInteger, Namespace, NamespacedName, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::trail::{
        Entry, ExtensionObservation, ExtensionOutcome, ExtensionOutput, ExtensionPoint, Fact,
        InputDigest, Seq, StepIndex, StoreError, StoredEntry, StoredProvenance, StoredSpecArtifact,
        TrailError, TrailStore,
    };
    use telar_core::world::{AllowedCommand, ManualClock, NoEvaluators, TimestampMs};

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
                    Ok(Seq::new(seq).unwrap())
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
        ExtensionObservation::new(StepIndex::new(step).unwrap(), point, digest, entries).unwrap()
    }

    #[test]
    fn extension_types_and_allowed_command_enforce_invariants() {
        assert!(Namespace::new("guild").is_ok());
        assert!(Namespace::new("Guild").is_err() && Namespace::new("a.b").is_err());
        assert!(StepIndex::new(JsonInteger::MAX).is_some());
        assert!(StepIndex::new(JsonInteger::MAX + 1).is_none());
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
        let s0 = StepIndex::new(0).unwrap();
        assert!(ExtensionObservation::new(s0, pt.clone(), d1.clone(), foreign).is_err());
        assert!(
            ExtensionObservation::new_error(s0, pt, d1, String::new(), String::from("msg"))
                .is_err()
        );

        assert!(
            AllowedCommand::new("", vec![]).is_err()
                && AllowedCommand::new(" node", vec![]).is_err()
        );
        let cmd = AllowedCommand::new("node", vec![String::from("p.js")]).unwrap();
        assert!(cmd.matches("node", &[String::from("p.js")]));
        assert!(!cmd.matches("node", &[String::from("q.js")]));
    }

    fn bad_extension_payloads(d: &str) -> [String; 7] {
        [
            format!(
                r#"{{"step_index":0,"point":"input:guild.config-check","input_digest":"{d}","extensions":{{}},"extra":1}}"#
            ),
            format!(
                r#"{{"step_index":1.5,"point":"input:guild.config-check","input_digest":"{d}","extensions":{{}}}}"#
            ),
            format!(
                r#"{{"step_index":0.9999999999999999,"point":"input:guild.config-check","input_digest":"{d}","extensions":{{}}}}"#
            ),
            format!(
                r#"{{"step_index":0,"point":"bad-point","input_digest":"{d}","extensions":{{}}}}"#
            ),
            format!(
                r#"{{"step_index":0,"point":"input:guild.config-check","input_digest":"{d}","extensions":{{"other.x":1}}}}"#
            ),
            format!(
                r#"{{"step_index":0,"point":"input:guild.config-check","input_digest":"{d}","extensions":{{}},"error":{{"code":"BAD","message":"m"}}}}"#
            ),
            format!(
                r#"{{"step_index":0,"point":"input:guild.config-check","input_digest":"{d}","error":{{"code":"","message":"m"}}}}"#
            ),
        ]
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
            payload: Fact::ExtensionObserved(obs.clone()).to_payload_exact(),
        };
        let checked = base.clone().check().unwrap();
        assert_eq!(checked.fact().case_id(), None);
        assert_eq!(checked.fact(), &Fact::ExtensionObserved(obs));

        let mut with_case = base.clone();
        with_case.case_id = Some(String::from("c-000001"));
        assert_eq!(with_case.check().unwrap_err(), TrailError::CaseIdMismatch);

        let digest = "a".repeat(64);
        let mut integral = base.clone();
        integral.payload = parse_exact_json(&format!(
            r#"{{"step_index":1.0,"point":"input:guild.config-check","input_digest":"{digest}","error":{{"code":"BAD","message":"failed"}}}}"#
        ))
        .unwrap();
        let Fact::ExtensionObserved(err_obs) = integral.check().unwrap().fact().clone() else {
            panic!("expected ExtensionObserved");
        };
        assert_eq!(err_obs.step_index(), StepIndex::new(1).unwrap());
        assert_eq!(
            err_obs.outcome(),
            &ExtensionOutcome::Error {
                code: String::from("BAD"),
                message: String::from("failed"),
            }
        );

        for raw in bad_extension_payloads(&digest) {
            let mut tampered = base.clone();
            tampered.payload = parse_exact_json(&raw).unwrap();
            assert!(
                matches!(
                    tampered.check().unwrap_err(),
                    TrailError::MalformedPayload { .. }
                ),
                "expected MalformedPayload for {raw}"
            );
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
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let obs = sample_observation(0);
        let entry = engine
            .record_extension_observation(obs.clone(), Some(String::from("guild-config")))
            .unwrap();
        assert_eq!(
            (entry.seq(), entry.provenance().reference()),
            (Some(Seq::new(1).unwrap()), Some("guild-config"))
        );
        let s0 = StepIndex::new(0).unwrap();
        assert_eq!(engine.extension_observations().get(&s0), Some(&obs));
        let dup = engine
            .record_extension_observation(obs.clone(), None)
            .unwrap_err();
        assert!(matches!(
            dup,
            EngineError::Replay(ReplayError::DuplicateExtensionObservation { step_index: 0 })
        ));
        let replayed = replay_from_store(engine.store(), engine.validators()).unwrap();
        assert_eq!(replayed.extension_observations().get(&s0), Some(&obs));
    }

    #[test]
    fn f2_extension_construction_refuses_non_canonical_numbers_with_path() {
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest = InputDigest::parse(&"a".repeat(64)).unwrap();
        let s0 = StepIndex::new(0).unwrap();
        let bad_top = BTreeMap::from([(
            NamespacedName::new("guild.n").unwrap(),
            json!(9_007_199_254_740_993_u64),
        )]);
        let err_out = ExtensionOutput::new(pt.namespace(), bad_top.clone()).unwrap_err();
        assert!(
            matches!(
                err_out,
                TrailError::MalformedPayload { ref kind, ref message }
                    if kind == "extension-observed"
                        && message.contains("extensions.guild.n")
                        && message.contains("9007199254740993")
            ),
            "got {err_out:?}"
        );
        let err_obs = ExtensionObservation::new(s0, pt.clone(), digest.clone(), bad_top)
            .unwrap_err()
            .to_string();
        assert!(err_obs.contains("extensions.guild.n"), "got {err_obs}");
        let bad_nested = BTreeMap::from([(
            NamespacedName::new("guild.payload").unwrap(),
            json!({"items": [1, 9_007_199_254_740_993_u64]}),
        )]);
        let err_nested = ExtensionObservation::new(s0, pt.clone(), digest.clone(), bad_nested)
            .unwrap_err()
            .to_string();
        assert!(
            err_nested.contains("extensions.guild.payload.items[1]"),
            "got {err_nested}"
        );
        let ok_entries = BTreeMap::from([(
            NamespacedName::new("guild.ok").unwrap(),
            json!({"a": 0.1, "b": 5000.0, "c": 5e-324, "d": 9_007_199_254_740_992_u64}),
        )]);
        let obs = ExtensionObservation::new(s0, pt, digest, ok_entries).unwrap();
        let encoded = Fact::ExtensionObserved(obs).to_payload_exact();
        assert!(encoded.as_object().is_some());
        assert_eq!(
            parse_exact_json(&encoded.to_json_string()).unwrap(),
            encoded
        );
    }
}
