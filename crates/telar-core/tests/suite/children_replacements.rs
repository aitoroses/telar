#[cfg(test)]
mod tests {
    use core::slice;
    use serde_json::{Value, json};
    use telar_core::case::{
        CaseProgress, DebtSubject::State, Engine, EngineError, MissingNeed, NeedStatus,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblem, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, MemoryTrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum GoMode {
        Gated,
        Auto,
    }

    fn ended_in(replacements: Option<&str>) -> Value {
        let mut need = json!({"kind": "children", "protocol": "task", "condition": "ended-in", "state": "done", "allowEmpty": false});
        if let Some(field) = replacements {
            need["replacements"] = json!(field);
        }
        need
    }

    fn pair_schema(part: &str) -> Value {
        json!({"kind": "struct", "fields": {
            "part": {"schema": {"kind": "ref", "schema": part}},
            "by": {"schema": {"kind": "ref", "schema": "case-ref"}}}})
    }

    fn schemas(replaced_item: &Value) -> Value {
        json!({
            "str": {"kind": "string", "nonEmpty": true},
            "case-ref": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"},
            "pair": pair_schema("case-ref"),
            "parent-data": {"kind": "struct", "fields": {
                "round": {"schema": {"kind": "ref", "schema": "str"}},
                "replaced": {"schema": {"kind": "array", "item": replaced_item}, "optional": true}}},
            "task-data": {"kind": "struct", "fields": {"round": {"schema": {"kind": "ref", "schema": "str"}}}},
            "parent-ans": {"kind": "union", "tag": "_tag", "variants": {
                "Spawn": {"kind": "struct", "fields": {"round": {"schema": {"kind": "ref", "schema": "str"}}}},
                "Replace": {"kind": "struct", "fields": {"replaced": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "pair"}}}}},
                "Gather": {"kind": "struct", "fields": {}},
                "Regroup": {"kind": "struct", "fields": {}},
                "Go": {"kind": "struct", "fields": {}},
                "End": {"kind": "struct", "fields": {}}}},
            "task-ans": {"kind": "union", "tag": "_tag", "variants": {
                "Done": {"kind": "struct", "fields": {}},
                "Drop": {"kind": "struct", "fields": {}}}}
        })
    }

    fn build_spec(go_need: &[Value], mode: GoMode, replaced_item: &Value) -> Value {
        let ans = |shape: &str, tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": shape, "variants": [tag]});
        let mut go_needs = go_need.to_vec();
        if mode == GoMode::Gated {
            go_needs.push(ans("parent-ans", "Go"));
        }
        let looped = |name: &str, tag: &str, then: Value| {
            json!({"name": name, "from": "working", "to": "working", "bound": {"max": 9, "onLimit": "lead"},
                   "needs": [ans("parent-ans", tag)], "then": then})
        };
        json!({
            "format": "telar.spec/1", "name": "children-replacements",
            "schemas": schemas(replaced_item),
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "parent",
            "protocols": {
                "task": {
                    "states": ["open", "done", "dropped"], "start": "open",
                    "final": ["done", "dropped"], "data": "task-data", "children": [],
                    "steps": [
                        {"name": "finish", "from": "open", "to": "done", "needs": [ans("task-ans", "Done")], "then": []},
                        {"name": "drop", "from": "open", "to": "dropped", "needs": [ans("task-ans", "Drop")], "then": []}
                    ]
                },
                "parent": {
                    "states": ["working", "gathered", "decided", "done"], "start": "working", "final": ["done"],
                    "data": "parent-data", "children": ["task"],
                    "engineManagedFields": {"replaced": {"allowFromParentEffect": false}},
                    "steps": [
                        looped("spawn", "Spawn", json!([{"kind": "open-child", "protocol": "task", "forRole": "lead", "dataMap": {"round": {"$answer": "round"}}}])),
                        looped("replace", "Replace", json!([{"kind": "record-data", "mode": "set", "targetField": "replaced", "fromAnswerField": "replaced"}])),
                        {"name": "gather", "from": "working", "to": "gathered", "needs": [ans("parent-ans", "Gather")], "then": []},
                        {"name": "regroup", "from": "gathered", "to": "working", "bound": {"max": 9, "onLimit": "lead"},
                         "needs": [ans("parent-ans", "Regroup")], "then": []},
                        {"name": "go", "from": "gathered", "to": "decided", "needs": go_needs, "then": []},
                        {"name": "finish", "from": "decided", "to": "done",
                         "needs": [ans("parent-ans", "End"), {"kind": "children", "protocol": "task", "condition": "ended", "allowEmpty": true}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn spec(go_need: &[Value], mode: GoMode) -> Value {
        build_spec(go_need, mode, &json!({"kind": "ref", "schema": "pair"}))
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
    }

    impl World {
        fn new(go_needs: &[Value], mode: GoMode) -> Self {
            let mut eng = Engine::new(
                admit(&spec(go_needs, mode)).unwrap(),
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
            Self { eng, lead }
        }

        fn open(&mut self) -> CaseId {
            let proto = ProtocolName::new("parent").unwrap();
            let opened = self.eng.open_case(&proto, data(&[("round", json!("r1"))]));
            opened.unwrap().case_id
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

        fn tag(&mut self, case: &CaseId, tag: &str) {
            self.answer(case, &[("_tag", json!(tag))]).unwrap();
        }

        fn spawn(&mut self, parent: &CaseId) -> CaseId {
            self.spawn_in(parent, "r1")
        }

        fn spawn_in(&mut self, parent: &CaseId, round: &str) -> CaseId {
            let before: Vec<CaseId> = self.eng.snapshots().keys().cloned().collect();
            let payload = [("_tag", json!("Spawn")), ("round", json!(round))];
            self.answer(parent, &payload).unwrap();
            let snapshots = self.eng.snapshots();
            snapshots
                .keys()
                .find(|id| !before.contains(id))
                .unwrap()
                .clone()
        }

        fn cancel(&mut self, case: &CaseId) {
            self.eng
                .cancel_case(case, String::from("re-ordered"))
                .unwrap();
        }

        fn replace(&mut self, parent: &CaseId, pairs: &[(&CaseId, &CaseId)]) {
            let list: Vec<Value> = pairs
                .iter()
                .map(|(part, by)| json!({"part": part.as_str(), "by": by.as_str()}))
                .collect();
            let payload = [("_tag", json!("Replace")), ("replaced", json!(list))];
            self.answer(parent, &payload).unwrap();
        }

        fn state(&self, case: &CaseId) -> String {
            let snap = self.eng.snapshot(case).unwrap();
            format!("{:?} {}", snap.phase(), snap.state())
        }

        fn go_status(&self, parent: &CaseId) -> NeedStatus {
            let steps = self.eng.next_steps(parent);
            let go = steps.iter().find(|s| s.step.as_str() == "go").unwrap();
            go.needs
                .iter()
                .find(|n| n.kind == "children")
                .unwrap()
                .status
        }

        fn only_lead_moves(&self, case: &CaseId) -> bool {
            let debts = self.eng.debts(case);
            debts
                .iter()
                .find(|d| d.role().as_str() == "lead")
                .unwrap()
                .is_waiting()
        }

        fn go_refusal(&mut self, parent: &CaseId) -> String {
            match self.answer(parent, &[("_tag", json!("Go"))]) {
                Err(EngineError::UnsatisfiedNeed { reason, .. }) => reason,
                other => panic!("expected UNSATISFIED_NEED, got {other:?}"),
            }
        }

        fn replays(&self) {
            let world = replay_from_store(self.eng.store(), self.eng.validators()).unwrap();
            assert_eq!(world.cases(), &self.eng.snapshots());
            for id in self.eng.snapshots().keys() {
                assert_eq!(world.next_steps(id), self.eng.next_steps(id).as_slice());
                assert_eq!(world.debts(id), self.eng.debts(id).as_slice());
            }
        }
    }

    struct Split {
        w: World,
        parent: CaseId,
        part: CaseId,
        elsewhere: CaseId,
        by: CaseId,
    }

    fn split(replacements: Option<&str>, mode: GoMode) -> Split {
        split_on(&[ended_in(replacements)], mode)
    }

    fn split_on(go_needs: &[Value], mode: GoMode) -> Split {
        let mut w = World::new(go_needs, mode);
        let parent = w.open();
        let done = w.spawn(&parent);
        let part = w.spawn(&parent);
        w.tag(&done, "Done");
        w.cancel(&part);
        let elsewhere = w.open();
        let by = w.spawn(&elsewhere);
        Split {
            w,
            parent,
            part,
            elsewhere,
            by,
        }
    }

    fn unreplaced(part: &CaseId) -> String {
        format!("children {part} ended cancelled with no closed replacement in replaced")
    }

    #[test]
    fn replacement_met_when_by_is_closed_in_a_required_state() {
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(Some("replaced"), GoMode::Gated);
        w.tag(&by, "Done");
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_status(&parent), NeedStatus::Met);
        w.tag(&parent, "Go");
        assert_eq!(w.state(&parent), "Open decided");
        w.replays();
    }

    #[test]
    fn replacement_refused_while_by_is_open_and_met_once_it_closes() {
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(Some("replaced"), GoMode::Gated);
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert!(!w.only_lead_moves(&parent));
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
        w.tag(&by, "Done");
        assert_eq!(w.go_status(&parent), NeedStatus::Met);
        assert!(w.only_lead_moves(&parent));
        w.tag(&parent, "Go");
        assert_eq!(w.state(&parent), "Open decided");
        w.replays();
    }

    #[test]
    fn replacement_refused_when_by_is_cancelled_or_closed_in_another_state() {
        for end_by in ["cancel", "Drop"] {
            let Split {
                mut w,
                parent,
                part,
                by,
                ..
            } = split(Some("replaced"), GoMode::Gated);
            if end_by == "cancel" {
                w.cancel(&by);
            } else {
                w.tag(&by, end_by);
            }
            w.replace(&parent, &[(&part, &by)]);
            w.tag(&parent, "Gather");
            assert_eq!(w.go_status(&parent), NeedStatus::Pending, "{end_by}");
            assert!(w.only_lead_moves(&parent), "{end_by}");
            assert_eq!(w.go_refusal(&parent), unreplaced(&part), "{end_by}");
            w.replays();
        }
    }

    #[test]
    fn replacement_refused_when_by_has_the_wrong_protocol() {
        let Split {
            mut w,
            parent,
            part,
            elsewhere,
            by,
        } = split(Some("replaced"), GoMode::Gated);
        w.tag(&by, "Done");
        w.tag(&elsewhere, "Gather");
        w.tag(&elsewhere, "Go");
        w.tag(&elsewhere, "End");
        assert_eq!(w.state(&elsewhere), "Closed done");
        w.replace(&parent, &[(&part, &elsewhere)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
        w.replays();
    }

    #[test]
    fn replacement_open_by_of_the_wrong_protocol_keeps_the_parent_waiting() {
        let Split {
            mut w,
            parent,
            part,
            elsewhere,
            ..
        } = split(Some("replaced"), GoMode::Gated);
        w.replace(&parent, &[(&part, &elsewhere)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.state(&elsewhere), "Open working");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert!(w.only_lead_moves(&parent));
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
    }

    #[test]
    fn replacement_refusal_names_parts_under_an_unmet_any_need() {
        let all_open = json!({"kind": "children", "protocol": "task", "condition": "state", "state": "open", "allowEmpty": false});
        let any = json!({"kind": "any", "of": [ended_in(Some("replaced")), all_open]});
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split_on(&[any], GoMode::Gated);
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
        w.tag(&by, "Done");
        w.tag(&parent, "Go");
        assert_eq!(w.state(&parent), "Open decided");
        w.replays();
    }

    #[test]
    fn replacement_refusal_names_parts_of_every_unmet_children_need() {
        let mut same_round = ended_in(Some("replaced"));
        same_round["where"] = json!({"childField": "round", "parentField": "round"});
        let Split {
            mut w,
            parent,
            part,
            ..
        } = split_on(&[same_round, ended_in(Some("replaced"))], GoMode::Gated);
        let other_round = w.spawn_in(&parent, "r2");
        w.cancel(&other_round);
        w.tag(&parent, "Gather");
        assert_eq!(
            w.go_refusal(&parent),
            format!(
                "children {part}, {other_round} ended cancelled with no closed replacement in replaced"
            )
        );
        w.replays();
    }

    #[test]
    fn replacement_refused_with_no_pair_for_the_part() {
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(Some("replaced"), GoMode::Gated);
        w.tag(&by, "Done");
        let ghost = CaseId::new("c-000099").unwrap();
        w.replace(&parent, &[(&ghost, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
        w.replays();
    }

    #[test]
    fn replacement_chain_is_not_followed() {
        let Split {
            mut w,
            parent,
            part,
            elsewhere,
            by,
        } = split(Some("replaced"), GoMode::Gated);
        let final_by = w.spawn(&elsewhere);
        w.cancel(&by);
        w.tag(&final_by, "Done");
        w.replace(&parent, &[(&part, &by), (&by, &final_by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert_eq!(w.go_refusal(&parent), unreplaced(&part));
        w.replays();
    }

    #[test]
    fn replacement_wakes_the_parent_when_by_closes_elsewhere() {
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(Some("replaced"), GoMode::Auto);
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.state(&parent), "Open gathered");
        let Some(CaseProgress::Waiting {
            missing: MissingNeed::Children {
                open, cancelled, ..
            },
            ..
        }) = w.eng.case_progress(&parent)
        else {
            panic!(
                "expected a children wait: {:?}",
                w.eng.case_progress(&parent)
            );
        };
        assert_eq!((open, cancelled), (vec![], vec![part]));
        w.tag(&by, "Done");
        assert_eq!(w.state(&parent), "Open decided");
        w.replays();
    }

    #[test]
    fn without_replacements_a_cancelled_part_stays_refused_as_before() {
        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(None, GoMode::Auto);
        w.tag(&by, "Done");
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert_eq!(w.state(&parent), "Open gathered");
        assert_eq!(w.go_status(&parent), NeedStatus::Pending);
        assert!(w.only_lead_moves(&parent));
        w.replays();

        let Split {
            mut w,
            parent,
            part,
            by,
            ..
        } = split(None, GoMode::Gated);
        w.tag(&by, "Done");
        w.replace(&parent, &[(&part, &by)]);
        w.tag(&parent, "Gather");
        assert!(w.only_lead_moves(&parent));
        assert_eq!(w.go_refusal(&parent), "step go needs are not satisfied");
    }

    fn refused(spec: &Value) -> Vec<SpecProblem> {
        admit(spec).unwrap_err()
    }

    const GO_NEED: &str = "protocols.parent.steps[4].needs[0]";

    #[test]
    fn replacements_admitted_on_ended_in_with_a_pairs_field() {
        for mode in [GoMode::Gated, GoMode::Auto] {
            admit(&spec(&[ended_in(Some("replaced"))], mode)).unwrap();
        }
    }

    #[test]
    fn replacements_refused_off_ended_in_at_the_need_path() {
        let mut needs = Vec::new();
        for condition in ["ended", "any-ended-in"] {
            let mut need = ended_in(Some("replaced"));
            need["condition"] = json!(condition);
            if condition == "ended" {
                need.as_object_mut().unwrap().remove("state");
            } else {
                need["allowEmpty"] = json!(false);
            }
            needs.push(need);
        }
        for need in needs {
            let problems = refused(&spec(slice::from_ref(&need), GoMode::Gated));
            let hit = problems.iter().any(|p| {
                p.kind == SpecProblemKind::SchemaViolation
                    && p.path == format!("{GO_NEED}.replacements")
            });
            assert!(hit, "{need}: {problems:?}");
        }
    }

    #[test]
    fn replacements_field_that_is_not_pairs_is_refused() {
        let need = ended_in(Some("replaced"));
        let missing = spec(&[ended_in(Some("absent"))], GoMode::Gated);
        let refs = build_spec(
            slice::from_ref(&need),
            GoMode::Gated,
            &json!({"kind": "ref", "schema": "case-ref"}),
        );
        let plain_part = build_spec(&[need], GoMode::Gated, &pair_schema("str"));
        for (field, bad) in [
            ("absent", missing),
            ("replaced", refs),
            ("replaced", plain_part),
        ] {
            let problems = refused(&bad);
            let hit = problems.iter().any(|p| {
                p.kind == SpecProblemKind::ChildrenReplacementsFieldNotPairs
                    && p.kind.code() == "CHILDREN_REPLACEMENTS_FIELD_NOT_PAIRS"
                    && p.path == format!("{GO_NEED}.replacements")
                    && p.message
                        .starts_with("CHILDREN_REPLACEMENTS_FIELD_NOT_PAIRS: ")
                    && p.message.contains(&format!("{field:?}"))
                    && p.message.contains("(fix: ")
            });
            assert!(hit, "{field}: {problems:?}");
        }
    }
}
