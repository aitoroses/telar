#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        Audience, CasesSpec, ExactJson, FieldProblem, InstallationSpec, JsonPointer, MaxLength,
        NamespacedName, NonEmptyString, ProblemCode, ProtocolName, SchemaName, SpecProblem,
        StateName, StoredInstallationSpec, TypeSchemaKind, ValidatorId, ValidatorRegistry,
        ValueValidator, parse_exact_json, parse_strict_json, validate_data_map, validate_value,
    };

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-spec-vectors.json");

    struct NoBang;

    impl ValueValidator for NoBang {
        fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
            if value.as_str().is_some_and(|s| s.contains('!')) {
                return vec![FieldProblem::new(
                    at.clone(),
                    ProblemCode::Validator(ValidatorId::new("test.ns/no-bang/1").unwrap()),
                    NonEmptyString::new("bang forbidden").unwrap(),
                    NonEmptyString::new("remove '!' from text").unwrap(),
                )];
            }
            Vec::new()
        }
    }

    #[test]
    fn data_map_fields_report_the_same_problems_as_an_owned_object() {
        let mut spec = base_spec();
        spec["schemas"]["message"] = json!({
            "kind": "struct",
            "fields": {
                "text": { "schema": { "kind": "string", "validator": "test.ns/no-bang/1" } },
                "subject": {
                    "schema": { "kind": "array", "item": {
                        "kind": "string", "validator": "test.ns/no-bang/1"
                    }},
                    "optional": true
                },
                "ready": { "schema": { "kind": "boolean" } }
            }
        });
        let inst = admit(&spec).unwrap();
        let schemas = inst.cases().schemas();
        let name = SchemaName::new("message").unwrap();
        let mut registry = ValidatorRegistry::new();
        registry.register("test.ns/no-bang/1", Box::new(NoBang));
        for (raw, paths) in [
            (r#"{"text":"ok","ready":true}"#, vec![]),
            (
                r#"{"text":"!","x/y~z":null}"#,
                vec!["x~1y~0z", "ready", "text"],
            ),
            (
                r#"{"text":true,"subject":0,"ready":"yes"}"#,
                vec!["ready", "subject", "text"],
            ),
            (
                r#"{"text":"ok","subject":["ok","!",false],"ready":true}"#,
                vec!["subject/1", "subject/2"],
            ),
        ] {
            let value = parse_exact_json(raw).unwrap();
            let expected = validate_value(&schemas[&name], &value, schemas, &registry);
            assert_eq!(
                expected.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
                paths
            );
            let actual = validate_data_map(&name, value.as_object().unwrap(), schemas, &registry);
            assert_eq!(actual, expected);
        }
    }

    fn base_spec() -> Value {
        parse_strict_json(VECTORS_JSON).unwrap()["hashVectors"][0]["spec"].clone()
    }

    fn admit(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&val.to_string())?.admit()
    }

    fn annotated_spec() -> Value {
        let mut spec = base_spec();
        spec["schemas"]["ann-str"] = json!({
            "kind": "string", "nonEmpty": true, "maxLength": 80,
            "validator": "telar.std/prose/1", "description": "One-line summary",
            "examples": ["CI is green"], "audience": "person"
        });
        spec["schemas"]["ann-num"] = json!({
            "kind": "number", "integer": true, "min": 1,
            "description": "Retry count", "examples": [1, 2], "audience": "agent"
        });
        spec["schemas"]["ann-bool"] = json!({
            "kind": "boolean", "description": "Ready flag", "examples": [true], "audience": "agent"
        });
        spec["schemas"]["ann-lit"] = json!({
            "kind": "literal", "value": "ok", "description": "Fixed tag",
            "examples": ["ok"], "audience": "agent"
        });
        spec["schemas"]["ann-enum"] = json!({
            "kind": "enum", "values": ["low", "high"], "description": "Priority",
            "examples": ["low"], "audience": "person"
        });
        spec["schemas"]["ann-arr"] = json!({
            "kind": "array",
            "item": { "kind": "ref", "schema": "ann-str", "description": "Line item", "audience": "person" },
            "description": "Lines", "examples": [["first"]], "audience": "person"
        });
        spec["schemas"]["ann-struct"] = json!({
            "kind": "struct",
            "fields": { "note": { "schema": { "kind": "ref", "schema": "ann-str" } } },
            "description": "Note record", "examples": [{ "note": "hi" }], "audience": "person"
        });
        spec["schemas"]["ann-union"] = json!({
            "kind": "union", "tag": "_tag",
            "variants": { "One": { "kind": "struct", "fields": { "_tag": { "schema": { "kind": "literal", "value": "One" } } } } },
            "description": "Choice", "examples": [{ "_tag": "One" }], "audience": "agent"
        });
        spec
    }

    #[test]
    fn annotations_on_every_type_schema_kind_admit_and_affect_cases_hash() {
        let spec = annotated_spec();
        let installed = admit(&spec).unwrap();
        let ann_str = &installed.cases().schemas()[&SchemaName::new("ann-str").unwrap()];
        assert_eq!(
            ann_str
                .annotations
                .description
                .as_ref()
                .map(NonEmptyString::as_str),
            Some("One-line summary")
        );
        assert_eq!(ann_str.annotations.audience, Some(Audience::Person));
        assert_eq!(
            ann_str.annotations.examples,
            vec![ExactJson::String(String::from("CI is green"))]
        );
        assert_eq!(
            ann_str.kind,
            TypeSchemaKind::String {
                brand: None,
                non_empty: true,
                max_length: MaxLength::new(80),
                validator: Some(ValidatorId::new("telar.std/prose/1").unwrap()),
            }
        );
        let rt = CasesSpec::from_canonical_json(installed.cases().canonical_cases_json()).unwrap();
        assert_eq!(rt.cases_hash(), installed.cases().cases_hash());
        let mut changed = spec;
        changed["schemas"]["ann-str"]["description"] = json!("Different summary");
        assert_ne!(
            installed.cases().cases_hash(),
            admit(&changed).unwrap().cases().cases_hash()
        );
    }

    #[test]
    fn string_max_length_and_validator_are_enforced() {
        let mut spec = base_spec();
        spec["schemas"]["short"] = json!({
            "kind": "string", "nonEmpty": true, "maxLength": 4, "validator": "test.ns/no-bang/1"
        });
        let installed = admit(&spec).unwrap();
        let schemas = installed.cases().schemas();
        let short = &schemas[&SchemaName::new("short").unwrap()];
        let mut reg = ValidatorRegistry::new();
        reg.register("test.ns/no-bang/1", Box::new(NoBang));

        let ok = validate_value(
            short,
            &parse_exact_json(r#""café""#).unwrap(),
            schemas,
            &reg,
        );
        assert_eq!(ok, vec![]);
        let too_long = validate_value(
            short,
            &parse_exact_json(r#""caféx""#).unwrap(),
            schemas,
            &reg,
        );
        assert_eq!(too_long.len(), 1);
        let bad_val = validate_value(short, &parse_exact_json(r#""ok!""#).unwrap(), schemas, &reg);
        assert_eq!(bad_val.len(), 1);
    }

    #[test]
    fn invalid_max_length_validator_and_annotations_are_rejected() {
        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992_i64),
        ] {
            let mut s = base_spec();
            s["schemas"]["bad"] = json!({ "kind": "string", "maxLength": bad });
            let errs = admit(&s).unwrap_err();
            assert!(errs.iter().any(|e| e.path == "schemas.bad.maxLength"));
        }
        let cases = [
            (
                json!({ "kind": "string", "validator": "not-valid" }),
                "schemas.bad.validator",
            ),
            (
                json!({ "kind": "string", "audience": "human" }),
                "schemas.bad.audience",
            ),
            (
                json!({ "kind": "string", "description": "" }),
                "schemas.bad.description",
            ),
            (
                json!({ "kind": "string", "examples": "not-array" }),
                "schemas.bad.examples",
            ),
        ];
        for (schema, want_path) in cases {
            let mut s = base_spec();
            s["schemas"]["bad"] = schema;
            let errs = admit(&s).unwrap_err();
            assert!(errs.iter().any(|e| e.path == want_path), "{want_path}");
        }
    }

    #[test]
    fn hooks_send_admits_hashes_roundtrips_and_rejects_invalid_names() {
        let base = admit(&base_spec()).unwrap();
        let mut with_hook = base_spec();
        with_hook["hooks"] = json!({ "send": "guild.send" });
        let installed = admit(&with_hook).unwrap();
        assert_eq!(
            installed.cases().hooks().send,
            Some(NamespacedName::new("guild.send").unwrap())
        );
        assert_ne!(installed.cases().cases_hash(), base.cases().cases_hash());
        let rt = CasesSpec::from_canonical_json(installed.cases().canonical_cases_json()).unwrap();
        assert_eq!(rt.cases_hash(), installed.cases().cases_hash());

        let mut bad_name = base_spec();
        bad_name["hooks"] = json!({ "send": "send" });
        let errs = admit(&bad_name).unwrap_err();
        assert!(errs.iter().any(|e| e.path == "hooks.send"));

        let mut unknown_hook = base_spec();
        unknown_hook["hooks"] = json!({ "other": "guild.other" });
        let errs = admit(&unknown_hook).unwrap_err();
        assert!(errs.iter().any(|e| e.path == "hooks.other"));
    }

    #[test]
    fn standing_states_admit_validate_and_preserve_cases_hash_when_omitted() {
        let base = admit(&base_spec()).unwrap();
        let mut with_standing = base_spec();
        with_standing["protocols"]["release"]["standing"] = json!(["boarded"]);
        let installed = admit(&with_standing).unwrap();
        let proto = &installed.cases().protocols()[&ProtocolName::new("release").unwrap()];
        assert!(proto.is_standing(&StateName::new("boarded").unwrap()));
        assert!(!proto.is_standing(&StateName::new("verified").unwrap()));
        assert!(!proto.is_standing(&StateName::new("released").unwrap()));
        assert_ne!(installed.cases().cases_hash(), base.cases().cases_hash());
        let rt = CasesSpec::from_canonical_json(installed.cases().canonical_cases_json()).unwrap();
        assert_eq!(rt.cases_hash(), installed.cases().cases_hash());

        let mut unknown = base_spec();
        unknown["protocols"]["release"]["standing"] = json!(["ghost"]);
        let errs = admit(&unknown).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.release.standing[0]"),
            "{errs:?}"
        );

        let mut final_state = base_spec();
        final_state["protocols"]["release"]["standing"] = json!(["released"]);
        let errs = admit(&final_state).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.release.standing[0]"),
            "{errs:?}"
        );

        let mut dup = base_spec();
        dup["protocols"]["release"]["standing"] = json!(["boarded", "boarded"]);
        assert!(admit(&dup).is_err());

        let omitted = admit(&base_spec()).unwrap();
        assert_eq!(omitted.cases().cases_hash(), base.cases().cases_hash());
    }
}
