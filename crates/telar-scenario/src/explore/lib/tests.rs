use super::bank::Bank;
use super::check::replay_diff;
use super::world::{Action, Eng, Seams, actions, apply, is_open, seatings, shown_debts};
use super::{ExploreOptions, ExploreReport, Refold, chain_key, roots, search};
use crate::loader::{LoadedScenario, load_scenario_from_str};
use crate::plugin::PluginHost;
use crate::runner::{RunOptions, SeedTrail, seed_trail};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::iter;
use std::rc::Rc;
use telar_core::case::{DebtSubject, EngineError, SendMessageRequest};
use telar_core::protocol::{
    CaseId, DataMap, ExactJson, MessageKindName, RoleName, ValidatorRegistry, validate_data_map,
};
use telar_core::seat::SeatId;
use telar_core::trail::{Fact, MemoryTrailStore, StoredEntry, TrailStore};
use telar_core::world::{Clock, EvaluatorRegistry, TimestampMs};

fn spec(roles: &Value, messages: &Value, protocols: &Value) -> Value {
    let variant = json!({"kind": "struct", "fields": {}});
    let by_all: serde_json::Map<String, Value> = roles
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, decl)| decl["view"] == "all")
        .map(|(name, _)| (name.clone(), json!({"by": "all"})))
        .collect();
    json!({"format": "telar.spec/1", "name": "explore-unit",        "schemas": {"empty": {"kind": "struct", "fields": {}},
            "pick": {"kind": "union", "tag": "_tag", "variants": {"A": variant, "B": variant}}},
        "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
        "roles": roles, "checks": {}, "actions": {}, "messages": messages,
        "root": "job", "protocols": protocols, "roster": {"seating": {}, "bindings": by_all, "caps": {}, "grants": {}}})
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

fn seeded(spec: &Value, steps: &[Value]) -> (LoadedScenario, SeedTrail) {
    let scenario = json!({"format": "telar.scenario/1", "id": "explore/unit", "title": "unit",
        "spec": spec, "steps": steps});
    let loaded = load_scenario_from_str(&scenario.to_string(), None, "").unwrap();
    let seed = seed_trail(&loaded, RunOptions::in_memory(ValidatorRegistry::new())).unwrap();
    (loaded, seed)
}

fn run(spec: &Value, steps: &[Value], depth: usize, refold: Refold) -> ExploreReport {
    capped(spec, steps, (depth, 1_000), refold)
}

fn capped(
    spec: &Value,
    steps: &[Value],
    (depth, max_states): (usize, usize),
    refold: Refold,
) -> ExploreReport {
    let (loaded, seed) = seeded(spec, steps);
    let options = ExploreOptions {
        depth,
        max_states,
        validators: ValidatorRegistry::new,
        evaluators: EvaluatorRegistry::new,
        plugins: None,
    };
    search(&loaded, &seed, &options, refold).unwrap()
}

fn forgets_answers(
    seams: &Seams,
    base: &Eng,
    trail: &MemoryTrailStore,
    now: TimestampMs,
) -> Result<Eng, EngineError> {
    forgets_last(seams, (base, trail, now), |seated| !seated)
}

fn forgets_seats(
    seams: &Seams,
    base: &Eng,
    trail: &MemoryTrailStore,
    now: TimestampMs,
) -> Result<Eng, EngineError> {
    forgets_last(seams, (base, trail, now), |seated| seated)
}

