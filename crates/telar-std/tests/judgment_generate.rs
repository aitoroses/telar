#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{StoredInstallationSpec, sha256_hex};
    use telar_std::judgment::{ENGINE_FIELDS, JudgmentError, JudgmentSpec};

    const VECTORS: &str = include_str!("../../../docs/design/examples/std-judgment-vectors.json");

    fn vectors() -> Vec<Value> {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        doc["vectors"].as_array().unwrap().clone()
    }

    fn spec_of(input: &Value) -> JudgmentSpec {
        serde_json::from_value(input.clone()).unwrap()
    }

    fn full_spec(input: &Value) -> Value {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        let mut spec = doc["specShell"].clone();
        spec["root"] = input["question"].clone();
        spec_of(input)
            .generate()
            .unwrap()
            .install_into(&mut spec)
            .unwrap();
        spec
    }

    fn mutated(vector: &str, edit: impl FnOnce(&mut Value)) -> JudgmentSpec {
        let mut input = vectors().iter().find(|v| v["name"] == vector).unwrap()["input"].clone();
        edit(&mut input);
        spec_of(&input)
    }

    #[test]
    fn every_vector_regenerates_byte_equal_and_is_admitted_in_a_full_spec() {
        for vector in vectors() {
            let name = vector["name"].as_str().unwrap();
            let protocol = spec_of(&vector["input"]).generate().unwrap();
            let jcs = vector["protocolJcs"].as_str().unwrap();
            assert_eq!(protocol.canonical().unwrap(), jcs, "{name} jcs");
            assert_eq!(protocol.hash().unwrap(), vector["protocolHash"], "{name}");
            assert_eq!(sha256_hex(jcs), vector["protocolHash"], "{name} sha256");
            assert_eq!(
                &serde_json::from_str::<Value>(jcs).unwrap(),
                protocol.as_value()
            );
            let full = full_spec(&vector["input"]);
            let admitted = StoredInstallationSpec::from_json_str(&full.to_string())
                .unwrap()
                .admit();
            assert!(admitted.is_ok(), "{name}: {:?}", admitted.err());
        }
    }

    #[test]
    fn judgment_kind_record_rejects_reserved_field_collision() {
        for field in ENGINE_FIELDS {
            let kind = mutated("kind-score-3", |input| {
                input["kind"]["custom"]["record"] = json!([field]);
            });
            assert_eq!(
                kind.generate().unwrap_err(),
                JudgmentError::ReservedRecordField {
                    field: field.to_owned()
                },
                "{field}"
            );
        }
    }

    #[test]
    fn the_generator_refuses_a_kind_or_ladder_it_cannot_build() {
        let refused = |vector, edit: fn(&mut Value)| mutated(vector, edit).generate().unwrap_err();
        assert!(matches!(
            refused("kind-score-3", |i| {
                i["kind"]["custom"]["fields"]["cost"] = json!({ "schema": { "kind": "number" } });
            }),
            JudgmentError::ReservedKindField { .. }
        ));
        assert!(matches!(
            refused("kind-score-3", |i| i["kind"]["custom"]["record"] =
                json!(["missing"])),
            JudgmentError::Invalid(_)
        ));
        assert!(matches!(
            refused("choice-struct-3", |i| i["rungs"][2] =
                json!({ "role": "judge", "label": "medium" })),
            JudgmentError::Invalid(_)
        ));
        assert!(matches!(
            refused("choice-struct-3", |i| i["rationale"] =
                json!({ "kind": "number" })),
            JudgmentError::Invalid(_)
        ));
        assert!(matches!(
            refused("choice-struct-3", |i| i["kind"]["choice"]["options"] =
                json!(["Yes"])),
            JudgmentError::NotAnIdentifier { .. }
        ));
    }

    #[test]
    fn outcome_effects_follow_the_settling_fields_and_install_refuses_a_collision() {
        let effect = json!({ "kind": "record-data", "mode": "set", "targetField": "subject",
                             "value": { "$literal": "done" } });
        let protocol = mutated("choice-string-1", |input| {
            input["outcomeEffects"] = json!({ "one": [effect] });
        })
        .generate()
        .unwrap();
        let steps = &protocol.as_value()["protocols"]["pick-one"]["steps"];
        let settle: Vec<_> = steps
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["name"] == "settle-0-one")
            .flat_map(|s| s["then"].as_array().unwrap().iter())
            .map(|e| e["targetField"].as_str().unwrap())
            .collect();
        assert_eq!(settle, ["settled", "settledRungIndex", "subject"]);
        let mut full = full_spec(&vectors()[1]["input"]);
        let again = protocol.install_into(&mut full).unwrap_err();
        assert!(matches!(again, JudgmentError::Collision { .. }));
        let mut bare = json!({ "roles": {}, "schemas": {}, "checks": {}, "protocols": {} });
        assert_eq!(
            protocol.install_into(&mut bare).unwrap_err(),
            JudgmentError::UnknownRole(String::from("judge"))
        );
    }
}
