use super::world::{Eng, Seams};
use super::{ExploreOptions, ExploreReport, Reopen, search};
use crate::loader::load_scenario_from_str;
use crate::runner::{RunOptions, seed_trail};
use serde_json::{Value, json};
use telar_core::case::EngineError;
use telar_core::protocol::ValidatorRegistry;
use telar_core::trail::{MemoryTrailStore, TrailStore};
use telar_core::world::{EvaluatorRegistry, TimestampMs};

fn spec(roles: &Value, messages: &Value, protocols: &Value) -> Value {
    let variant = json!({"kind": "struct", "fields": {}});
    json!({"format": "telar.spec/1", "name": "explore-unit", "governedBy": "ops",
        "schemas": {"empty": {"kind": "struct", "fields": {}},
            "pick": {"kind": "union", "tag": "_tag", "variants": {"A": variant, "B": variant}}},
        "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
        "roles": roles, "checks": {}, "actions": {}, "messages": messages,
        "root": "job", "protocols": protocols, "roster": {"seating": {}, "caps": {}, "grants": {}}})
}

fn answer(role: &str, shape: &str, variant: Option<&str>) -> Value {
    let mut need = json!({"kind": "answer", "roles": [role], "shape": shape});
    if let Some(v) = variant {
        need["variants"] = json!([v]);
    }
    need
}

fn job(steps: &Value) -> Value {
    json!({"states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty",
        "children": [], "steps": steps})
}

fn bind(role: &str, alias: &str) -> Value {
    json!({"input": {"kind": "bind-seat", "binding": "all", "role": role, "as": alias}})
}

fn open(alias: &str) -> Value {
    json!({"input": {"kind": "open", "protocol": "job", "data": {}, "as": alias}})
}

fn say(case: &str, seat: &str, payload: &Value) -> Value {
    json!({"input": {"kind": "answer", "case": case, "seat": seat, "payload": payload}})
}

fn run(spec: &Value, steps: &[Value], depth: usize, reopen: Reopen) -> ExploreReport {
    let scenario = json!({"format": "telar.scenario/1", "id": "explore/unit", "title": "unit",
        "spec": spec, "steps": steps});
    let loaded = load_scenario_from_str(&scenario.to_string(), None, "").unwrap();
    let seed = seed_trail(&loaded, RunOptions::in_memory(ValidatorRegistry::new())).unwrap();
    let options = ExploreOptions {
        depth,
        max_states: 1_000,
        validators: ValidatorRegistry::new,
        evaluators: EvaluatorRegistry::new,
        plugins: None,
    };
    search(&loaded, &seed, &options, reopen).unwrap()
}

fn forgets_answers(
    seams: &Seams,
    trail: &MemoryTrailStore,
    now: TimestampMs,
) -> Result<Eng, EngineError> {
    let mut entries = trail.read_all()?;
    let last = entries.last().unwrap().batch_id.clone();
    let batch = entries.iter().filter(|e| e.batch_id == last);
    if !batch.clone().any(|e| e.kind == "seat-bound") {
        entries.retain(|e| e.batch_id != last);
    }
    let artifacts = trail.read_spec_artifacts()?;
    seams.open(&MemoryTrailStore::from_parts(artifacts, entries), now)
}

fn splits() -> Value {
    let roles = json!({"lead": {"view": "all"}, "worker": {"view": "all"}});
    let spawn =
        json!({"kind": "open-child", "protocol": "part", "forRole": "worker", "dataMap": {}});
    let ended =
        json!({"kind": "children", "protocol": "part", "condition": "ended", "allowEmpty": false});
    let parent = json!({"states": ["open", "waiting", "done"], "start": "open", "final": ["done"],
        "data": "empty", "children": ["part"], "steps": [
        {"name": "one", "from": "open", "to": "waiting", "needs": [answer("lead", "pick", Some("A"))], "then": [spawn]},
        {"name": "none", "from": "open", "to": "waiting", "needs": [answer("lead", "pick", Some("B"))], "then": []},
        {"name": "merge", "from": "waiting", "to": "done", "needs": [ended], "then": []}]});
    let part = job(&json!([{"name": "finish", "from": "open", "to": "done",
        "needs": [answer("worker", "empty", None)], "then": []}]));
    spec(&roles, &json!({}), &json!({"job": parent, "part": part}))
}