fn forgets_last(
    seams: &Seams,
    (base, trail, now): (&Eng, &MemoryTrailStore, TimestampMs),
    forget: fn(bool) -> bool,
) -> Result<Eng, EngineError> {
    let mut entries = trail.read_all()?;
    let last = entries.last().unwrap().batch_id.clone();
    let mut batch = entries.iter().filter(|e| e.batch_id == last);
    if forget(batch.any(|e| e.kind == "seat-bound")) {
        entries.retain(|e| e.batch_id != last);
    }
    let artifacts = trail.read_spec_artifacts()?;
    let trail = MemoryTrailStore::from_parts(artifacts, entries);
    seams.refold(base, &trail, now)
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
    let report = run(&splits(), &steps, 1, Seams::refold).to_json();
    assert_eq!(report["violations"], json!([]), "{report:#}");
    let report = run(&splits(), &steps, 1, forgets_answers);
    assert!(report.has_violations());
    let report = report.to_json();
    let [found] = report["violations"].as_array().unwrap().as_slice() else {
        panic!("one replay violation expected: {report:#}");
    };
    let code = (&found["property"], &found["code"]);
    assert_eq!(code, (&json!("P3"), &json!("REPLAY_MISMATCH")), "{found:#}");
    let kinds: Vec<&Value> = found["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["input"]["kind"])
        .collect();
    let from = (&found["root"], kinds.as_slice());
    assert_eq!(
        from,
        (&json!("b-000002"), [&json!("answer")].as_slice()),
        "{found:#}"
    );
}

fn next_entries(seams: &Seams, (eng, now): (&Eng, TimestampMs), bank: &Bank) -> Vec<StoredEntry> {
    let known = eng.store().entries().len();
    let (listed, _) = actions((eng, &shown_debts(eng)), bank, now);
    let moves = listed.into_iter().chain(seatings(eng));
    let probes = moves.map(|action| {
        let mut probe = seams.fork(eng, now).unwrap();
        drop(apply(&mut probe, &action));
        probe.store().entries()[known..].to_vec()
    });
    probes.flatten().collect()
}

#[test]
fn a_world_refolded_from_its_parent_equals_the_world_opened_from_its_trail() {
    let steps = [
        bind("lead", "l"),
        open("j1"),
        say("$j1", "$l", &json!({"_tag": "A"})),
        open("j2"),
    ];
    let (loaded, seed) = seeded(&splits(), &steps);
    let seams = Seams {
        validators: ValidatorRegistry::new,
        evaluators: EvaluatorRegistry::new,
        host: Rc::new(RefCell::new(PluginHost::new(None))),
        known: vec![loaded.spec.cases().clone()],
    };
    let bank = Bank::from_entries(loaded.spec.cases(), &seed.entries);
    let roots = roots(&seed).unwrap().into_iter();
    let mut frontier: Vec<_> = roots
        .map(|root| (seams.open(&root.trail, root.now).unwrap(), root.now, 0))
        .collect();
    let mut checked = 0;
    while let Some((parent, now, depth)) = frontier.pop() {
        let (listed, _) = actions((&parent, &shown_debts(&parent)), &bank, now);
        for action in listed.into_iter().chain(seatings(&parent)) {
            let mut live = seams.fork(&parent, now).unwrap();
            if !moved(&apply(&mut live, &action)) {
                continue;
            }
            let now = live.clock_mut().now_utc_ms();
            let refolded = seams.refold(&parent, live.store(), now).unwrap();
            let opened = seams.open(live.store(), now).unwrap();
            assert_eq!(replay_diff(&opened, &refolded), None, "{action:?}");
            let (before, after) = (parent.store().entries(), live.store().entries());
            let chained = chain_key(&chain_key("", before), &after[before.len()..]);
            assert_eq!(chained, chain_key("", after), "{action:?}");
            let next = next_entries(&seams, (&refolded, now), &bank);
            assert_eq!(
                next,
                next_entries(&seams, (&opened, now), &bank),
                "{action:?}"
            );
            checked += 1;
            if depth < 3 {
                frontier.push((refolded, now, depth + 1));
            }
        }
    }
    assert!(checked >= 10, "only {checked} worlds were checked");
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
    let report = run(&spec, &seed, 1, Seams::refold).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(8), &json!(4)), "{report:#}");
    let gap = json!({"protocol": "job", "state": "open", "role": "lead", "shape": "pick",
        "variant": "B", "count": 2});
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
    let report = run(&spec, &seed, 1, Seams::refold).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(8), &json!(4)), "{report:#}");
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
    let report = run(&spec, &seed, 1, Seams::refold).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(7), &json!(2)), "{report:#}");
    assert_eq!(report["exemptions"], json!({}), "{report:#}");
}

