#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, DebtSubject::State, Engine, EngineError, NeedStatus, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblem, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, MemoryTrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Clone, Copy)]
    enum GoMode {
        Gated,
        Auto,
    }

    fn build_spec(go_need: Value, mode: GoMode, child_finals: &[&str]) -> Value {
        let ans = |shape: &str, tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": shape, "variants": [tag]});
        let go_needs = match mode {
            GoMode::Auto => vec![go_need],
            GoMode::Gated => vec![go_need, ans("parent-ans", "Go")],
        };
        json!({
            "format": "telar.spec/1", "name": "children-ended-in",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "parent-data": {"kind": "struct", "fields": {"round": {"schema": {"kind": "ref", "schema": "str"}}}},
                "task-data": {"kind": "struct", "fields": {"round": {"schema": {"kind": "ref", "schema": "str"}}}},
                "parent-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Spawn": {"kind": "struct", "fields": {"round": {"schema": {"kind": "ref", "schema": "str"}}}},
                    "Go": {"kind": "struct", "fields": {}},
                    "End": {"kind": "struct", "fields": {}}}},
                "task-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Done": {"kind": "struct", "fields": {}},
                    "Drop": {"kind": "struct", "fields": {}},
                    "Fail": {"kind": "struct", "fields": {}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "parent",
            "protocols": {
                "task": {
                    "states": ["open", "done", "dropped", "failed"], "start": "open",
                    "final": child_finals, "data": "task-data", "children": [],
                    "steps": [
                        {"name": "finish", "from": "open", "to": "done", "needs": [ans("task-ans", "Done")], "then": []},
                        {"name": "drop", "from": "open", "to": "dropped", "needs": [ans("task-ans", "Drop")], "then": []},
                        {"name": "fail", "from": "open", "to": "failed", "needs": [ans("task-ans", "Fail")], "then": []}
                    ]
                },
                "parent": {
                    "states": ["working", "decided", "done"], "start": "working", "final": ["done"],
                    "data": "parent-data", "children": ["task"],
                    "steps": [
                        {"name": "spawn", "from": "working", "to": "working", "bound": {"max": 5, "onLimit": "lead"},
                         "needs": [ans("parent-ans", "Spawn")],
                         "then": [{"kind": "open-child", "protocol": "task", "forRole": "lead", "dataMap": {"round": {"$answer": "round"}}}]},
                        {"name": "go", "from": "working", "to": "decided", "needs": go_needs, "then": []},
                        {"name": "finish", "from": "decided", "to": "done",
                         "needs": [ans("parent-ans", "End"), {"kind": "children", "protocol": "task", "condition": "ended", "allowEmpty": true}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn admit(spec: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&spec.to_string())?.admit()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        let parse = |v: &Value| parse_exact_json(&v.to_string()).unwrap();
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse(v)))
            .collect()
    }

    struct World {
        eng: Eng,
        lead: SeatId,
        parent: CaseId,
    }

    impl World {
        fn new(go_need: Value, mode: GoMode) -> Self {
            let spec = build_spec(go_need, mode, &["done", "dropped", "failed"]);
            let mut eng = Engine::new(
                admit(&spec).unwrap(),
                MemoryTrailStore::default(),
                ManualClock::new(TimestampMs::new(100)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), None),
            )
            .unwrap();
            let lead = eng
                .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            let proto = ProtocolName::new("parent").unwrap();
            let parent = eng
                .open_case(&proto, data(&[("round", json!("r1"))]))
                .unwrap()
                .case_id;
            Self { eng, lead, parent }
        }

        fn answer(
            &mut self,
            case: &CaseId,
            pairs: &[(&str, Value)],
        ) -> Result<Vec<Entry>, EngineError> {
            let seat = self.lead.clone();
            let admitted = self.eng.admit_answer(case, &seat, State, &data(pairs))?;
            self.eng.submit_answer(&seat, admitted)
        }

        fn spawn(&mut self, round: &str) -> CaseId {
            let before: Vec<CaseId> = self.eng.snapshots().keys().cloned().collect();
            let parent = self.parent.clone();
            self.answer(
                &parent,
                &[("_tag", json!("Spawn")), ("round", json!(round))],
            )
            .unwrap();
            self.eng
                .snapshots()
                .keys()
                .find(|id| !before.contains(id))
                .unwrap()
                .clone()
        }

        fn end_child(&mut self, child: &CaseId, tag: &str) {
            self.answer(child, &[("_tag", json!(tag))]).unwrap();
        }

        fn go_need(&self) -> (String, NeedStatus) {
            let steps = self.eng.next_steps(&self.parent);
            let go = steps.iter().find(|s| s.step.as_str() == "go").unwrap();
            let need = go.needs.iter().find(|n| n.kind == "children").unwrap();
            (need.detail.clone(), need.status)
        }

        fn replays(&self) {
            let world = replay_from_store(self.eng.store(), self.eng.validators()).unwrap();
            assert_eq!(world.cases(), &self.eng.snapshots());
            for id in self.eng.snapshots().keys() {
                assert_eq!(world.next_steps(id), self.eng.next_steps(id).as_slice());
            }
        }
    }

    #[test]
    fn admission_accepts_valid_multi_state_and_any_ended_in_specs() {
        let finals = &["done", "dropped", "failed"];
        for need in [
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "state": "done", "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "states": ["done", "dropped"], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "state": "done", "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "states": ["done", "dropped"], "allowEmpty": false}),
        ] {
            assert!(admit(&build_spec(need, GoMode::Gated, finals)).is_ok());
        }
    }

    #[test]
    fn admission_refuses_invalid_multi_state_and_any_ended_in_wire_rules() {
        let finals = &["done", "dropped", "failed"];
        let schema_cases = [
            json!({"kind": "children", "protocol": "task", "condition": "ended", "states": ["done"], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "state", "state": "open", "states": ["open"], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "state": "done", "states": ["dropped"], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "states": [], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "states": ["done", "done"], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "state": "done"}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "states": ["done", "dropped"]}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "state": "done", "allowEmpty": true}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "states": [], "allowEmpty": false}),
            json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "states": ["done", "done"], "allowEmpty": false}),
        ];
        for need in schema_cases {
            let errs = admit(&build_spec(need, GoMode::Gated, finals)).unwrap_err();
            assert!(
                errs.iter()
                    .any(|e| e.kind == SpecProblemKind::SchemaViolation),
                "expected SchemaViolation, got {errs:?}"
            );
        }
        let semantic_cases = [
            (
                json!({"kind": "children", "protocol": "task", "condition": "any-ended-in", "states": ["done", "open"], "allowEmpty": false}),
                SpecProblemKind::SchemaViolation,
                "not final",
            ),
            (
                json!({"kind": "children", "protocol": "task", "condition": "ended-in", "states": ["done", "ghost"], "allowEmpty": false}),
                SpecProblemKind::UnknownReference,
                "unknown state",
            ),
            (
                json!({"kind": "children", "condition": "any-ended-in", "states": ["open"], "allowEmpty": false}),
                SpecProblemKind::SchemaViolation,
                "not final",
            ),
        ];
        for (need, kind, needle) in semantic_cases {
            let errs = admit(&build_spec(need, GoMode::Gated, finals)).unwrap_err();
            assert!(
                errs.iter()
                    .any(|e| e.kind == kind && e.message.contains(needle)),
                "expected {kind:?} containing {needle:?}, got {errs:?}"
            );
        }
    }

    #[test]
    fn single_state_ended_in_keeps_replay_and_formats_next_steps_and_brief() {
        let mut w = World::new(
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "state": "done", "allowEmpty": false}),
            GoMode::Gated,
        );
        let c1 = w.spawn("r1");
        let c2 = w.spawn("r1");
        assert_eq!(
            w.go_need(),
            (String::from("task ended in done"), NeedStatus::Pending)
        );
        w.end_child(&c1, "Done");
        assert_eq!(
            w.go_need(),
            (String::from("task ended in done"), NeedStatus::Pending)
        );
        w.end_child(&c2, "Done");
        assert_eq!(
            w.go_need(),
            (String::from("task ended in done"), NeedStatus::Met)
        );
        let brief = w.eng.seat_brief(&w.lead).unwrap();
        let owes = brief.owes.unwrap();
        let parent_owe = owes.iter().find(|o| o.debt.case_id() == &w.parent).unwrap();
        let go_step = parent_owe
            .steps
            .iter()
            .find(|s| s.name.as_str() == "go")
            .unwrap();
        assert!(
            go_step
                .conditions
                .iter()
                .any(|c| c.kind == "children" && c.detail == "task ended in done" && c.met)
        );
        let parent = w.parent.clone();
        w.answer(&parent, &[("_tag", json!("Go"))]).unwrap();
        assert_eq!(
            w.eng.snapshot(&w.parent).unwrap().state().as_str(),
            "decided"
        );
        w.replays();
    }

    #[test]
    fn multi_state_ended_in_evaluates_universally_with_where_and_allow_empty() {
        let mut w = World::new(
            json!({
                "kind": "children", "protocol": "task", "condition": "ended-in",
                "states": ["done", "dropped"],
                "where": {"childField": "round", "parentField": "round"},
                "allowEmpty": false
            }),
            GoMode::Gated,
        );
        assert_eq!(
            w.go_need(),
            (
                String::from("task ended in done | dropped"),
                NeedStatus::Pending
            )
        );
        let other_round = w.spawn("r0");
        w.end_child(&other_round, "Fail");
        assert_eq!(w.go_need().1, NeedStatus::Pending);

        let c1 = w.spawn("r1");
        let c2 = w.spawn("r1");
        w.end_child(&c1, "Done");
        assert_eq!(w.go_need().1, NeedStatus::Pending);
        w.end_child(&c2, "Drop");
        assert_eq!(w.go_need().1, NeedStatus::Met);
        let parent = w.parent.clone();
        w.answer(&parent, &[("_tag", json!("Go"))]).unwrap();
        assert_eq!(
            w.eng.snapshot(&w.parent).unwrap().state().as_str(),
            "decided"
        );
        w.replays();

        let mut blocked = World::new(
            json!({"kind": "children", "protocol": "task", "condition": "ended-in", "states": ["done", "dropped"], "allowEmpty": false}),
            GoMode::Gated,
        );
        let b1 = blocked.spawn("r1");
        let b2 = blocked.spawn("r1");
        blocked.end_child(&b1, "Done");
        blocked.end_child(&b2, "Fail");
        assert_eq!(blocked.go_need().1, NeedStatus::Pending);
        let p = blocked.parent.clone();
        assert!(blocked.answer(&p, &[("_tag", json!("Go"))]).is_err());
        blocked.replays();
    }

    #[test]
    fn any_ended_in_fires_in_same_batch_while_sibling_remains_open_and_respects_where() {
        let mut auto = World::new(
            json!({
                "kind": "children", "protocol": "task", "condition": "any-ended-in",
                "states": ["done", "dropped"],
                "where": {"childField": "round", "parentField": "round"},
                "allowEmpty": false
            }),
            GoMode::Auto,
        );
        assert_eq!(
            auto.go_need(),
            (
                String::from("any task ended in done | dropped"),
                NeedStatus::Pending
            )
        );
        let wrong_round = auto.spawn("r0");
        auto.end_child(&wrong_round, "Done");
        assert_eq!(
            auto.eng.snapshot(&auto.parent).unwrap().state().as_str(),
            "working"
        );

        let c1 = auto.spawn("r1");
        let c2 = auto.spawn("r1");
        auto.end_child(&c1, "Fail");
        assert_eq!(
            auto.eng.snapshot(&auto.parent).unwrap().state().as_str(),
            "working"
        );

        let c3 = auto.spawn("r1");
        auto.end_child(&c3, "Drop");
        assert_eq!(auto.eng.snapshot(&c2).unwrap().phase(), CasePhase::Open);
        assert_eq!(
            auto.eng.snapshot(&auto.parent).unwrap().state().as_str(),
            "decided"
        );
        auto.replays();
    }

    fn adopted_v2_without_dropped_final() -> InstallationSpec {
        let mut v2 = build_spec(
            json!({"kind": "children", "protocol": "task", "condition": "ended", "allowEmpty": false}),
            GoMode::Gated,
            &["done", "failed"],
        );
        v2["protocols"]["task"]["steps"] = json!([
            {"name": "finish", "from": "open", "to": "done",
             "needs": [{"kind": "answer", "roles": ["lead"], "shape": "task-ans", "variants": ["Done"]}], "then": []},
            {"name": "drop", "from": "open", "to": "dropped",
             "needs": [{"kind": "answer", "roles": ["lead"], "shape": "task-ans", "variants": ["Drop"]}], "then": []},
            {"name": "fail", "from": "dropped", "to": "failed",
             "needs": [{"kind": "answer", "roles": ["lead"], "shape": "task-ans", "variants": ["Fail"]}], "then": []}
        ]);
        admit(&v2).unwrap()
    }

    #[test]
    fn adoption_rejects_child_spec_missing_final_state_in_ended_in_or_any_ended_in() {
        for condition in ["ended-in", "any-ended-in"] {
            let mut w = World::new(
                json!({"kind": "children", "protocol": "task", "condition": condition, "states": ["done", "dropped"], "allowEmpty": false}),
                GoMode::Gated,
            );
            let v1_hash = w.eng.snapshot(&w.parent).unwrap().spec_version().clone();
            let v2 = adopted_v2_without_dropped_final();
            assert_ne!(&v1_hash, v2.cases().cases_hash());
            w.eng.adopt_spec(v2, None).unwrap();
            let child = w.spawn("r1");
            assert_eq!(w.eng.snapshot(&child).unwrap().spec_version(), &v1_hash);
        }
    }

    #[test]
    fn irrelevant_child_does_not_suppress_parent_debt() {
        for need in [
            json!({
                "kind": "children", "protocol": "task", "condition": "any-ended-in",
                "state": "done",
                "where": {"childField": "round", "parentField": "round"},
                "allowEmpty": false
            }),
            json!({
                "kind": "children", "protocol": "task", "condition": "ended-in",
                "states": ["done", "dropped"],
                "where": {"childField": "round", "parentField": "round"},
                "allowEmpty": false
            }),
        ] {
            let mut w = World::new(need, GoMode::Gated);
            let waiting = |w: &World| {
                w.eng
                    .debts(&w.parent)
                    .iter()
                    .find(|d| d.role().as_str() == "lead")
                    .unwrap()
                    .is_waiting()
            };
            assert!(waiting(&w));
            let _wrong_round = w.spawn("r0");
            assert_eq!(w.go_need().1, NeedStatus::Pending);
            assert!(waiting(&w));
            let right_round = w.spawn("r1");
            assert!(!waiting(&w));
            w.end_child(&right_round, "Done");
            assert_eq!(w.go_need().1, NeedStatus::Met);
            assert!(waiting(&w));
            w.replays();
        }
    }
}
