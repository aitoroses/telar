#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{CasePhase, CheckOutcome, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CheckId, DataMap, InstallationSpec, ProtocolName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::TrailStore;
    use telar_core::world::TimestampMs;
    use telar_core::world::{ManualClock, NoEvaluators};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const TWO_CHECK_JSON: &str = r#"{"format":"telar.spec/1","name":"two-check-gate","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"v":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"},"health":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["boarded","released"],"start":"boarded","final":["released"],"data":"d","children":[],"steps":[{"name":"ship","from":"boarded","to":"released","needs":[{"kind":"check","check":"ci","args":{"v":{"$field":"v"}}},{"kind":"check","check":"health","args":{"v":{"$field":"v"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    fn dm(entries: &[(&str, Value)]) -> DataMap {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn dm_raw(entries: &[(&str, &str)]) -> DataMap {
        entries
            .iter()
            .map(|(k, raw)| ((*k).to_owned(), parse_exact_json(raw).unwrap()))
            .collect()
    }

    #[test]
    fn b1_empty_cancel_reason_rejected_live_with_zero_facts_written() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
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
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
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
        let spec = StoredInstallationSpec::from_json_str(&spec_val.to_string())
            .unwrap()
            .admit()
            .unwrap();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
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

    #[test]
    fn b1_n4_runtime_integer_data_and_check_args_reject_near_integers_live_and_replay() {
        let int_spec = r#"{"format":"telar.spec/1","name":"int-check","governedBy":"spec-change","schemas":{"d":{"kind":"struct","fields":{"n":{"schema":{"kind":"number","integer":true,"min":0}}}}},"classes":{"spec-change":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"check","check":"ci","args":{"n":{"$field":"n"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let spec = InstallationSpec::from_json(int_spec).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::new(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let (proto, ci) = (ProtocolName::new("p").unwrap(), CheckId::new("ci").unwrap());
        let near = dm_raw(&[("n", "1.0000000000000002")]);
        assert_eq!(
            eng.open_case(&proto, near.clone()).unwrap_err().code(),
            "INVALID_CASE_DATA"
        );
        let obs_err = eng
            .observe_check(&ci, &near, CheckOutcome::Passed, None)
            .unwrap_err();
        assert_eq!(obs_err.code(), "INVALID_CHECK_ARGS");
        let one = dm_raw(&[("n", "10e-1")]);
        let opened = eng.open_case(&proto, one.clone()).unwrap();
        eng.observe_check(&ci, &one, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(
            eng.snapshot(&opened.case_id).unwrap().phase(),
            CasePhase::Closed
        );
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }
}