#[test]
fn a_payment_is_banked_at_the_state_its_step_reaches() {
    let roles = json!({"lead": {"view": "all"}});
    let steps = json!([
        {"name": "start", "from": "open", "to": "mid", "needs": [answer("lead", "pick", Some("A"))], "then": []},
        {"name": "finish", "from": "mid", "to": "done", "needs": [answer("lead", "pick", Some("B"))], "then": []}]);
    let job = json!({"states": ["open", "mid", "done"], "start": "open", "final": ["done"],
        "data": "empty", "children": [], "steps": steps});
    let spec = spec(&roles, &json!({}), &json!({"job": job}));
    let (a, b) = (json!({"_tag": "A"}), json!({"_tag": "B"}));
    let seed = [
        bind("lead", "l"),
        open("j1"),
        say("$j1", "$l", &a),
        say("$j1", "$l", &b),
    ];
    let seed = [&seed[..], &[open("j2"), say("$j2", "$l", &a)]].concat();
    let report = run(&spec, &seed, 1, Seams::refold).to_json();
    assert_eq!(report["gaps"], json!([]), "{report:#}");
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(7), &json!(4)), "{report:#}");
}

fn pay(tag: Option<&str>) -> DataMap {
    let Some(tag) = tag else {
        return DataMap::new();
    };
    let text = |s: &str| ExactJson::String(s.to_owned());
    let note = match tag {
        "Hold" => Some("rationale"),
        "Abort" => Some("reason"),
        _ => None,
    };
    let note = note.map(|field| (field.to_owned(), text("why")));
    let tag = (String::from("_tag"), text(tag));
    iter::once(tag).chain(note).collect()
}

fn moved(res: &Result<(), EngineError>) -> bool {
    match res {
        Ok(()) => true,
        Err(EngineError::BoundReached { entries, .. }) => !entries.is_empty(),
        Err(_) => false,
    }
}

fn shows(eng: &Eng, (case, seat): (&CaseId, &SeatId), tag: Option<&str>) -> bool {
    eng.seat_debts(seat).iter().any(|d| {
        let variant = |vs: &[String]| tag.is_some_and(|t| vs.iter().any(|v| v == t));
        d.case_id() == case
            && d.subject() == &DebtSubject::State
            && d.variants().is_none_or(variant)
    })
}

fn fits(eng: &Eng, (case, seat): (&CaseId, &SeatId), payload: &DataMap) -> bool {
    if eng
        .debts(case)
        .iter()
        .any(|d| d.shape().is_bound_resolution())
    {
        return true;
    }
    let (Some(snap), Some(rec)) = (eng.snapshot(case), eng.seats().get(seat)) else {
        return true;
    };
    let spec = eng.cases_spec();
    let key = (snap.state().clone(), rec.role().clone());
    let proto = spec.protocols().get(snap.protocol());
    let Some(info) = proto.and_then(|p| p.role_answer_shapes.get(&key)) else {
        return true;
    };
    validate_data_map(
        info.shape(),
        payload,
        spec.schemas(),
        &ValidatorRegistry::new(),
    )
    .is_empty()
}

fn sent(eng: &mut Eng, (case, seat): (&CaseId, &SeatId), kind: &str) -> bool {
    let req = SendMessageRequest {
        case_id: case.clone(),
        seat_id: seat.clone(),
        to_role: RoleName::new("lead").unwrap(),
        message_kind: MessageKindName::new(kind).unwrap(),
        payload: DataMap::new(),
    };
    let (Ok(entries) | Err(EngineError::BoundReached { entries, .. })) = eng.send_message(req)
    else {
        return false;
    };
    let moving = |f: &Fact| matches!(f, Fact::StepTaken { .. } | Fact::BoundLimitReached { .. });
    entries
        .iter()
        .any(|e| moving(e.fact()) && e.fact().case_id() == Some(case))
}

type Targets = Vec<(CaseId, SeatId)>;

fn targets(eng: &Eng) -> Targets {
    let snapshots = eng.snapshots();
    let cases = snapshots.iter().filter(|(_, s)| is_open(s)).map(|(c, _)| c);
    let seats: Vec<SeatId> = (eng.seats().iter())
        .filter(|(_, r)| r.as_active().is_some())
        .map(|(s, _)| s.clone())
        .collect();
    let pairs = cases.flat_map(|c| seats.iter().map(move |s| (c.clone(), s.clone())));
    pairs.collect()
}

