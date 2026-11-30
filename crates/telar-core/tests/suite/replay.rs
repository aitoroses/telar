#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{StoredEntry, StoredSpecArtifact, TrailStore};

    use telar_core::case::{CasePhase, ReplayError, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, InstallationSpec, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::StoredProvenance;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const TWO_STEP_JSON: &str = r#"{"format":"telar.spec/1","name":"same-check-twice","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"v":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ok":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["s1","s2","s3"],"start":"s1","final":["s3"],"data":"d","children":[],"steps":[{"name":"go-two","from":"s1","to":"s2","needs":[{"kind":"check","check":"ok","args":{"v":{"$field":"v"}}}],"then":[]},{"name":"go-three","from":"s2","to":"s3","needs":[{"kind":"check","check":"ok","args":{"v":{"$field":"v"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    type FakeStore = MemoryTrailStore;

    fn fake_store_new(specs: &[&InstallationSpec]) -> FakeStore {
        let artifacts = specs
            .iter()
            .map(|s| StoredSpecArtifact {
                cases_hash: s.cases().cases_hash().as_str().to_owned(),
                canonical_json: s.cases().canonical_cases_json().to_owned(),
                stored_at_ms: 100,
            })
            .collect();
        FakeStore::from_parts(artifacts, Vec::new())
    }

    fn fake_store_push(store: &mut FakeStore, hash: &str, lines: &[&str]) {
        let mut entries = store.read_all().unwrap();
        for &line in lines {
            let mut p = line.splitn(3, '|');
            let (batch, kind) = (p.next().unwrap(), p.next().unwrap());
            let payload = parse_exact_json(p.next().unwrap()).unwrap();
            let seq = u64::try_from(entries.len()).unwrap().saturating_add(1);
            let case_id = payload
                .get("case_id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            let provenance = StoredProvenance {
                source: "engine".into(),
                r#ref: None,
                method: "test".into(),
            };
            entries.push(StoredEntry {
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
        *store = FakeStore::from_parts(store.read_spec_artifacts().unwrap(), entries);
    }

    fn run(spec: &InstallationSpec, lines: &[&str]) -> Result<ReplayedWorld, ReplayError> {
        let mut s = fake_store_new(&[spec]);
        fake_store_push(&mut s, spec.cases().cases_hash().as_str(), lines);
        replay_from_store(&s, &ValidatorRegistry::new())
    }

    fn assert_invalid_checks_rejected(spec: &InstallationSpec) {
        let bad_args = run(
            spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":123},"ok":true}"#,
            ],
        );
        assert!(matches!(
            bad_args,
            Err(ReplayError::InvalidCheckArgs { ref check, .. }) if check == "release.ci-green"
        ));
        let unknown = run(
            spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.unknown","args":{"version":"1.0.0"},"ok":true}"#,
            ],
        );
        assert!(matches!(
            unknown,
            Err(ReplayError::UnknownCheck { ref check, .. }) if check == "release.unknown"
        ));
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
        let mut s = fake_store_new(&[&spec]);
        fake_store_push(
            &mut s,
            h,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true}"#,
            ],
        );
        assert!(matches!(
            replay_from_store(&s, &ValidatorRegistry::new()),
            Err(ReplayError::IncompleteBatchPendingStep { ref batch_id, ref step, .. }) if batch_id == "b-2" && step == "verify-ci"
        ));
        fake_store_push(
            &mut s,
            h,
            &[
                r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
                r#"b-3|check-observed|{"case_id":"c-1","check":"release.health-ok","args":{"version":"1.0.0"},"ok":true}"#,
                r#"b-3|step-taken|{"case_id":"c-1","step":"verify-health","from":"verified","to":"released","visit":2}"#,
            ],
        );
        assert!(
            matches!(replay_from_store(&s, &ValidatorRegistry::new()), Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3")
        );
        fake_store_push(
            &mut s,
            h,
            &[
                r#"b-4|case-opened|{"case_id":"c-2","protocol":"release","data":{"version":"2.0.0"}}"#,
            ],
        );
        assert!(
            matches!(replay_from_store(&s, &ValidatorRegistry::new()), Err(ReplayError::IncompleteBatch { ref batch_id, .. }) if batch_id == "b-3")
        );

        assert_invalid_checks_rejected(&spec);
    }

    #[test]
    fn f4_cross_artifact_and_split_batch_are_rejected() {
        let a = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let b = StoredInstallationSpec::from_json_str(TWO_STEP_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let mut s = fake_store_new(&[&a, &b]);
        fake_store_push(
            &mut s,
            a.cases().cases_hash().as_str(),
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
            ],
        );
        fake_store_push(
            &mut s,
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

    #[test]
    fn f3_check_observed_evidence_is_additive_and_old_trails_replay_identically() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let old_replay = run(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true}"#,
                r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
            ],
        );
        assert!(
            old_replay.is_ok(),
            "old trail without evidence must replay: {old_replay:?}"
        );

        let with_evidence = run(
            &spec,
            &[
                r#"b-1|case-opened|{"case_id":"c-1","protocol":"release","data":{"version":"1.0.0"}}"#,
                r#"b-2|check-observed|{"case_id":"c-1","check":"release.ci-green","args":{"version":"1.0.0"},"ok":true,"evidence":{"refs":[{"kind":"check-run","id":"101","url":"https://github.com/acme/api/runs/101"}],"durationMs":90000}}"#,
                r#"b-2|step-taken|{"case_id":"c-1","step":"verify-ci","from":"boarded","to":"verified","visit":1}"#,
                r#"b-3|check-observed|{"case_id":"c-1","check":"release.health-ok","args":{"version":"1.0.0"},"ok":true,"evidence":{"refs":[{"kind":"http","id":"https://api.example.com/health","url":"https://api.example.com/health"}],"status":200,"readings":{"latency-ms":42.5}}}"#,
                r#"b-3|step-taken|{"case_id":"c-1","step":"verify-health","from":"verified","to":"released","visit":2}"#,
                r#"b-3|case-closed|{"case_id":"c-1","state":"released"}"#,
            ],
        );
        assert!(
            with_evidence.is_ok(),
            "trail with evidence must replay: {with_evidence:?}"
        );
    }
}
