#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str};
    use telar_core::case::{CasePhase, ReplayError, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesHash, InstallationSpec, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::trail::{
        Entry, Seq, StoreError, StoredEntry, StoredProvenance, StoredSpecArtifact, TrailStore,
    };
    use telar_core::world::TimestampMs;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const TWO_STEP_JSON: &str = r#"{"format":"telar.spec/1","name":"same-check-twice","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"v":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ok":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["s1","s2","s3"],"start":"s1","final":["s3"],"data":"d","children":[],"steps":[{"name":"go-two","from":"s1","to":"s2","needs":[{"kind":"check","check":"ok","args":{"v":{"$field":"v"}}}],"then":[]},{"name":"go-three","from":"s2","to":"s3","needs":[{"kind":"check","check":"ok","args":{"v":{"$field":"v"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    struct FakeStore {
        artifacts: Vec<StoredSpecArtifact>,
        entries: Vec<StoredEntry>,
    }

    impl FakeStore {
        fn new(specs: &[&InstallationSpec]) -> Self {
            let artifacts = specs
                .iter()
                .map(|s| StoredSpecArtifact {
                    cases_hash: s.cases().cases_hash().as_str().to_owned(),
                    canonical_json: s.cases().canonical_cases_json().to_owned(),
                    stored_at_ms: 100,
                })
                .collect();
            Self {
                artifacts,
                entries: Vec::new(),
            }
        }

        fn push_lines(&mut self, hash: &str, lines: &[&str]) {
            for &line in lines {
                let mut parts = line.splitn(3, '|');
                let (batch, kind) = (parts.next().unwrap(), parts.next().unwrap());
                let payload: Value = from_str(parts.next().unwrap()).unwrap();
                let seq = u64::try_from(self.entries.len()).unwrap().saturating_add(1);
                let case_id = payload["case_id"].as_str().map(ToOwned::to_owned);
                self.entries.push(StoredEntry {
                    seq: Some(seq),
                    batch_id: batch.to_owned(),
                    id: format!("f-{seq:06}"),
                    at_ms: 100,
                    spec_version: hash.to_owned(),
                    case_id,
                    provenance: StoredProvenance {
                        source: String::from("engine"),
                        r#ref: None,
                        method: String::from("test"),
                    },
                    kind: kind.to_owned(),
                    payload,
                });
            }
        }
    }

    impl TrailStore for FakeStore {
        fn put_spec_artifact(
            &mut self,
            _cases_hash: &CasesHash,
            _canonical_cases_json: &str,
            _stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.artifacts.clone())
        }
        fn append_batch(&mut self, _entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            Ok(Vec::new())
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.entries.clone())
        }
        fn read_since(&self, _after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(Vec::new())
        }
    }

    fn replay_lines(spec: &InstallationSpec, lines: &[&str]) -> Result<ReplayedWorld, ReplayError> {
        let mut s = FakeStore::new(&[spec]);
        s.push_lines(spec.cases().cases_hash().as_str(), lines);
        replay_from_store(&s, &ValidatorRegistry::new())
    }

    #[test]
    fn f18_three_fact_batch_rejected_and_fresh_observation_passes() {
        let spec = StoredInstallationSpec::from_json_str(TWO_STEP_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let bad = replay_lines(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"p","data":{"v":"1"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
                r#"b-2|step-taken|{"case_id":"c-1","step":"go-two","from":"s1","to":"s2","visit":1}"#,
                r#"b-2|step-taken|{"case_id":"c-1","step":"go-three","from":"s2","to":"s3","visit":2}"#,
            ],
        );
        assert!(matches!(
            bad,
            Err(ReplayError::UnjustifiedTransition { .. })
        ));
        let world = replay_lines(&spec, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"p","data":{"v":"1"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-two","from":"s1","to":"s2","visit":1}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-three","from":"s2","to":"s3","visit":2}"#,
            r#"b-2|case-closed|{"case_id":"c-1","state":"s3"}"#,
        ])
        .unwrap();
        assert_eq!(
            world.cases()[&CaseId::new("c-1").unwrap()].phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn f3_and_f7_incomplete_batches_rejected_for_final_close_and_enabled_steps() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let h = spec.cases().cases_hash().as_str();
        let mut s = FakeStore::new(&[&spec]);
        s.push_lines(h, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true}"#,
        ]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatchPendingStep { ref batch_id, ref step, .. })
                if batch_id == "b-2" && step == "verify-ci"
        ));
        s.push_lines(h, &[
            r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
            r#"b-3|check-observed|{"case_id":"c-1","check":"release.health-ok","args":{"version":"1.0.0"},"ok":true}"#,
            r#"b-3|step-taken|{"case_id":"c-1","step":"verify-health","from":"verified","to":"released","visit":2}"#,
        ]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3"
        ));
        s.push_lines(h, &[r#"b-4|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3"
        ));
    }

    #[test]
    fn f6_sb3_replay_rejects_undeclared_check_and_invalid_check_args() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let bad = replay_lines(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":123},"ok":true}"#,
            ],
        );
        assert!(
            matches!(bad, Err(ReplayError::InvalidCheckArgs { ref check, .. }) if check == "release.ci-green")
        );
        let unk = replay_lines(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.unknown","args":{"version":"1.0.0"},"ok":true}"#,
            ],
        );
        assert!(
            matches!(unk, Err(ReplayError::UnknownCheck { ref check, .. }) if check == "release.unknown")
        );
    }

    #[test]
    fn f4_cross_artifact_and_split_batch_are_rejected() {
        let a = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let b = StoredInstallationSpec::from_json_str(TWO_STEP_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let mut s = FakeStore::new(&[&a, &b]);
        s.push_lines(a.cases().cases_hash().as_str(), &[r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#]);
        s.push_lines(
            b.cases().cases_hash().as_str(),
            &[r#"b-2|case-cancelled|{"case_id":"c-1","reason":"cross"}"#],
        );
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::PinnedVersionMismatch { .. })
        ));
        let split = replay_lines(
            &a,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#,
                r#"b-1|case-cancelled|{"case_id":"c-1","reason":"split"}"#,
            ],
        );
        assert!(matches!(split, Err(ReplayError::SplitBatch { .. })));
    }
}