fn check_answers(
    seams: &Seams,
    (trail, now): (&MemoryTrailStore, TimestampMs),
) -> Vec<MemoryTrailStore> {
    let eng = seams.open(trail, now).unwrap();
    let mut next = Vec::new();
    for ((case, seat), tag) in targets(&eng)
        .into_iter()
        .flat_map(|t| TAGS.map(|v| (t.clone(), v)))
    {
        let action = Action::Answer {
            case: case.clone(),
            seat: seat.clone(),
            message: None,
            payload: pay(tag),
        };
        if !fits(&eng, (&case, &seat), &pay(tag)) {
            continue;
        }
        let mut probe = seams.open(trail, now).unwrap();
        let res = apply(&mut probe, &action);
        assert_eq!(
            shows(&eng, (&case, &seat), tag),
            moved(&res),
            "{seat} {tag:?} on {case}: {res:?}"
        );
        if moved(&res) {
            next.push(probe.store().clone());
        }
    }
    next
}

fn check_sends(seams: &Seams, (trail, now): (&MemoryTrailStore, TimestampMs), kinds: &[&str]) {
    let eng = seams.open(trail, now).unwrap();
    for ((case, seat), kind) in targets(&eng)
        .into_iter()
        .flat_map(|t| kinds.iter().map(move |k| (t.clone(), *k)))
    {
        let listed = eng
            .message_moves(&case)
            .iter()
            .any(|m| m.seat_id() == &seat && m.message_kind().as_str() == kind);
        let mut probe = seams.open(trail, now).unwrap();
        assert_eq!(
            listed,
            sent(&mut probe, (&case, &seat), kind),
            "{seat} sends {kind} on {case}"
        );
    }
}

fn check_seatings(seams: &Seams, (trail, now): (&MemoryTrailStore, TimestampMs), bank: &Bank) {
    let eng = seams.open(trail, now).unwrap();
    let (listed, _) = actions((&eng, &shown_debts(&eng)), bank, now);
    for action in listed.iter().filter(|a| matches!(a, Action::Answer { .. })) {
        let res = apply(&mut seams.open(trail, now).unwrap(), action);
        assert!(
            moved(&res),
            "a listed answer is refused: {action:?}: {res:?}"
        );
    }
    for seat in seatings(&eng) {
        let Action::Seat { case, role, labels } = &seat else {
            continue;
        };
        let needs = eng.payable_answer_needs(case);
        let need = needs
            .iter()
            .find(|n| n.role() == role && n.labels() == labels)
            .unwrap();
        let listed = (need.variants()).map(|vs| vs.iter().map(|v| Some(v.as_str())).collect());
        let variants: Vec<Option<&str>> = listed.unwrap_or_else(|| vec![None]);
        for variant in variants {
            let mut probe = seams.open(trail, now).unwrap();
            apply(&mut probe, &seat).unwrap();
            let seated = probe.seats().keys().next_back().unwrap().clone();
            let answer = Action::Answer {
                case: case.clone(),
                seat: seated,
                message: None,
                payload: pay(variant),
            };
            let res = apply(&mut probe, &answer);
            assert!(
                moved(&res),
                "{role} seated with {labels:?} cannot pay {variant:?}: {res:?}"
            );
        }
    }
}

const TAGS: [Option<&str>; 5] = [Some("A"), Some("B"), Some("Hold"), Some("Abort"), None];

fn assert_listed_iff_moves(spec: &Value, steps: &[Value], kinds: &[&str]) {
    let (loaded, seed) = seeded(spec, steps);
    let seams = Seams {
        validators: ValidatorRegistry::new,
        evaluators: EvaluatorRegistry::new,
        host: Rc::new(RefCell::new(PluginHost::new(None))),
        known: vec![loaded.spec.cases().clone()],
    };
    let bank = Bank::from_entries(loaded.spec.cases(), &seed.entries);
    let mut frontier = vec![seed.trail.clone()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for trail in &frontier {
            let world = (trail, seed.now);
            check_sends(&seams, world, kinds);
            check_seatings(&seams, world, &bank);
            next.extend(check_answers(&seams, world));
        }
        frontier = next;
    }
}

