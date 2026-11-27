#[cfg(test)]
mod tests {
    use core::num::NonZeroU64;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        AckDecl, BoundLimit, CasesSpec, MessageKindName, ProtocolName, RoleName, SchemaName,
        StoredInstallationSpec, ValidatorRegistry, parse_strict_json, validate_data_map,
    };

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");
    const ALL_SHAPES_JSON: &str = r#"{"format":"telar.spec/1","profile":"m1","name":"all-shapes","governedBy":"ops","schemas":{"tag-str":{"kind":"string","brand":"Tag","nonEmpty":true},"num":{"kind":"number","brand":"Count","integer":true,"min":0,"max":10},"flag":{"kind":"boolean","brand":"Flag"},"lit":{"kind":"literal","value":"v1"},"en":{"kind":"enum","values":["a","b"]},"arr":{"kind":"array","item":{"kind":"ref","schema":"tag-str"},"nonEmpty":true},"un":{"kind":"union","tag":"t","variants":{"one":{"kind":"struct","fields":{"t":{"schema":{"kind":"literal","value":"one"}}}}}},"payload":{"kind":"struct","validator":"telar.std/brief/1","fields":{"tags":{"schema":{"kind":"ref","schema":"arr"}},"n":{"schema":{"kind":"ref","schema":"num"},"optional":true},"f":{"schema":{"kind":"ref","schema":"flag"},"optional":true},"l":{"schema":{"kind":"ref","schema":"lit"},"optional":true},"e":{"schema":{"kind":"ref","schema":"en"},"optional":true},"u":{"schema":{"kind":"ref","schema":"un"},"optional":true}}}},"classes":{"ops":{"authorizedRoles":["owner"],"delegatedWhenAway":[{"role":"backup","forRole":"owner"}],"requires":["ci.ok"],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"backup":{"view":"lineage","includePredecessor":true}},"checks":{"ci.ok":{"input":"payload"}},"actions":{"deploy.run":{"input":"payload","output":"payload","class":"ops","revert":"deploy.undo","release":"deploy.clean","reversible":true},"deploy.undo":{"input":"payload","output":"payload"},"deploy.clean":{"input":"payload","output":"payload"}},"messages":{"note":{"payload":"payload","template":"tags={{tags}}","ack":{"kind":"none"}}},"root":"main","protocols":{"child":{"states":["open","done"],"start":"open","final":["done"],"data":"payload","children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"check","check":"ci.ok","args":{"tags":{"$field":"tags"}}}],"then":[]}]},"main":{"states":["open","mid","done"],"start":"open","final":["done"],"data":"payload","openData":"payload","engineManagedFields":{"tags":{"default":["init"],"allowFromParentEffect":true}},"predecessorField":"tags","roleViews":{"backup":{"view":"blind"}},"children":["child"],"steps":[{"name":"s1","from":"open","to":"mid","optional":true,"bound":{"max":1.0,"byField":{"field":"tags","values":{"big":4294967296,"huge":1e25}},"onLimit":"owner"},"needs":[{"kind":"any","of":[{"kind":"check","check":"ci.ok","args":{"tags":{"$literal":["x"]}}},{"kind":"answer","roles":["owner"],"shape":"payload","variants":["ok"]}]},{"kind":"authorization","class":"ops"},{"kind":"authorization","classFromCaseField":"tags","allowedClasses":["ops"]},{"kind":"children","protocol":"child","condition":"state","state":"done","allowEmpty":true},{"kind":"children","condition":"ended","allowEmpty":false},{"kind":"message","messageKind":"note","fromRoles":["owner"]}],"then":[{"kind":"record-data","mode":"set","targetField":"tags","fromAnswerField":"tags"},{"kind":"record-data","mode":"append","targetField":"tags","value":{"$answer":"tags"}},{"kind":"record-data","mode":"set","targetField":"tags","valueMap":{"k":{"$field":"tags"}}},{"kind":"open-child","protocol":"child","forRole":"owner","seatScopeFromField":"tags","dataMap":{"tags":{"$field":"tags"}}},{"kind":"emit-message","messageKind":"note","toRole":"backup","payloadMap":{"tags":{"$field":"tags"}}},{"kind":"call-action","action":"deploy.run","args":{"tags":{"$field":"tags"}}}]},{"name":"s2","from":"mid","to":"done","needs":[{"kind":"bound-reached","step":"s1"}],"then":[]}]}},"roster":{"seating":{"owner":{"provider":"p1","model":"m1","effort":"high","fallback":{"provider":"p2","model":"m2","effort":"low"}}},"caps":{"acct":0.75},"spendCapUsd":250.0,"grants":{"owner":{"files":{"root":"."}},"extra-grant":["read"]}}}"#;

    #[test]
    fn all_published_hash_vectors_match_and_cases_roundtrip() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let vectors = doc["hashVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 7);
        for entry in vectors {
            let name = entry["name"].as_str().unwrap();
            let expected = &entry["expected"];
            let installed = StoredInstallationSpec::from_value(entry["spec"].clone())
                .admit()
                .unwrap_or_else(|e| panic!("vector {name} failed admission: {e:?}"));
            assert_eq!(
                installed.version().cases_hash().as_str(),
                expected["casesHash"].as_str().unwrap(),
                "casesHash mismatch on {name}"
            );
            assert_eq!(
                installed.version().roster_hash().as_str(),
                expected["rosterHash"].as_str().unwrap(),
                "rosterHash mismatch on {name}"
            );
            assert_eq!(
                installed.version().spec_hash().as_str(),
                expected["specHash"].as_str().unwrap(),
                "specHash mismatch on {name}"
            );
            let roundtrip =
                CasesSpec::from_canonical_json(installed.cases().canonical_cases_json()).unwrap();
            assert_eq!(roundtrip.cases_hash(), installed.cases().cases_hash());
        }
    }

    #[test]
    fn rejected_admission_vector_reports_exact_field_path_without_spurious_roster_errors() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let rejected = &doc["rejectedAdmissionVectors"][0];
        let errs = StoredInstallationSpec::from_value(rejected["spec"].clone())
            .admit()
            .unwrap_err();
        let expected_field = rejected["expectInvalidField"].as_str().unwrap();
        assert!(
            errs.iter().any(|e| e.path == expected_field),
            "got {errs:?}"
        );
        assert!(
            !errs.iter().any(|e| e.path.starts_with("roster.")),
            "spurious roster diagnostic: {errs:?}"
        );
    }

    #[test]
    fn sb1_f8_n2_admit_exercises_every_published_shape_and_field_path_rejections() {
        let all_shapes = parse_strict_json(ALL_SHAPES_JSON).unwrap();
        let installed = StoredInstallationSpec::from_value(all_shapes.clone())
            .admit()
            .unwrap();
        let main = &installed.cases().protocols()[&ProtocolName::new("main").unwrap()];
        let bound = main.steps[0].bound.as_ref().unwrap();
        assert_eq!(bound.max, BoundLimit::U64(NonZeroU64::new(1).unwrap()));
        let bf = bound.by_field.as_ref().unwrap();
        assert_eq!(
            bf.values["big"],
            BoundLimit::U64(NonZeroU64::new(4_294_967_296).unwrap())
        );
        assert!(matches!(bf.values["huge"], BoundLimit::ExceedsU64(_)));
        assert_eq!(
            installed.cases().messages()[&MessageKindName::new("note").unwrap()].ack,
            AckDecl::None
        );
        let owner = &installed.roster().seating[&RoleName::new("owner").unwrap()];
        assert_eq!(owner.fallback.as_ref().unwrap().provider, "p2");
        assert_eq!(installed.roster().spend_cap_usd, Some(250.0));
        assert!(installed.roster().grants.contains_key("extra-grant"));

        let empty_arr = BTreeMap::from([(String::from("tags"), json!([]))]);
        let errs = validate_data_map(
            &SchemaName::new("payload").unwrap(),
            &empty_arr,
            installed.cases().schemas(),
            &ValidatorRegistry::new(),
        );
        assert!(errs.iter().any(|e| e.path == "tags"), "got {errs:?}");

        let mut bad_lit = all_shapes.clone();
        bad_lit["schemas"]["lit"]["value"] = json!(null);
        let lit_errs = StoredInstallationSpec::from_value(bad_lit)
            .admit()
            .unwrap_err();
        assert!(lit_errs.iter().any(|e| e.path == "schemas.lit.value"));

        let mut missing_state = all_shapes;
        missing_state["protocols"]["main"]["steps"][0]["needs"][3]
            .as_object_mut()
            .unwrap()
            .remove("state");
        let st_errs = StoredInstallationSpec::from_value(missing_state)
            .admit()
            .unwrap_err();
        assert!(
            st_errs
                .iter()
                .any(|e| e.path == "protocols.main.steps[0].needs[3].state"),
            "got {st_errs:?}"
        );
    }
}
