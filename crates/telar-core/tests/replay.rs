#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str};
    use std::collections::BTreeMap;
    use telar_core::case::{CasePhase, ReplayError, replay_from_store};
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
        artifacts: BTreeMap<String, StoredSpecArtifact>,
        entries: Vec<StoredEntry>,
        next_seq: u64,
    }

    impl FakeStore {
        fn new(specs: &[&InstallationSpec]) -> Self {
            let mut s = Self {
                artifacts: BTreeMap::new(),
                entries: Vec::new(),
                next_seq: 1,
            };
            for spec in specs {
                s.put_spec_artifact(
                    spec.cases().cases_hash(),
                    spec.cases().canonical_cases_json(),
                    TimestampMs::new(100),
                )
                .unwrap();
            }
            s
        }

        fn push_lines(&mut self, hash: &str, lines: &[&str]) {
            for &line in lines {
                let mut parts = line.splitn(3, '|');
                let batch = parts.next().unwrap();
                let kind = parts.next().unwrap();
                let payload: Value = from_str(parts.next().unwrap()).unwrap();
                let seq = self.next_seq;
                self.next_seq = self.next_seq.saturating_add(1);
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

        fn append_batch(&mut self, _entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            Ok(Vec::new())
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

    #[test]
    fn f18_three_fact_batch_rejected_and_fresh_observation_passes() {
        let spec = StoredInstallationSpec::from_json_str(TWO_STEP_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let h = spec.cases().cases_hash().as_str();
        let mut bad = FakeStore::new(&[&spec]);
        bad.push_lines(h, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"p","data":{"v":"1"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-two","from":"s1","to":"s2","visit":1}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-three","from":"s2","to":"s3","visit":2}"#,
        ]);
        assert!(matches!(
            replay_from_store(&bad, &ValidatorRegistry::new()),
            Err(ReplayError::UnjustifiedTransition { .. })
        ));

        let mut ok = FakeStore::new(&[&spec]);
        ok.push_lines(h, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"p","data":{"v":"1"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-two","from":"s1","to":"s2","visit":1}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"ok","args":{"v":"1"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"go-three","from":"s2","to":"s3","visit":2}"#,
            r#"b-2|case-closed|{"case_id":"c-1","state":"s3"}"#,
        ]);
        let world = replay_from_store(&ok, &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            world.cases()[&CaseId::new("c-1").unwrap()].phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn f3_incomplete_batch_rejected_mid_trail_and_at_eof() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let h = spec.cases().cases_hash().as_str();
        let mut s = FakeStore::new(&[&spec]);
        s.push_lines(h, &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
            r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true}"#,
            r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
            r#"b-3|check-observed|{"case_id":"c-1","check":"release.health-ok","args":{"version":"1.0.0"},"ok":true}"#,
            r#"b-3|step-taken|{"case_id":"c-1","step":"verify-health","from":"verified","to":"released","visit":2}"#,
        ]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatch { ref batch_id, ref case_id })
                if batch_id == "b-3" && case_id == "c-1"
        ));

        s.push_lines(h, &[r#"b-4|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#]);
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatch { ref batch_id, ref case_id })
                if batch_id == "b-3" && case_id == "c-1"
        ));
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

        let mut split = FakeStore::new(&[&a]);
        split.push_lines(a.cases().cases_hash().as_str(), &[
            r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
            r#"b-2|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#,
            r#"b-1|case-cancelled|{"case_id":"c-1","reason":"split"}"#,
        ]);
        assert!(matches!(
            replay_from_store(&split, &ValidatorRegistry::new()),
            Err(ReplayError::SplitBatch { .. })
        ));
    }
}