fn locked_message() -> Value {
    let roles = json!({"lead": {"view": "all"}, "writer": {"view": "all"}});
    let none = json!({"payload": "empty", "template": "ok", "ack": {"kind": "none"}});
    let msg = |kind: &str, role: &str| json!({"kind": "message", "messageKind": kind, "fromRoles": [role]});
    let steps = json!([
        {"name": "again", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"},
            "needs": [msg("tick", "lead")], "then": []},
        {"name": "finish", "from": "open", "to": "done", "needs": [msg("finish", "writer")], "then": []}]);
    spec(
        &roles,
        &json!({"tick": none, "finish": none}),
        &json!({"job": job(&steps)}),
    )
}

fn send(case: &str, seat: &str, kind: &str) -> Value {
    json!({"input": {"kind": "message", "case": case, "seat": seat, "toRole": "lead",
        "messageKind": kind, "payload": {}}})
}

#[test]
fn every_move_the_queries_list_is_accepted_and_every_other_is_refused() {
    let roles = json!({"lead": {"view": "all"}, "writer": {"view": "all"}});
    let conjoined = json!([{"name": "both", "from": "open", "to": "done",
        "needs": [answer("lead", "pick", Some("A")), answer("lead", "pick", Some("B"))], "then": []}]);
    let conjoined = spec(&roles, &json!({}), &json!({"job": job(&conjoined)}));
    assert_listed_iff_moves(&conjoined, &[bind("lead", "l"), open("j1")], &[]);
    let seed = [
        bind("lead", "l"),
        bind("worker", "w"),
        open("j1"),
        say("$j1", "$l", &json!({"_tag": "A"})),
    ];
    assert_listed_iff_moves(&splits(), &seed, &[]);
    let refused = json!({"result": {"ok": false, "code": "BOUND_REACHED"}});
    let mut hit = send("$j1", "$l", "tick");
    hit["expect"] = refused;
    let seed = [
        bind("lead", "l"),
        open("j1"),
        send("$j1", "$l", "tick"),
        hit,
    ];
    assert_listed_iff_moves(&locked_message(), &seed, &["tick", "finish"]);
}

#[test]
fn a_spec_with_rules_seeds_a_trail_that_explore_reopens_and_walks() {
    let mut spec = splits();
    spec["rules"] = json!({"conventions": {"tone": "plain"}, "users": ["ana"]});
    let one = json!({"_tag": "A"});
    let steps = [
        bind("lead", "l"),
        open("j1"),
        say("$j1", "$l", &one),
        open("j2"),
    ];
    let report = run(&spec, &steps, 1, Seams::refold);
    assert!(report.worlds > 1, "{:#}", report.to_json());
    let report = report.to_json();
    assert_eq!(report["violations"], json!([]), "{report:#}");
}

fn missed_brief() -> Value {
    let roles = json!({"lead": {"view": "all"}, "reader": {"view": "all"}});
    let orphan = json!({"kind": "open", "protocol": "orphan", "forRole": "lead", "dataMap": {}});
    let ack = json!({"kind": "read", "within": 1000, "onMiss": [orphan]});
    let messages = json!({"brief": {"payload": "empty", "template": "x", "ack": ack}});
    let emit = json!({"kind": "emit-message", "messageKind": "brief", "toRole": "reader", "payloadMap": {}});
    let parent = json!({"states": ["open", "sent", "done"], "start": "open", "final": ["done"],
        "data": "empty", "children": [], "steps": [
        {"name": "send", "from": "open", "to": "sent", "needs": [answer("lead", "pick", Some("A"))], "then": [emit]},
        {"name": "finish", "from": "sent", "to": "done", "needs": [answer("lead", "pick", Some("B"))], "then": []}]});
    let ended =
        json!({"kind": "children", "protocol": "part", "condition": "ended", "allowEmpty": false});
    let orphan = json!({"states": ["open", "done"], "start": "open", "final": ["done"],
        "data": "empty", "openData": "empty", "children": ["part"], "steps": [
        {"name": "merge", "from": "open", "to": "done", "needs": [ended], "then": []}]});
    let part = job(&json!([{"name": "finish", "from": "open", "to": "done",
        "needs": [answer("lead", "empty", None)], "then": []}]));
    let protocols = json!({"job": parent, "orphan": orphan, "part": part});
    spec(&roles, &messages, &protocols)
}

