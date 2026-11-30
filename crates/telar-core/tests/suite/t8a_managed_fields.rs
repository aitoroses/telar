#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, ReplayError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, ManagedFieldSource, ProtocolName, RoleName,
        SpecProblem, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
        parse_strict_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Fact, StoredProvenance};
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t8a-mf","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"int":{"kind":"number","integer":true,"min":0},"out-open":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"head":{"schema":{"kind":"ref","schema":"str"}}}},"out-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"head":{"schema":{"kind":"ref","schema":"str"}},"seenBy":{"schema":{"kind":"enum","values":["none","check","judgment"]}},"prodReady":{"schema":{"kind":"boolean"}},"settledRungIndex":{"schema":{"kind":"ref","schema":"int"},"optional":true}}},"read-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"seenBy":{"schema":{"kind":"enum","values":["none","check","judgment"]}}}},"ov-open":{"kind":"struct","fields":{"judgment":{"schema":{"kind":"ref","schema":"str"}},"reason":{"schema":{"kind":"ref","schema":"str"}}}},"ov-data":{"kind":"struct","fields":{"judgment":{"schema":{"kind":"ref","schema":"str"}},"reason":{"schema":{"kind":"ref","schema":"str"}},"settledRungIndex":{"schema":{"kind":"ref","schema":"int"}}}},"out-ans":{"kind":"union","tag":"_tag","variants":{"Spawn":{"kind":"struct","fields":{}},"Settle":{"kind":"struct","fields":{"rung":{"schema":{"kind":"ref","schema":"int"}}}},"Close":{"kind":"struct","fields":{}}}},"read-ans":{"kind":"struct","fields":{}},"ov-ans":{"kind":"struct","fields":{"ok":{"schema":{"kind":"boolean"}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"reading":{"states":["open","done"],"start":"open","final":["done"],"data":"read-data","engineManagedFields":{"seenBy":{"byField":{"field":"project","values":{"alpha":"check","beta":"judgment"}},"default":"none","allowFromParentEffect":false}},"children":[],"steps":[{"name":"ok","from":"open","to":"done","needs":[{"kind":"answer","roles":["reader"],"shape":"read-ans"}],"then":[]}]},"outcome":{"states":["working","closed"],"start":"working","final":["closed"],"data":"out-data","openData":"out-open","engineManagedFields":{"seenBy":{"byField":{"field":"project","values":{"alpha":"check","beta":"judgment"}},"default":"none","allowFromParentEffect":false},"prodReady":{"byField":{"field":"project","values":{"alpha":true}},"default":false,"allowFromParentEffect":false},"settledRungIndex":{"allowFromParentEffect":false}},"children":["reading"],"steps":[{"name":"spawn","from":"working","to":"working","bound":{"max":3,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Spawn"]}],"then":[{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"project":{"$field":"project"}}}]},{"name":"settle","from":"working","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Settle"]}],"then":[{"kind":"record-data","mode":"set","targetField":"settledRungIndex","fromAnswerField":"rung"}]},{"name":"close","from":"working","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Close"]}],"then":[]}]},"override":{"states":["open","done"],"start":"open","final":["done"],"data":"ov-data","openData":"ov-open","predecessorField":"judgment","predecessorProtocol":"outcome","engineManagedFields":{"settledRungIndex":{"fromPredecessor":"settledRungIndex","allowFromParentEffect":false}},"children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ov-ans"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn admit_val(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&val.to_string())?.admit()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn new_engine() -> (Eng, SeatId) {
        engine_for(SPEC)
    }

    fn engine_for(spec: &str) -> (Eng, SeatId) {
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (eng, lead)
    }

    fn open_outcome(eng: &mut Eng, project: &str) -> CaseId {
        eng.open_case(
            &ProtocolName::new("outcome").unwrap(),
            data(&[("project", json!(project)), ("head", json!("h0"))]),
        )
        .unwrap()
        .case_id
    }

    fn ov_data(pred: &CaseId, reason: &str) -> DataMap {
        data(&[
            ("judgment", json!(pred.as_str())),
            ("reason", json!(reason)),
        ])
    }

    fn first_opened(entries: &[Entry]) -> CaseId {
        entries
            .iter()
            .find_map(|e| {
                if let Fact::CaseOpened { case_id, .. } = e.fact() {
                    Some(case_id.clone())
                } else {
                    None
                }
            })
            .unwrap()
    }

    fn assert_bad_ptr(ptr: &str, val: Option<Value>, want: &str) {
        let mut s = parse_strict_json(SPEC).unwrap();
        if let Some(v) = val {
            *s.pointer_mut(ptr).unwrap() = v;
        } else {
            let (p, k) = ptr.rsplit_once('/').unwrap();
            s.pointer_mut(p).unwrap().as_object_mut().unwrap().remove(k);
        }
        let errs = admit_val(&s).unwrap_err();
        assert!(want.is_empty() || errs.iter().any(|e| e.path == want));
    }

    #[test]
    fn by_field_and_from_predecessor_admission_negatives() {
        let cases = [
            (
                "/protocols/outcome/engineManagedFields/seenBy/byField/field",
                Some(json!("prodReady")),
                "protocols.outcome.engineManagedFields.seenBy.byField.field",
            ),
            (
                "/protocols/outcome/engineManagedFields/seenBy/byField/values/alpha",
                Some(json!("bogus")),
                "protocols.outcome.engineManagedFields.seenBy.byField.values.alpha",
            ),
            (
                "/protocols/override/predecessorProtocol",
                None,
                "protocols.override.engineManagedFields.settledRungIndex.fromPredecessor",
            ),
            (
                "/protocols/override/engineManagedFields/settledRungIndex/fromPredecessor",
                Some(json!("head")),
                "protocols.override.engineManagedFields.settledRungIndex.fromPredecessor",
            ),
            (
                "/protocols/outcome/engineManagedFields/seenBy/allowFromParentEffect",
                Some(json!(true)),
                "",
            ),
            (
                "/protocols/outcome/engineManagedFields/seenBy/default",
                None,
                "",
            ),
        ];
        for (ptr, val, want) in cases {
            assert_bad_ptr(ptr, val, want);
        }
    }

    #[test]
    fn by_field_fills_engine_managed_value_and_changes_cases_hash() {
        let base = InstallationSpec::from_json(SPEC).unwrap();
        let mut alt = parse_strict_json(SPEC).unwrap();
        alt["protocols"]["outcome"]["engineManagedFields"]["seenBy"]["byField"]["values"]["alpha"] =
            json!("judgment");
        assert_ne!(
            base.cases().cases_hash(),
            admit_val(&alt).unwrap().cases().cases_hash()
        );

        let (mut eng, lead) = new_engine();
        let alpha = open_outcome(&mut eng, "alpha");
        assert_eq!(
            eng.snapshot(&alpha).unwrap().data()["seenBy"],
            ExactJson::String("check".into())
        );
        assert_eq!(
            eng.snapshot(&alpha).unwrap().data()["prodReady"],
            ExactJson::Bool(true)
        );

        let child = first_opened(
            &eng.admit_answer(&alpha, &lead, State, &data(&[("_tag", json!("Spawn"))]))
                .and_then(|admitted| eng.submit_answer(&lead, admitted))
                .unwrap(),
        );
        assert_eq!(
            eng.snapshot(&child).unwrap().data()["seenBy"],
            ExactJson::String("check".into())
        );

        let gamma = open_outcome(&mut eng, "gamma");
        assert_eq!(
            eng.snapshot(&gamma).unwrap().data()["seenBy"],
            ExactJson::String("none".into())
        );
        assert_eq!(
            eng.snapshot(&gamma).unwrap().data()["prodReady"],
            ExactJson::Bool(false)
        );

        let forged = eng.open_case(
            &ProtocolName::new("outcome").unwrap(),
            data(&[
                ("project", json!("alpha")),
                ("head", json!("h3")),
                ("seenBy", json!("check")),
            ]),
        );
        assert!(
            matches!(forged, Err(EngineError::ForbiddenInitialField { ref field }) if field == "seenBy")
        );
    }

    #[test]
    fn replay_rejects_tampered_by_field_value() {
        let base = InstallationSpec::from_json(SPEC).unwrap();
        let artifacts = vec![StoredSpecArtifact {
            cases_hash: base.cases().cases_hash().as_str().to_owned(),
            canonical_json: base.cases().canonical_cases_json().to_owned(),
            stored_at_ms: 100,
        }];
        let entries = vec![StoredEntry {
            seq: Some(1),
            batch_id: "b-1".into(),
            id: "f-000001".into(),
            at_ms: 100,
            spec_version: base.cases().cases_hash().as_str().into(),
            case_id: Some("c-1".into()),
            provenance: StoredProvenance { source: "engine".into(), r#ref: None, method: "open".into() },
            kind: "case-opened".into(),
            payload: parse_exact_json(
                r#"{"case_id":"c-1","protocol":"outcome","origin":{"kind":"external"},"data":{"project":"alpha","head":"h1","seenBy":"judgment","prodReady":true}}"#,
            )
            .unwrap(),
        }];
        let store = MemoryTrailStore::from_parts(artifacts, entries);
        let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::ForbiddenInitialField { ref field, .. } if field == "seenBy")
        );
    }

    #[test]
    fn from_predecessor_copies_closed_case_field() {
        let (mut eng, lead) = new_engine();
        let pred = open_outcome(&mut eng, "alpha");
        let settle = data(&[("_tag", json!("Settle")), ("rung", json!(2))]);
        eng.admit_answer(&pred, &lead, State, &settle)
            .and_then(|admitted| eng.submit_answer(&lead, admitted))
            .unwrap();
        let ov_p = ProtocolName::new("override").unwrap();
        let ov = eng.open_case(&ov_p, ov_data(&pred, "ok")).unwrap().case_id;
        let two = parse_exact_json("2").unwrap();
        assert_eq!(eng.snapshot(&ov).unwrap().data()["settledRungIndex"], two);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&ov].data()["settledRungIndex"], two);
        let bad = format!(
            r#"{{"case_id":"{ov}","protocol":"override","origin":{{"kind":"external"}},"data":{{"judgment":"{pred}","reason":"ok","settledRungIndex":9}}}}"#,
        );
        let mut entries = eng.store().read_all().unwrap();
        entries.last_mut().unwrap().payload = parse_exact_json(&bad).unwrap();
        let tampered =
            MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), entries);
        let err = replay_from_store(&tampered, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::ForbiddenInitialField { ref field, .. } if field == "settledRungIndex")
        );
    }

    #[test]
    fn from_predecessor_refuses_open_predecessor() {
        let (mut eng, lead) = new_engine();
        let ov = ProtocolName::new("override").unwrap();
        let open_pred = open_outcome(&mut eng, "alpha");
        let e1 = eng.open_case(&ov, ov_data(&open_pred, "e")).unwrap_err();
        assert_eq!(e1.code(), "PREDECESSOR_NOT_CLOSED");
        let rp = ProtocolName::new("reading").unwrap();
        let wrong = eng
            .open_case(&rp, data(&[("project", json!("alpha"))]))
            .unwrap()
            .case_id;
        let sb = SeatKey::Case {
            case_id: wrong.clone(),
        };
        let reader = eng
            .bind_seat(RoleName::new("reader").unwrap(), sb)
            .unwrap()
            .seat_id;
        eng.admit_answer(&wrong, &reader, State, &DataMap::new())
            .and_then(|admitted| eng.submit_answer(&reader, admitted))
            .unwrap();
        let e2 = eng.open_case(&ov, ov_data(&wrong, "w")).unwrap_err();
        assert_eq!(e2.code(), "PREDECESSOR_PROTOCOL_MISMATCH");
        let no_rung = open_outcome(&mut eng, "alpha");
        let close = data(&[("_tag", json!("Close"))]);
        eng.admit_answer(&no_rung, &lead, State, &close)
            .and_then(|admitted| eng.submit_answer(&lead, admitted))
            .unwrap();
        let e3 = eng.open_case(&ov, ov_data(&no_rung, "m")).unwrap_err();
        assert_eq!(e3.code(), "PREDECESSOR_FIELD_MISSING");
    }

    #[test]
    fn open_child_refuses_bad_predecessor_with_its_typed_code() {
        let mut spec = parse_strict_json(SPEC).unwrap();
        let out = &mut spec["protocols"]["outcome"];
        out["children"] = json!(["reading", "override"]);
        out["steps"].as_array_mut().unwrap().push(json!({
            "name": "launch", "from": "working", "to": "working", "bound": { "max": 5, "onLimit": "lead" },
            "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "out-ans", "variants": ["Launch"] }],
            "then": [{ "kind": "open-child", "protocol": "override", "forRole": "lead",
                "dataMap": { "judgment": { "$answer": "judgment" }, "reason": { "$answer": "judgment" } } }]
        }));
        spec["schemas"]["out-ans"]["variants"]["Launch"] = json!({ "kind": "struct",
            "fields": { "judgment": { "schema": { "kind": "ref", "schema": "str" } } } });
        let (mut eng, lead) = engine_for(&spec.to_string());
        let launcher = open_outcome(&mut eng, "beta");
        let launch = |eng: &mut Eng, pred: &CaseId| {
            let payload = data(&[
                ("_tag", json!("Launch")),
                ("judgment", json!(pred.as_str())),
            ]);
            eng.admit_answer(&launcher, &lead, State, &payload)
                .and_then(|admitted| eng.submit_answer(&lead, admitted))
                .unwrap_err()
                .code()
        };
        let open_pred = open_outcome(&mut eng, "alpha");
        assert_eq!(launch(&mut eng, &open_pred), "PREDECESSOR_NOT_CLOSED");
        let rp = ProtocolName::new("reading").unwrap();
        let wrong = eng
            .open_case(&rp, data(&[("project", json!("alpha"))]))
            .unwrap()
            .case_id;
        let sb = SeatKey::Case {
            case_id: wrong.clone(),
        };
        let reader = eng
            .bind_seat(RoleName::new("reader").unwrap(), sb)
            .unwrap()
            .seat_id;
        eng.admit_answer(&wrong, &reader, State, &DataMap::new())
            .and_then(|admitted| eng.submit_answer(&reader, admitted))
            .unwrap();
        assert_eq!(launch(&mut eng, &wrong), "PREDECESSOR_PROTOCOL_MISMATCH");
        let no_rung = open_outcome(&mut eng, "alpha");
        eng.admit_answer(&no_rung, &lead, State, &data(&[("_tag", json!("Close"))]))
            .and_then(|admitted| eng.submit_answer(&lead, admitted))
            .unwrap();
        assert_eq!(launch(&mut eng, &no_rung), "PREDECESSOR_FIELD_MISSING");
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn managed_field_policy_names_an_unsourced_field_and_its_default() {
        let spec = InstallationSpec::from_json(SPEC).unwrap();
        let fields =
            &spec.cases().protocols()[&ProtocolName::new("outcome").unwrap()].engine_managed_fields;
        let unsourced = &fields["settledRungIndex"];
        assert_eq!(unsourced.source, ManagedFieldSource::Unsourced);
        assert_eq!(unsourced.default(), None);
        let none = parse_exact_json(r#""none""#).unwrap();
        assert_eq!(fields["seenBy"].default(), Some(&none));
    }
}
