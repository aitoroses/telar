#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    fn spec() -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let answer = |role: &str| json!({"kind": "answer", "roles": [role], "shape": "ans"});
        let close = |role: &str| json!([{"name": "close", "from": "open", "to": "done", "needs": [answer(role)], "then": []}]);
        let protocol = |data: &str, children: Value, steps: Value| {
            json!({"states": ["open", "done"], "start": "open", "final": ["done"], "data": data,
                "children": children, "steps": steps})
        };
        let note = json!([{"name": "note", "from": "open", "to": "open", "needs": [answer("architect")],
            "bound": {"max": 5, "onLimit": "architect"}, "then": []},
            {"name": "close", "from": "open", "to": "done", "then": [], "needs": [{"kind": "children",
                "condition": "ended", "protocol": "outcome", "allowEmpty": false}]}]);
        json!({
            "format": "telar.spec/1", "name": "seat-keys", "governedBy": "ops",
            "schemas": {
                "area-data": {"kind": "struct", "fields": {"name": text}},
                "out-data": {"kind": "struct", "fields": {"project": text}},
                "conv-data": {"kind": "struct", "fields": {}},
                "ans": {"kind": "struct", "fields": {"text": text}}
            },
            "classes": {"ops": {"authorizedRoles": ["architect"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "architect": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "area",
            "protocols": {
                "area": protocol("area-data", json!(["outcome"]), note),
                "outcome": protocol("out-data", json!(["conv"]), close("lead")),
                "conv": protocol("conv-data", json!([]), close("architect"))
            },
            "roster": {"seating": {}, "caps": {}, "grants": {},
                "bindings": {"lead": {"by": "field", "field": "project"},
                    "architect": {"by": "ancestor", "protocol": "area"}}}
        })
    }

    fn open(protocol: &str, parent: Option<&str>, data: &Value, alias: &str) -> Value {
        let mut input = json!({"kind": "open", "protocol": protocol, "data": data, "as": alias});
        if let Some(parent) = parent {
            input["parent"] = json!(parent);
        }
        json!({"input": input})
    }

    fn answer(case: &str, seat: &str, refused: Option<&str>) -> Value {
        let input =
            json!({"kind": "answer", "case": case, "seat": seat, "payload": {"text": "ok"}});
        let mut step = json!({"input": input});
        if let Some(code) = refused {
            step["expect"] = json!({"result": {"ok": false, "code": code}});
        }
        step
    }

    fn outcomes() -> Vec<Value> {
        vec![
            open("area", None, &json!({"name": "A"}), "A"),
            open("area", None, &json!({"name": "B"}), "B"),
            open("outcome", Some("$A"), &json!({"project": "a"}), "oa"),
            open("outcome", Some("$A"), &json!({"project": "b"}), "ob"),
            open("outcome", Some("$B"), &json!({"project": "b"}), "obb"),
        ]
    }

    fn world() -> Vec<Value> {
        let mut steps = outcomes();
        steps.push(open("conv", Some("$oa"), &json!({}), "ca"));
        steps.push(open("conv", Some("$obb"), &json!({}), "cb"));
        steps
    }

    fn passes(id: &str, steps: &[Value]) {
        let scenario = json!({"format": "telar.scenario/1", "id": id, "title": id,
            "spec": spec(), "world": {}, "steps": steps});
        let loaded = load_scenario_from_str(&scenario.to_string(), None, "").unwrap();
        let ran = run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()));
        assert!(matches!(ran, ScenarioOutcome::Passed { .. }), "{ran:?}");
    }

    #[test]
    fn a_field_key_seats_one_lead_per_project_across_areas() {
        let bind = |value: &str, alias: &str| {
            json!({"input": {"kind": "bind-seat", "role": "lead", "binding": "field",
                "field": "project", "value": value, "as": alias}})
        };
        let owes = json!({"expect": {"seatDebts": {
            "$la": [{"case": "$oa", "shape": "ans"}],
            "$lb": [{"case": "$ob", "shape": "ans"}, {"case": "$obb", "shape": "ans"}]
        }}});
        let mut steps = outcomes();
        steps.extend([bind("a", "la"), bind("b", "lb")]);
        steps.last_mut().unwrap()["expect"] = owes["expect"].clone();
        steps.extend([
            answer("$oa", "$lb", Some("SEAT_NOT_ELIGIBLE")),
            answer("$ob", "$lb", None),
        ]);
        passes("keys/field", &steps);
    }

    #[test]
    fn an_ancestor_key_seats_one_architect_per_area_including_the_area() {
        let bind = json!({"input": {"kind": "bind-seat", "role": "architect", "binding": "ancestor",
            "protocol": "area", "case": "$A", "as": "archA"},
            "expect": {"seatDebts": {"$archA": [{"case": "$A", "shape": "ans"}, {"case": "$ca", "shape": "ans"}]}}});
        let mut steps = world();
        steps.extend([
            bind,
            answer("$cb", "$archA", Some("SEAT_NOT_ELIGIBLE")),
            answer("$ca", "$archA", None),
            answer("$A", "$archA", None),
        ]);
        passes("keys/ancestor", &steps);
    }

    #[test]
    fn a_key_of_another_kind_than_the_roster_binding_is_refused() {
        let all = json!({"input": {"kind": "bind-seat", "role": "lead", "binding": "all", "as": "l"},
            "expect": {"result": {"ok": false, "code": "BINDING_KIND_MISMATCH"}}});
        let mut steps = world();
        steps.push(all);
        passes("keys/kind", &steps);
    }
}