#[test]
fn a_stranding_reachable_only_between_seed_batches_is_found_from_that_batch() {
    let mut sent = say("$j1", "$l", &json!({"_tag": "A"}));
    sent["bind"] = json!({"m1": {"kind": "message", "messageKind": "brief"}});
    let read = json!({"input": {"kind": "read", "seat": "$r", "message": "$m1"}});
    let steps = [
        bind("lead", "l"),
        bind("reader", "r"),
        open("j1"),
        sent,
        read,
        say("$j1", "$l", &json!({"_tag": "B"})),
    ];
    let (_, seed) = seeded(&missed_brief(), &steps);
    let stored = seed.trail.read_all().unwrap();
    let emitted = stored
        .iter()
        .find(|e| e.kind == "message-recorded")
        .unwrap();
    let report = run(&missed_brief(), &steps, 1, Seams::refold).to_json();
    let [found] = report["violations"].as_array().unwrap().as_slice() else {
        panic!("one stranding expected: {report:#}");
    };
    let at = (&found["code"], &found["protocol"], &found["root"]);
    let root = json!(emitted.batch_id);
    assert_eq!(
        at,
        (&json!("STRANDED"), &json!("orphan"), &root),
        "{report:#}"
    );
    let clock = json!([{"input": {"kind": "clock", "advanceMs": 1001}}]);
    assert_eq!(found["path"], clock, "{report:#}");
}

fn three_batches() -> (Value, [Value; 3]) {
    let roles = json!({"lead": {"view": "all"}});
    let steps = json!([{"name": "finish", "from": "open", "to": "done",
        "needs": [answer("lead", "pick", Some("A"))], "then": []}]);
    let spec = spec(&roles, &json!({}), &json!({"job": job(&steps)}));
    let seed = [
        bind("lead", "l"),
        open("j1"),
        say("$j1", "$l", &json!({"_tag": "A"})),
    ];
    (spec, seed)
}

#[test]
fn an_answer_that_rewrites_the_next_seed_batch_is_the_same_world() {
    let (spec, seed) = three_batches();
    let report = run(&spec, &seed, 1, Seams::refold).to_json();
    let counts = (&report["roots"], &report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(3), &json!(3), &json!(1)), "{report:#}");
    assert_eq!(report["deepest"], 0, "{report:#}");
}

#[test]
fn a_replay_mismatch_on_an_edge_into_a_visited_world_is_still_reported() {
    let (spec, seed) = three_batches();
    let report = run(&spec, &seed, 1, forgets_answers).to_json();
    let counts = (&report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(3), &json!(1)), "{report:#}");
    let [found] = report["violations"].as_array().unwrap().as_slice() else {
        panic!("one replay violation expected: {report:#}");
    };
    let code = (&found["property"], &found["code"]);
    assert_eq!(code, (&json!("P3"), &json!("REPLAY_MISMATCH")), "{found:#}");
}

#[test]
fn a_replay_mismatch_reached_again_counts_its_world_once() {
    let one = json!({"_tag": "A"});
    let seed = [bind("lead", "l"), open("j1"), say("$j1", "$l", &one)];
    let report = run(&splits(), &seed, 1, forgets_seats).to_json();
    let counts = (&report["roots"], &report["worlds"], &report["edges"]);
    assert_eq!(counts, (&json!(3), &json!(3), &json!(1)), "{report:#}");
    let violations = report["violations"].as_array().unwrap().iter();
    let counted: Vec<_> = violations.map(|v| (&v["code"], &v["worlds"])).collect();
    let expected = [
        (&json!("STRANDED"), &json!(1)),
        (&json!("REPLAY_MISMATCH"), &json!(1)),
    ];
    assert_eq!(counted, expected, "{report:#}");
}

#[test]
fn roots_counts_only_the_batches_opened_before_the_budget_is_hit() {
    let (spec, seed) = three_batches();
    let report = capped(&spec, &seed, (0, 1), Seams::refold).to_json();
    let counts = (&report["roots"], &report["worlds"], &report["budgetHit"]);
    assert_eq!(counts, (&json!(1), &json!(1), &json!(true)), "{report:#}");
}
