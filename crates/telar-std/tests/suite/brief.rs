#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        ExactJson, JsonPointer, MessageKindName, NonEmptyString, SchemaName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json, validate_value,
    };
    use telar_std::brief::{
        BRIEF_V2_VALIDATOR_ID, BRIEF_VALIDATOR_ID, Brief, BriefError, BriefOption,
        BriefRecommendation, Urgency,
    };

    const PARITY_JSON: &str =
        include_str!("../../../../docs/design/examples/std-brief-parity.json");

    fn brief_spec() -> Value {
        json!({
            "format": "telar.spec/1", "name": "brief-test", "governedBy": "ops",
            "schemas": {
                "brief": {
                    "kind": "struct",
                    "validator": BRIEF_VALIDATOR_ID,
                    "fields": {
                        "headline": { "schema": { "kind": "string", "nonEmpty": true } },
                        "context": { "schema": { "kind": "string", "nonEmpty": true } },
                        "ask": { "schema": { "kind": "string", "nonEmpty": true } },
                        "options": {
                            "schema": {
                                "kind": "array", "nonEmpty": true,
                                "item": { "kind": "struct", "fields": {
                                    "id": { "schema": { "kind": "string", "nonEmpty": true } },
                                    "label": { "schema": { "kind": "string", "nonEmpty": true } },
                                    "consequence": { "schema": { "kind": "string", "nonEmpty": true } }
                                } }
                            }
                        },
                        "recommendation": { "schema": { "kind": "struct", "fields": {
                            "optionId": { "schema": { "kind": "string", "nonEmpty": true } },
                            "reason": { "schema": { "kind": "string", "nonEmpty": true } }
                        } } },
                        "evidence": {
                            "schema": {
                                "kind": "array",
                                "item": { "kind": "struct", "fields": {
                                    "kind": { "schema": { "kind": "string", "nonEmpty": true } },
                                    "id": { "schema": { "kind": "string", "nonEmpty": true } },
                                    "title": { "schema": { "kind": "string", "nonEmpty": true } }
                                } }
                            }
                        },
                        "urgency": { "schema": { "kind": "enum", "values": ["low", "normal", "blocking"] } }
                    }
                }
            },
            "classes": { "ops": { "authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false } },
            "roles": { "owner": { "view": "all" } },
            "checks": {}, "actions": {}, "messages": {}, "root": "p",
            "protocols": { "p": { "states": ["open", "done"], "start": "open", "final": ["done"], "data": "brief", "children": [], "steps": [{ "name": "go", "from": "open", "to": "done", "needs": [], "then": [] }] } },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        })
    }

    #[test]
    fn std_brief_parity_fixture_matches_decoder_and_validator_seam() {
        let doc = parse_exact_json(PARITY_JSON).unwrap();
        let spec = StoredInstallationSpec::from_json_str(&brief_spec().to_string())
            .unwrap()
            .admit()
            .unwrap();
        let schemas = spec.cases().schemas();
        let schema = schemas.get(&SchemaName::new("brief").unwrap()).unwrap();
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);

        let valid = doc.get("valid").unwrap().as_array().unwrap();
        for case in valid {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let payload = case.get("payload").unwrap();
            let brief = Brief::from_exact(payload).unwrap();
            assert!(!brief.options().is_empty(), "{name}");
            let errs = validate_value(schema, payload, schemas, &reg);
            assert_eq!(errs, vec![], "valid case {name}");
        }
        let first = Brief::from_exact(valid[0].get("payload").unwrap()).unwrap();
        assert_eq!(first.evidence()[0].kind().as_str(), "pr");
        assert_eq!(first.urgency(), Urgency::Normal);

        for case in doc.get("invalid").unwrap().as_array().unwrap() {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let payload = case.get("payload").unwrap();
            assert!(Brief::from_exact(payload).is_err(), "{name}");
            let errs = validate_value(schema, payload, schemas, &reg);
            assert!(!errs.is_empty(), "invalid case {name}");
        }
    }

    #[test]
    fn brief_constructor_enforces_option_integrity_invariants() {
        let s = |v: &str| NonEmptyString::new(v).unwrap();
        let opt = BriefOption::new(s("a"), s("A"), s("c"));
        let bad_rec = BriefRecommendation::new(s("missing"), s("why"));
        assert_eq!(
            Brief::new(
                (s("h"), s("c"), s("a")),
                vec![],
                bad_rec.clone(),
                vec![],
                Urgency::Low
            )
            .unwrap_err(),
            BriefError::EmptyOptions
        );
        assert_eq!(
            Brief::new(
                (s("h"), s("c"), s("a")),
                vec![opt.clone(), opt.clone()],
                BriefRecommendation::new(s("a"), s("why")),
                vec![],
                Urgency::Normal
            )
            .unwrap_err(),
            BriefError::DuplicateOptionId {
                id: String::from("a")
            }
        );
        assert_eq!(
            Brief::new(
                (s("h"), s("c"), s("a")),
                vec![opt],
                bad_rec,
                vec![],
                Urgency::Blocking
            )
            .unwrap_err(),
            BriefError::UnknownRecommendationOption {
                option_id: String::from("missing")
            }
        );
    }

    #[test]
    fn brief2_renders_refs_as_titled_links() {
        let doc = parse_exact_json(PARITY_JSON).unwrap();
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);
        let v1 = reg.get(BRIEF_VALIDATOR_ID).unwrap();
        let v2 = reg.get(BRIEF_V2_VALIDATOR_ID).unwrap();
        for case in doc.get("v2Render").unwrap().as_array().unwrap() {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let payload = case.get("payload").unwrap();
            let expected = case.get("rendered").and_then(ExactJson::as_str).unwrap();
            assert!(v1.render_text(payload).is_none(), "brief/1 {name}");
            let rendered = v2.render_text(payload).unwrap();
            assert_eq!(rendered, expected, "render mismatch {name}");
        }
    }

    #[test]
    fn brief2_refuses_bare_id_in_evidence_title() {
        let doc = parse_exact_json(PARITY_JSON).unwrap();
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);
        let v2 = reg.get(BRIEF_V2_VALIDATOR_ID).unwrap();
        for case in doc.get("v2Invalid").unwrap().as_array().unwrap() {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let payload = case.get("payload").unwrap();
            let expected_path = case
                .get("expectedPath")
                .and_then(ExactJson::as_str)
                .unwrap();
            let token = case.get("token").and_then(ExactJson::as_str).unwrap();
            let problems = v2.check(payload, &JsonPointer::root());
            assert_eq!(problems.len(), 1, "case {name}");
            let first = problems.first().unwrap();
            assert_eq!(first.path.as_str(), expected_path, "path {name}");
            assert!(first.fix.as_str().contains(token), "fix {name}");
            assert!(v2.render_text(payload).is_none(), "render refused {name}");
        }
    }

    #[test]
    fn brief2_template_renders_markdown_and_replays() {
        let mut spec_val = brief_spec();
        spec_val["schemas"]["brief"]["validator"] = json!(BRIEF_V2_VALIDATOR_ID);
        spec_val["schemas"]["ask-brief-payload"] = json!({
            "kind": "struct",
            "fields": { "brief": { "schema": { "kind": "ref", "schema": "brief" } } }
        });
        spec_val["messages"]["ask-brief"] = json!({
            "payload": "ask-brief-payload",
            "template": "{{brief}}",
            "ack": { "kind": "none" }
        });
        let spec = StoredInstallationSpec::from_json_str(&spec_val.to_string())
            .unwrap()
            .admit()
            .unwrap();
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);
        let doc = parse_exact_json(PARITY_JSON).unwrap();
        let first_render = &doc.get("v2Render").unwrap().as_array().unwrap()[0];
        let brief_val = first_render.get("payload").unwrap().clone();
        let expected_md = first_render
            .get("rendered")
            .and_then(ExactJson::as_str)
            .unwrap();
        let mut payload = BTreeMap::new();
        payload.insert(String::from("brief"), brief_val);
        let decl = spec
            .cases()
            .messages()
            .get(&MessageKindName::new("ask-brief").unwrap())
            .unwrap();
        let rendered = decl
            .parsed_template
            .render_with_validators(&payload, &decl.payload_schema, spec.cases().schemas(), &reg)
            .unwrap();
        assert_eq!(rendered, expected_md);
    }
}
