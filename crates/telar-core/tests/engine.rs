#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{CasePhase, CheckOutcome, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, InstallationSpec, ProtocolName, StoredInstallationSpec,
        ValidatorRegistry,
    };
    use telar_core::trail::{Entry, Seq, StoreError, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::{ManualClock, TimestampMs};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const TWO_CHECK_JSON: &str = r#"{"format":"telar.spec/1","name":"two-check-gate","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"v":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"},"health":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["boarded","released"],"start":"boarded","final":["released"],"data":"d","children":[],"steps":[{"name":"ship","from":"boarded","to":"released","needs":[{"kind":"check","check":"ci","args":{"v":{"$field":"v"}}},{"kind":"check","check":"health","args":{"v":{"$field":"v"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    struct TestStore {
        artifacts: BTreeMap<String, StoredSpecArtifact>,
        entries: Vec<StoredEntry>,
        next_seq: u64,
    }

    impl TestStore {
        fn new() -> Self {
            Self {
                artifacts: BTreeMap::new(),
                entries: Vec::new(),
                next_seq: 1,
            }
        }
    }

    impl TrailStore for TestStore {
        fn put_spec_artifact(
            &mut self,
            cases_hash: &CasesHash,
            canonical_cases_json: &str,
            stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.artifacts.insert(
                cases_hash.as_str().to_owned(),
                StoredSpecArtifact {
                    cases_hash: cases_hash.as_str().to_owned(),
                    canonical_json: canonical_cases_json.to_owned(),
                    stored_at_ms: stored_at.as_i64(),
                },
            );
            Ok(())
        }

        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.artifacts.values().cloned().collect())
        }

        fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            let mut seqs = Vec::with_capacity(entries.len());
            for entry in entries {
                let seq = self.next_seq;
                self.next_seq = self.next_seq.saturating_add(1);
                let mut stored = entry.to_stored();
                stored.seq = Some(seq);
                self.entries.push(stored);
                seqs.push(Seq::new(seq).unwrap());
            }
            Ok(seqs)
        }

        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.entries.clone())
        }

        fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self
                .entries
                .iter()
                .filter(|e| e.seq.is_some_and(|s| s > after.as_u64()))
                .cloned()
                .collect())
        }
    }

    fn dm(entries: &[(&str, Value)]) -> DataMap {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    #[test]
    fn b1_empty_cancel_reason_rejected_live_with_zero_facts_written() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut engine = Engine::new(
            spec,
            TestStore::new(),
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
        let before = engine.store().read_all().unwrap().len();
        let err = engine
            .cancel_case(&opened.case_id, String::new())
            .unwrap_err();
        assert_eq!(err.code(), "INVALID_CANCEL");
        assert!(matches!(err, EngineError::InvalidCancel { .. }));
        assert_eq!(engine.store().read_all().unwrap().len(), before);
        assert_eq!(
            engine.snapshot(&opened.case_id).unwrap().phase(),
            CasePhase::Open
        );
    }

    #[test]
    fn f18_two_check_gate_retraction_live_and_replay() {
        let spec = StoredInstallationSpec::from_json_str(TWO_CHECK_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let mut engine = Engine::new(
            spec,
            TestStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let opened = engine
            .open_case(&ProtocolName::new("p").unwrap(), dm(&[("v", json!("1"))]))
            .unwrap();
        let ci = CheckId::new("ci").unwrap();
        let health = CheckId::new("health").unwrap();
        let args = dm(&[("v", json!("1"))]);

        engine
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        engine
            .observe_check(&ci, &args, CheckOutcome::Failed, Some("flaky"))
            .unwrap();
        engine
            .observe_check(&health, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(
            engine.snapshot(&opened.case_id).unwrap().state().as_str(),
            "boarded"
        );

        engine
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(
            engine.snapshot(&opened.case_id).unwrap().phase(),
            CasePhase::Closed
        );

        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &engine.snapshots());
    }

    #[test]
    fn f6_sb3_observe_check_rejects_invalid_args_and_unknown_check_live() {
        let mut spec_val: Value = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        spec_val["protocols"]["release"]["steps"][0]["needs"][0]["args"]["version"] =
            json!({ "$literal": 123 });
        let spec = StoredInstallationSpec::from_value(spec_val)
            .admit()
            .unwrap();
        let mut engine = Engine::new(
            spec,
            TestStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap();
        let ci = CheckId::new("release.ci-green").unwrap();
        let bad = dm(&[("version", json!(123))]);
        let e1 = engine
            .observe_check(&ci, &bad, CheckOutcome::Passed, None)
            .unwrap_err();
        assert_eq!(e1.code(), "INVALID_CHECK_ARGS");
        assert_eq!(engine.store().read_all().unwrap().len(), 0);

        let opened = engine
            .open_case(
                &ProtocolName::new("release").unwrap(),
                dm(&[("version", json!("1.0.0"))]),
            )
            .unwrap();
        let before = engine.store().read_all().unwrap().len();
        let e2 = engine
            .observe_check(&ci, &bad, CheckOutcome::Passed, None)
            .unwrap_err();
        assert_eq!(e2.code(), "INVALID_CHECK_ARGS");
        assert_eq!(engine.store().read_all().unwrap().len(), before);
        assert_eq!(
            engine.snapshot(&opened.case_id).unwrap().state().as_str(),
            "boarded"
        );

        let unk = CheckId::new("release.unknown").unwrap();
        let ok_args = dm(&[("version", json!("1.0.0"))]);
        let e3 = engine
            .observe_check(&unk, &ok_args, CheckOutcome::Passed, None)
            .unwrap_err();
        assert_eq!(e3.code(), "UNKNOWN_CHECK");
        assert_eq!(engine.store().read_all().unwrap().len(), before);

        let other = dm(&[("version", json!("9.9.9"))]);
        let ignored = engine
            .observe_check(&ci, &other, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(ignored.len(), 0);
    }
}