#[test]
fn p3_compares_each_batch_so_a_later_seat_cannot_hide_a_divergence() {
    let one = json!({"_tag": "A"});
    let steps = [
        bind("lead", "l"),
        open("j1"),
        say("$j1", "$l", &one),
        open("j2"),
    ];
    let report = run(&splits(), &steps, 1, Seams::open).to_json();
    assert_eq!(report["violations"], json!([]), "{report:#}");
    let report = run(&splits(), &steps, 1, forgets_answers);
    assert!(report.has_violations());
    let report = report.to_json();
    let [found] = report["violations"].as_array().unwrap().as_slice() else {
        panic!("one replay violation expected: {report:#}");
    };
    let code = (&found["property"], &found["code"]);
    assert_eq!(code, (&json!("P3"), &json!("REPLAY_MISMATCH")), "{found:#}");
    let answered = json!("answer");
    let kinds: Vec<&Value> = found["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["input"]["kind"])
        .collect();
    assert_eq!(kinds, [&json!("bind-seat"), &answered], "{found:#}");
}

#[test]
fn a1_answers_from_every_seat_and_counts_each_unbanked_variant_as_a_gap() {
    let roles = json!({"lead": {"view": "all"}});
    let steps = json!([{"name": "finish", "from": "open", "to": "done",
        "needs": [answer("lead", "pick", None)], "then": []}]);
    let spec = spec(&roles, &json!({}), &json!({"job": job(&steps)}));
    let seed = [bind("lead", "l1"), bind("lead", "l2"), open("j1")];
    let seed = [
        &seed[..],
        &[say("$j1", "$l1", &json!({"_tag": "A"})), open("j2")],
    ]
    .concat();
    let report = run(&spec, &seed, 1, Seams::open).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(3), &json!(2)), "{report:#}");
    let gap = json!({"protocol": "job", "state": "open", "role": "lead", "shape": "pick",
        "variant": "B", "count": 1});
    assert_eq!(report["gaps"], json!([gap]), "{report:#}");
}

#[test]
fn a3_and_a4_advance_past_the_deadline_and_read_from_every_delivered_seat() {
    let roles = json!({"lead": {"view": "all"}, "reader": {"view": "all"}});
    let ack = json!({"kind": "read", "within": 1000, "onMiss": [{"kind": "redeliver"}]});
    let messages = json!({"brief": {"payload": "empty", "template": "x", "ack": ack}});
    let emit = json!({"kind": "emit-message", "messageKind": "brief", "toRole": "reader", "payloadMap": {}});
    let steps = json!([{"name": "finish", "from": "open", "to": "done",
        "needs": [answer("lead", "empty", None)], "then": [emit]}]);
    let spec = spec(&roles, &messages, &json!({"job": job(&steps)}));
    let seed = [
        bind("lead", "l"),
        bind("reader", "r1"),
        bind("reader", "r2"),
        open("j1"),
    ];
    let seed = [&seed[..], &[say("$j1", "$l", &json!({}))]].concat();
    let report = run(&spec, &seed, 1, Seams::open).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(4), &json!(3)), "{report:#}");
}

#[test]
fn a5_seats_the_label_of_the_step_that_can_pay_each_uncovered_variant() {
    let roles = json!({"lead": {"view": "all", "seatLabels": {"rung": ["cheap", "strong"]}}});
    let rung = |variant: &str, value: &str| {
        let mut need = answer("lead", "pick", Some(variant));
        need["seatLabel"] = json!({"key": "rung", "values": [value]});
        need
    };
    let steps = json!([
        {"name": "a", "from": "open", "to": "done", "needs": [rung("A", "cheap")], "then": []},
        {"name": "b", "from": "open", "to": "done", "needs": [rung("B", "strong")], "then": []}]);
    let spec = spec(&roles, &json!({}), &json!({"job": job(&steps)}));
    let labelled = |rung: &str, alias: &str| {
        json!({"input": {"kind": "bind-seat", "binding": "all", "role": "lead",
            "labels": {"rung": rung}, "as": alias}})
    };
    let close = json!({"input": {"kind": "close-seat", "seat": "$ls"}});
    let strong = say("$j1", "$ls", &json!({"_tag": "B"}));
    let seed = [
        labelled("cheap", "lc"),
        labelled("strong", "ls"),
        open("j1"),
    ];
    let seed = [&seed[..], &[strong, close, open("j2")]].concat();
    let report = run(&spec, &seed, 1, Seams::open).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(2), &json!(1)), "{report:#}");
    assert_eq!(report["exemptions"], json!({}), "{report:#}");
}
