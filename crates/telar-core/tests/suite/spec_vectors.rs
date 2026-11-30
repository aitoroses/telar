#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        AckDecl, BoundKey, BoundLimit, BoundName, CasesSpec, ExactJson, InstallationSpec,
        MessageKindName, NonEmptyString, ProtocolName, RoleName, SchemaName, SpecProblemKind,
        StepBound, StoredInstallationSpec, ValidatorRegistry, parse_strict_json, validate_data_map,
    };

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-spec-vectors.json");
    const ALL_SHAPES_JSON: &str = r#"{"format":"telar.spec/1","profile":"m1","name":"all-shapes","governedBy":"ops","schemas":{"tag-str":{"kind":"string","brand":"Tag","nonEmpty":true},"num":{"kind":"number","brand":"Count","integer":true,"min":0,"max":10,"exclusiveMin":-1,"exclusiveMax":11},"flag":{"kind":"boolean","brand":"Flag"},"lit":{"kind":"literal","value":"v1"},"en":{"kind":"enum","values":["a","b"]},"arr":{"kind":"array","item":{"kind":"ref","schema":"tag-str"},"nonEmpty":true},"rec":{"kind":"struct","fields":{"k":{"schema":{"kind":"ref","schema":"tag-str"}}}},"un":{"kind":"union","tag":"t","variants":{"one":{"kind":"struct","fields":{"t":{"schema":{"kind":"literal","value":"one"}},"tag":{"schema":{"kind":"ref","schema":"tag-str"}}}}}},"open-payload":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"tag-str"}},"prev":{"schema":{"kind":"ref","schema":"tag-str"},"optional":true},"n":{"schema":{"kind":"ref","schema":"num"},"optional":true},"f":{"schema":{"kind":"ref","schema":"flag"},"optional":true},"l":{"schema":{"kind":"ref","schema":"lit"},"optional":true},"e":{"schema":{"kind":"ref","schema":"en"},"optional":true},"u":{"schema":{"kind":"ref","schema":"un"},"optional":true}}},"payload":{"kind":"struct","validator":"telar.std/brief/1","fields":{"area":{"schema":{"kind":"ref","schema":"tag-str"}},"prev":{"schema":{"kind":"ref","schema":"tag-str"},"optional":true},"tags":{"schema":{"kind":"ref","schema":"arr"}},"pendingClass":{"schema":{"kind":"ref","schema":"tag-str"},"optional":true},"rec":{"schema":{"kind":"ref","schema":"rec"},"optional":true},"n":{"schema":{"kind":"ref","schema":"num"},"optional":true},"f":{"schema":{"kind":"ref","schema":"flag"},"optional":true},"l":{"schema":{"kind":"ref","schema":"lit"},"optional":true},"e":{"schema":{"kind":"ref","schema":"en"},"optional":true},"u":{"schema":{"kind":"ref","schema":"un"},"optional":true}}}},"classes":{"ops":{"authorizedRoles":["owner"],"delegatedWhenAway":[{"role":"backup","forRole":"owner"}],"requires":["ci.ok"],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"backup":{"view":"lineage","includePredecessor":true}},"checks":{"ci.ok":{"input":"payload"}},"actions":{"deploy.run":{"input":"payload","output":"payload","class":"ops","revert":"deploy.undo","release":"deploy.clean","reversible":true},"deploy.undo":{"input":"payload","output":"payload"},"deploy.clean":{"input":"payload","output":"payload"}},"messages":{"note":{"payload":"rec","template":"k={{k}}","ack":{"kind":"none"}}},"root":"main","protocols":{"child":{"states":["open","done"],"start":"open","final":["done"],"data":"payload","engineManagedFields":{"tags":{"default":["init"],"allowFromParentEffect":true}},"children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"check","check":"ci.ok","args":{"tags":{"$field":"tags"}}}],"then":[]}]},"main":{"states":["open","mid","done"],"start":"open","final":["done"],"data":"payload","openData":"open-payload","engineManagedFields":{"tags":{"default":["init"],"allowFromParentEffect":true},"pendingClass":{"allowFromParentEffect":false}},"predecessorField":"prev","roleViews":{"backup":{"view":"blind"}},"children":["child"],"bounds":{"shared":{"max":2,"byField":{"field":"area","values":{"a":3}},"onLimit":"owner"}},"steps":[{"name":"s1","from":"open","to":"mid","optional":true,"bound":{"max":1.0,"byField":{"field":"area","values":{"big":4294967296,"maxSafe":9007199254740991}},"onLimit":"owner"},"needs":[{"kind":"answer","roles":["owner"],"shape":"un","variants":["one"]},{"kind":"any","of":[{"kind":"check","check":"ci.ok","args":{"tags":{"$literal":["x"]}}},{"kind":"check","check":"ci.ok","args":{"tags":{"$field":"tags"}}}]},{"kind":"authorization","class":"ops"},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops"]},{"kind":"children","protocol":"child","condition":"state","state":"done","allowEmpty":true},{"kind":"children","condition":"ended","allowEmpty":false},{"kind":"message","messageKind":"note","fromRoles":["owner"]}],"then":[{"kind":"record-data","mode":"set","targetField":"area","fromAnswerField":"tag"},{"kind":"record-data","mode":"append","targetField":"tags","value":{"$answer":"tag"}},{"kind":"record-data","mode":"set","targetField":"rec","valueMap":{"k":{"$field":"area"}}},{"kind":"open-child","protocol":"child","forRole":"owner","seatScopeFromField":"area","dataMap":{"area":{"$field":"area"},"tags":{"$field":"tags"}}},{"kind":"emit-message","messageKind":"note","toRole":"backup","payloadMap":{"k":{"$field":"area"}}},{"kind":"call-action","action":"deploy.run","args":{"tags":{"$field":"tags"}}}]},{"name":"s2","from":"mid","to":"done","bound":{"ref":"shared"},"needs":[{"kind":"bound-reached","step":"s1"},{"kind":"answer","roles":["owner"],"shape":"un","variants":["one"]}],"then":[]}]}},"roster":{"seating":{"owner":{"provider":"p1","model":"m1","effort":"high","fallback":{"provider":"p2","model":"m2","effort":"low"}}},"caps":{"acct":0.75},"spendCapUsd":250.0,"grants":{"owner":{"files":[{"root":"."}]},"extra-grant":{"clock":true,"process":[{"executable":"git","argsPrefix":["status"]}],"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"]}],"git":{"repos":["aitoroses/telar"],"pushBranches":["feat/demo"]}}}}}"#;

    fn stored(value: &Value) -> StoredInstallationSpec {
        StoredInstallationSpec::from_json_str(&value.to_string()).unwrap()
    }

    #[test]
    fn all_published_hash_vectors_match_and_cases_roundtrip() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let vectors = doc["hashVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 7);
        for entry in vectors {
            let name = entry["name"].as_str().unwrap();
            let exp = &entry["expected"];
            let inst = stored(&entry["spec"])
                .admit()
                .unwrap_or_else(|e| panic!("vector {name} failed admission: {e:?}"));
            let v = inst.version();
            assert_eq!(v.cases_hash().as_str(), exp["casesHash"].as_str().unwrap());
            assert_eq!(
                v.roster_hash().as_str(),
                exp["rosterHash"].as_str().unwrap()
            );
            assert_eq!(v.spec_hash().as_str(), exp["specHash"].as_str().unwrap());
            let rt = CasesSpec::from_canonical_json(inst.cases().canonical_cases_json()).unwrap();
            assert_eq!(rt.cases_hash(), inst.cases().cases_hash());
        }
    }

    #[test]
    fn rejected_admission_vector_reports_exact_field_path_without_spurious_roster_errors() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let rejected = &doc["rejectedAdmissionVectors"][0];
        let errs = stored(&rejected["spec"]).admit().unwrap_err();
        let field = rejected["expectInvalidField"].as_str().unwrap();
        assert!(errs.iter().any(|e| e.path == field), "got {errs:?}");
        assert!(!errs.iter().any(|e| e.path.starts_with("roster.")));
    }

    #[test]
    fn sb1_f8_n2_admit_exercises_every_published_shape_and_field_path_rejections() {
        let all_shapes = parse_strict_json(ALL_SHAPES_JSON).unwrap();
        let installed = StoredInstallationSpec::from_json_str(ALL_SHAPES_JSON)
            .unwrap()
            .admit()
            .unwrap();
        let main = &installed.cases().protocols()[&ProtocolName::new("main").unwrap()];
        let (_, bound) = main.resolve_bound(&main.steps[0]).unwrap();
        assert_eq!(bound.max, BoundLimit::new(1).unwrap());
        let bf = bound.by_field.as_ref().unwrap();
        assert_eq!(bf.values["big"], BoundLimit::new(4_294_967_296).unwrap());
        assert_eq!(
            bf.values["maxSafe"],
            BoundLimit::new(9_007_199_254_740_991).unwrap()
        );
        assert_eq!(
            installed.cases().messages()[&MessageKindName::new("note").unwrap()].ack,
            AckDecl::None
        );
        let owner = &installed.roster().seating[&RoleName::new("owner").unwrap()];
        assert_eq!(owner.fallback.as_ref().unwrap().provider, "p2");
        assert_eq!(installed.roster().spend_cap_usd, Some(250.0));
        assert!(installed.roster().grants.contains_key("extra-grant"));

        let empty_arr = BTreeMap::from([(String::from("tags"), ExactJson::Array(Vec::new()))]);
        let errs = validate_data_map(
            &SchemaName::new("payload").unwrap(),
            &empty_arr,
            installed.cases().schemas(),
            &ValidatorRegistry::new(),
        );
        assert!(errs.iter().any(|e| e.path == "tags"), "got {errs:?}");

        let mut bad_lit = all_shapes.clone();
        bad_lit["schemas"]["lit"]["value"] = json!(null);
        let lit_errs = stored(&bad_lit).admit().unwrap_err();
        assert!(lit_errs.iter().any(|e| e.path == "schemas.lit.value"));

        let mut missing_state = all_shapes;
        missing_state["protocols"]["main"]["steps"][0]["needs"][4]
            .as_object_mut()
            .unwrap()
            .remove("state");
        let st_errs = stored(&missing_state).admit().unwrap_err();
        assert!(
            st_errs
                .iter()
                .any(|e| e.path == "protocols.main.steps[0].needs[4].state"),
            "got {st_errs:?}"
        );
    }

    #[test]
    fn f12_non_integer_bound_rejected_at_field_path() {
        let bad_noncanon = ALL_SHAPES_JSON.replace("\"max\":1.0", "\"max\":1.00000000000000001");
        let noncanon_errs = InstallationSpec::from_json(&bad_noncanon).unwrap_err();
        assert!(
            noncanon_errs
                .iter()
                .any(|e| e.path == "protocols.main.steps[0].bound.max")
        );
        let bad_canon = ALL_SHAPES_JSON.replace("\"max\":1.0", "\"max\":1.0000000000000002");
        let canon_errs = StoredInstallationSpec::from_json_str(&bad_canon)
            .unwrap()
            .admit()
            .unwrap_err();
        assert!(
            canon_errs.iter().any(|e| {
                e.path == "protocols.main.steps[0].bound.max"
                    && e.message.contains("expected integer")
            }),
            "got {canon_errs:?}"
        );
    }

    fn spec_with_bound(raw_max: &str) -> String {
        let mut spec = parse_strict_json(VECTORS_JSON).unwrap()["hashVectors"][0]["spec"].clone();
        spec["protocols"]["release"]["steps"][0]["bound"] =
            json!({ "max": 777, "onLimit": "owner" });
        spec.to_string().replace("777", raw_max)
    }

    #[test]
    fn f14_bound_cap_rejects_above_safe_integer_and_roundtrips_max_safe() {
        for over in ["9007199254740992.0", "9007199254740993.0", "1e25"] {
            let errs = InstallationSpec::from_json(&spec_with_bound(over)).unwrap_err();
            assert!(
                errs.iter()
                    .any(|e| e.path == "protocols.release.steps[0].bound.max")
            );
        }
        let max_spec = StoredInstallationSpec::from_json_str(&spec_with_bound("9007199254740991"))
            .unwrap()
            .admit()
            .unwrap();
        let max_float =
            StoredInstallationSpec::from_json_str(&spec_with_bound("9007199254740991.0"))
                .unwrap()
                .admit()
                .unwrap();
        assert_eq!(
            max_spec.cases().cases_hash(),
            max_float.cases().cases_hash()
        );
        let reopened =
            CasesSpec::from_canonical_json(max_spec.cases().canonical_cases_json()).unwrap();
        let rel = ProtocolName::new("release").unwrap();
        let live_bound = max_spec.cases().protocols()[&rel].steps[0].bound.as_ref();
        let Some(StepBound::Inline(inner)) = live_bound else {
            panic!("expected inline bound");
        };
        assert_eq!(inner.max, BoundLimit::new(9_007_199_254_740_991).unwrap());
        assert_eq!(
            live_bound,
            reopened.protocols()[&rel].steps[0].bound.as_ref()
        );
        assert_eq!(max_spec.cases().cases_hash(), reopened.cases_hash());
        let over_bf = ALL_SHAPES_JSON.replace("9007199254740991", "9007199254740992");
        let bf_errs = StoredInstallationSpec::from_json_str(&over_bf)
            .unwrap()
            .admit()
            .unwrap_err();
        assert!(
            bf_errs
                .iter()
                .any(|e| e.path == "protocols.main.steps[0].bound.byField.values.maxSafe")
        );
    }

    #[test]
    fn unbounded_cycle_and_graph_and_unknown_refs_fail_semantic_admission() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let mut unbounded = doc["hashVectors"][2]["spec"].clone();
        unbounded["protocols"]["release"]["steps"][2]
            .as_object_mut()
            .unwrap()
            .remove("bound");
        let cyc_errs = stored(&unbounded).admit().unwrap_err();
        assert!(
            cyc_errs
                .iter()
                .any(|e| e.kind == SpecProblemKind::UnboundedCycle),
            "got {cyc_errs:?}"
        );

        let mut bad_graph = doc["hashVectors"][0]["spec"].clone();
        bad_graph["governedBy"] = json!("missing-class");
        bad_graph["protocols"]["release"]["steps"][0]["from"] = json!("released");
        let graph_errs = stored(&bad_graph).admit().unwrap_err();
        assert!(graph_errs.iter().any(|e| e.path == "governedBy"));
        assert!(
            graph_errs
                .iter()
                .any(|e| e.kind == SpecProblemKind::InvalidGraph)
        );
    }

    #[test]
    fn sb2_f9_unreachable_and_dead_end_states_rejected_with_field_paths() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let mut unreachable = doc["hashVectors"][0]["spec"].clone();
        unreachable["protocols"]["release"]["states"]
            .as_array_mut()
            .unwrap()
            .push(json!("orphan"));
        let errs = stored(&unreachable).admit().unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.path == "protocols.release.states[3]" && e.kind == SpecProblemKind::InvalidGraph
            }),
            "got {errs:?}"
        );

        let mut dead_end = doc["hashVectors"][0]["spec"].clone();
        dead_end["protocols"]["release"]["states"]
            .as_array_mut()
            .unwrap()
            .push(json!("dead"));
        dead_end["protocols"]["release"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "go-dead",
                "from": "boarded",
                "to": "dead",
                "needs": [{ "kind": "check", "check": "release.ci-green", "args": { "version": { "$field": "version" } } }],
                "then": []
            }));
        let dead_errs = stored(&dead_end).admit().unwrap_err();
        assert!(
            dead_errs.iter().any(|e| {
                e.path == "protocols.release.states[3]" && e.kind == SpecProblemKind::InvalidGraph
            }),
            "got {dead_errs:?}"
        );
    }

    #[test]
    fn t5a_pr1_shared_protocol_bounds_and_step_bound_ref_admission() {
        let mut spec = parse_strict_json(VECTORS_JSON).unwrap()["hashVectors"][2]["spec"].clone();
        spec["protocols"]["release"]["bounds"] = json!({
            "retries": { "max": 3, "onLimit": "owner" }
        });
        spec["protocols"]["release"]["steps"][2]["bound"] = json!({ "ref": "retries" });
        let inst = stored(&spec).admit().unwrap();
        let rel = &inst.cases().protocols()[&ProtocolName::new("release").unwrap()];
        let (key, resolved) = rel.resolve_bound(&rel.steps[2]).unwrap();
        assert_eq!(key, BoundKey::Shared(BoundName::new("retries").unwrap()));
        assert_eq!(resolved.max, BoundLimit::new(3).unwrap());
        assert_eq!(rel.bound_spec(&key), Some(resolved));

        let mut bad_ref = spec.clone();
        bad_ref["protocols"]["release"]["steps"][2]["bound"] = json!({ "ref": "missing" });
        let errs = stored(&bad_ref).admit().unwrap_err();
        assert!(errs.iter().any(|e| {
            e.path == "protocols.release.steps[2].bound.ref"
                && e.kind == SpecProblemKind::UnknownReference
        }));

        let mut bad_role = spec.clone();
        bad_role["protocols"]["release"]["bounds"]["retries"]["onLimit"] = json!("ghost");
        let role_errs = stored(&bad_role).admit().unwrap_err();
        assert!(role_errs.iter().any(|e| {
            e.path == "protocols.release.bounds.retries.onLimit"
                && e.kind == SpecProblemKind::UnknownReference
        }));

        let bad_near = spec
            .to_string()
            .replace("\"max\":3", "\"max\":1.00000000000000001");
        let near_errs = InstallationSpec::from_json(&bad_near).unwrap_err();
        assert!(
            near_errs
                .iter()
                .any(|e| e.path == "protocols.release.bounds.retries.max"),
            "got {near_errs:?}"
        );
        let bad_canon = spec
            .to_string()
            .replace("\"max\":3", "\"max\":1.0000000000000002");
        let canon_errs = StoredInstallationSpec::from_json_str(&bad_canon)
            .unwrap()
            .admit()
            .unwrap_err();
        assert!(
            canon_errs.iter().any(|e| {
                e.path == "protocols.release.bounds.retries.max"
                    && e.message.contains("expected integer")
            }),
            "got {canon_errs:?}"
        );
    }

    #[test]
    fn t5a_pr1_oq1_children_one_of_and_non_empty_string() {
        assert!(NonEmptyString::new("").is_err());
        assert_eq!(NonEmptyString::new("ok").unwrap().as_str(), "ok");

        let mut ended_with_state = parse_strict_json(ALL_SHAPES_JSON).unwrap();
        ended_with_state["protocols"]["main"]["steps"][0]["needs"][5]["state"] = json!("done");
        let errs = stored(&ended_with_state).admit().unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.main.steps[0].needs[5].state"),
            "got {errs:?}"
        );

        let bad_excl = ALL_SHAPES_JSON.replace(
            "\"exclusiveMin\":-1",
            "\"exclusiveMin\":1.00000000000000001",
        );
        let excl_errs = InstallationSpec::from_json(&bad_excl).unwrap_err();
        assert!(
            excl_errs
                .iter()
                .any(|e| e.path == "schemas.num.exclusiveMin"),
            "got {excl_errs:?}"
        );

        let bad_def =
            ALL_SHAPES_JSON.replace("\"default\":[\"init\"]", "\"default\":1.00000000000000001");
        let def_errs = InstallationSpec::from_json(&bad_def).unwrap_err();
        assert!(
            def_errs
                .iter()
                .any(|e| e.path == "protocols.child.engineManagedFields.tags.default"),
            "got {def_errs:?}"
        );
    }
}
