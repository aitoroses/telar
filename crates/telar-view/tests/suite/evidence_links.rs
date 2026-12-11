#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{DebtSubject::State, Engine, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName, ValidatorRegistry,
        parse_exact_json, validate_json_schema,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};
    use telar_view::build::{StoryMode, case, case_inputs, story};
    use telar_view::layout::{Layout, Toggle};
    use telar_view::render;

    const CASE_SCHEMA: &str = include_str!("../../../../docs/design/telar.case.v1.schema.json");

    fn to_map(val: &Value) -> DataMap {
        let ExactJson::Object(map) = parse_exact_json(&val.to_string()).unwrap() else {
            panic!("expected object");
        };
        map
    }

    fn delegated_spec() -> InstallationSpec {
        let str_req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let str_opt = json!({"schema": {"kind": "string", "nonEmpty": true}, "optional": true});
        let raw = json!({
            "format": "telar.spec/1",
            "name": "evidence-view",
            "schemas": {
                "ev-ref": {"kind": "struct", "fields": {"kind": str_req, "id": str_opt, "url": str_opt}},
                "decision": {"kind": "struct", "fields": {"decision": str_req, "evidence": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "ev-ref"}}}}},
                "case-data": {"kind": "struct", "fields": {}},
                "ans": {"kind": "union", "tag": "_tag", "variants": {"Spend": {"kind": "struct", "fields": {"decisions": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "decision"}}}}}}}
            },
            "classes": {
                "money": {
                    "authorizedRoles": ["owner"],
                    "delegatedWithEvidence": [{
                        "role": "proxy",
                        "forRole": "owner",
                        "field": "decisions/*/evidence",
                        "kinds": ["user-message"]
                    }],
                    "requires": [],
                    "admitsImpossible": false
                }
            },
            "roles": {"owner": {"view": "all"}, "proxy": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": [{
                        "name": "spend",
                        "from": "open",
                        "to": "done",
                        "needs": [
                            {"kind": "answer", "roles": ["owner", "proxy"], "shape": "ans", "variants": ["Spend"]},
                            {"kind": "authorization", "class": "money"}
                        ],
                        "then": []
                    }]
                }
            },
            "roster": {"seating": {}, "bindings": {"owner": {"by": "all"}, "proxy": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn build_cited_world() -> (ReplayedWorld, CaseId) {
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let eval: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let mut eng = Engine::new(
            delegated_spec(),
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (eval, None),
        )
        .unwrap();
        let proto = ProtocolName::new("work").unwrap();
        let case_id = eng.open_case(&proto, BTreeMap::new()).unwrap().case_id;
        let proxy = eng
            .bind_seat(RoleName::new("proxy").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let payload = to_map(&json!({
            "_tag": "Spend",
            "decisions": [{
                "decision": "approve spend",
                "evidence": [{
                    "kind": "user-message",
                    "id": "msg-42",
                    "url": "https://chat.example/m/42"
                }]
            }]
        }));
        let admitted = eng.admit_answer(&case_id, &proxy, State, &payload).unwrap();
        eng.submit_answer(&proxy, admitted).unwrap();
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        (world, case_id)
    }

    #[test]
    fn case_links_authorization_evidence() {
        let (world, case_id) = build_cited_world();
        let now = TimestampMs::new(61_000);
        let inputs = case_inputs(&world, &case_id, now).unwrap();
        let doc = case(&inputs);

        let schema = parse_exact_json(CASE_SCHEMA).unwrap();
        let exact = parse_exact_json(&serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(validate_json_schema(&schema, &[], &exact), Vec::new());

        assert_eq!(doc.links.len(), 1);
        let link = &doc.links[0];
        assert_eq!(link.check, "authorization money (proxy for owner)");
        assert_eq!(link.kind, "user-message");
        assert_eq!(link.id.as_deref(), Some("msg-42"));
        assert_eq!(link.url.as_deref(), Some("https://chat.example/m/42"));
        assert_eq!(link.result.as_deref(), Some("ok"));

        let layout = Layout {
            width: Some(120),
            color: Toggle::Off,
            links: Toggle::On,
            now,
        };
        let linked = render::case(&doc, &layout).unwrap();
        let linked_span = linked
            .iter()
            .flatten()
            .find(|s| s.link.as_deref() == Some("https://chat.example/m/42"));
        assert_eq!(linked_span.map(|s| s.text.as_str()), Some("msg-42"));

        let expected = "proxy authorized money on behalf of owner (citing user-message msg-42 (https://chat.example/m/42))";
        for mode in [StoryMode::Folded, StoryMode::All] {
            let doc = story(&inputs, mode);
            assert!(doc.events.iter().any(|ev| ev.summary.contains(expected)));
        }
    }
}
