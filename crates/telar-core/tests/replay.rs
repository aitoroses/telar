#[cfg(test)]
mod tests {
    use telar_core::case::{CasePhase, ReplayError, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesHash, InstallationSpec, StoredInstallationSpec, ValidatorRegistry,
        parse_exact_json,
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

        fn push(&mut self, hash: &str, lines: &[&str]) {
            for &line in lines {
                let mut p = line.splitn(3, '|');
                let (batch, kind) = (p.next().unwrap(), p.next().unwrap());
                let payload = parse_exact_json(p.next().unwrap()).unwrap();
                let seq = u64::try_from(self.entries.len()).unwrap().saturating_add(1);
                let case_id = payload
                    .get("case_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let provenance = StoredProvenance {
                    source: "engine".into(),
                    r#ref: None,
                    method: "test".into(),
                };
                self.entries.push(StoredEntry {
                    seq: Some(seq),
                    batch_id: batch.into(),
                    id: format!("f-{seq:06}"),
                    at_ms: 100,
                    spec_version: hash.into(),
                    case_id,
                    provenance,
                    kind: kind.into(),
                    payload,
                });
            }
        }
    }

    impl TrailStore for FakeStore {
        fn put_spec_artifact(
            &mut self,
            _: &CasesHash,
            _: &str,
            _: TimestampMs,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.artifacts.clone())
        }
        fn append_batch(&mut self, _: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            Ok(Vec::new())
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.entries.clone())
        }
        fn read_since(&self, _: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(Vec::new())
        }
    }

    fn run(spec: &InstallationSpec, lines: &[&str]) -> Result<ReplayedWorld, ReplayError> {
        let mut s = FakeStore::new(&[spec]);
        s.push(spec.cases().cases_hash().as_str(), lines);
        replay_from_store(&s, &ValidatorRegistry::new())
    }

    #[test]
    fn f18_three_fact_batch_rejected_and_fresh_observation_passes() {
        let spec = StoredInstallationSpec::from_json_str(TWO_STEP_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let bad = run(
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
        let world = run(&spec, &[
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
    fn f3_f6_f7_incomplete_batches_and_invalid_check_observations_rejected() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let h = spec.cases().cases_hash().as_str();
        let mut s = FakeStore::new(&[&spec]);
        s.push(h, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true}"#,
        ]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatchPendingStep { ref batch_id, ref step, .. }) if batch_id == "b-2" && step == "verify-ci"
        ));
        s.push(h, &[
            r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
            r#"b-3|check-observed|{"case_id":"c-1","check":"release.health-ok","args":{"version":"1.0.0"},"ok":true}"#,
            r#"b-3|step-taken|{"case_id":"c-1","step":"verify-health","from":"verified","to":"released","visit":2}"#,
        ]);
        assert!(
            matches!(replay_from_store(&s, &ValidatorRegistry::new()), Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3")
        );
        s.push(h, &[r#"b-4|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#]);
        assert!(
            matches!(replay_from_store(&s, &ValidatorRegistry::new()), Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3")
        );

        let bad_args = run(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":123},"ok":true}"#,
            ],
        );
        assert!(
            matches!(bad_args, Err(ReplayError::InvalidCheckArgs { ref check, .. }) if check == "release.ci-green")
        );
        let unknown = run(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.unknown","args":{"version":"1.0.0"},"ok":true}"#,
            ],
        );
        assert!(
            matches!(unknown, Err(ReplayError::UnknownCheck { ref check, .. }) if check == "release.unknown")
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
        s.push(a.cases().cases_hash().as_str(), &[r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#]);
        s.push(
            b.cases().cases_hash().as_str(),
            &[r#"b-2|case-cancelled|{"case_id":"c-1","reason":"cross"}"#],
        );
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::PinnedVersionMismatch { .. })
        ));
        let split = run(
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
