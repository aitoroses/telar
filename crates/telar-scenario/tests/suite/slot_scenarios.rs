#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    #[derive(Clone, Copy)]
    enum StepMode {
        Seat,
        Auto,
    }

    fn protocol_json(mode: StepMode) -> Value {
        let mut enter_needs = vec![json!({
            "kind": "check",
            "check": "ready",
            "args": { "tag": { "$field": "tag" } }
        })];
        if matches!(mode, StepMode::Seat) {
            enter_needs.push(json!({
                "kind": "answer",
                "roles": ["worker"],
                "shape": "work-ans",
                "variants": ["Start"]
            }));
        }
        enter_needs.push(json!({ "kind": "slot", "slot": "build" }));
        json!({
            "states": ["open", "working", "done"],
            "start": "open",
            "final": ["done"],
            "data": "item",
            "children": [],
            "slots": { "build": ["working"] },
            "steps": [
                { "name": "enter", "from": "open", "to": "working", "needs": enter_needs, "then": [] },
                {
                    "name": "finish",
                    "from": "working",
                    "to": "done",
                    "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "work-ans", "variants": ["Finish"] }],
                    "then": []
                }
            ]
        })
    }

    fn slot_spec(limit: u64) -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "slot-wakeup-scenario",
            "schemas": {
                "tag": { "kind": "string", "nonEmpty": true },
                "item": { "kind": "struct", "fields": { "tag": { "schema": { "kind": "ref", "schema": "tag" } } } },
                "work-ans": { "kind": "union", "tag": "_tag", "variants": {
                    "Start": { "kind": "struct", "fields": {} },
                    "Finish": { "kind": "struct", "fields": {} }
                } }
            },
            "classes": {},
            "roles": { "worker": { "view": "all" } },
            "checks": { "ready": { "input": "item" } },
            "actions": {},
            "messages": {},
            "root": "seatp",
            "protocols": {
                "seatp": protocol_json(StepMode::Seat),
                "autop": protocol_json(StepMode::Auto)
            },
            "roster": {
                "seating": {},
                "bindings": { "worker": { "by": "all" } },
                "caps": {},
                "slots": { "build": limit },
                "grants": {}
            }
        })
    }

    fn run(limit: u64, id: &str, steps: &Value) -> ScenarioOutcome {
        let scen = json!({
            "format": "telar.scenario/1",
            "id": id,
            "title": id,
            "spec": slot_spec(limit),
            "steps": steps
        });
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    fn ready_ok(tag: &str) -> Value {
        json!({ "kind": "check", "check": "ready", "args": { "tag": tag }, "ok": true })
    }

    fn ready_fail(tag: &str) -> Value {
        json!({ "kind": "check", "check": "ready", "args": { "tag": tag }, "ok": false })
    }

    #[test]
    fn observed_check_flip_to_false_on_older_peer_wakes_newer_automatic_waiter() {
        let steps = json!([
            { "input": { "kind": "open", "protocol": "seatp", "data": { "tag": "a" }, "as": "a" } },
            { "input": { "kind": "open", "protocol": "autop", "data": { "tag": "b" }, "as": "b" } },
            {
                "input": { "kind": "world-event", "event": ready_ok("a") },
                "expect": { "states": { "$a": "open", "$b": "open" } }
            },
            {
                "input": { "kind": "world-event", "event": ready_ok("b") },
                "expect": { "states": { "$a": "open", "$b": "open" } }
            },
            {
                "input": { "kind": "world-event", "event": ready_fail("a") },
                "expect": { "states": { "$a": "open", "$b": "working" } }
            }
        ]);
        assert_eq!(
            run(1, "slots/observed-check-wakeup", &steps),
            ScenarioOutcome::Passed { steps_run: 5 }
        );
    }

    #[test]
    fn higher_priority_ready_peer_does_not_block_when_spare_capacity_remains() {
        let steps = json!([
            { "input": { "kind": "open", "protocol": "seatp", "data": { "tag": "a" }, "as": "a" } },
            { "input": { "kind": "open", "protocol": "autop", "data": { "tag": "b" }, "as": "b" } },
            {
                "input": { "kind": "world-event", "event": ready_ok("a") },
                "expect": { "states": { "$a": "open", "$b": "open" } }
            },
            {
                "input": { "kind": "world-event", "event": ready_ok("b") },
                "expect": { "states": { "$a": "open", "$b": "working" } }
            }
        ]);
        assert_eq!(
            run(2, "slots/spare-capacity", &steps),
            ScenarioOutcome::Passed { steps_run: 4 }
        );
    }
}
