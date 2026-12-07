#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use telar_core::case::{DebtSubject::State, Engine, OpenDebt, replay_from_store};
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblem, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn spec_with(need: &Value, children: &[&str]) -> Value {
        let str_ref = json!({"schema": {"kind": "ref", "schema": "str"}, "optional": true});
        let ask = json!({"kind": "struct", "fields": {"ask": {"schema": {"kind": "ref", "schema": "str"}}}});
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "work-ans", "variants": [tag]});
        let record = json!({"kind": "record-data", "mode": "set", "targetField": "ask", "fromAnswerField": "ask"});
        let open = json!({"kind": "open-child", "protocol": "consult", "forRole": "lead",
            "dataMap": {"ask": {"$answer": "ask"}}});
        let bound = json!({"max": 9, "onLimit": "lead"});
        json!({
            "format": "telar.spec/1", "name": "parent-need",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "work-data": {"kind": "struct", "fields": {"ask": str_ref}},
                "consult-data": {"kind": "struct", "fields": {"ask": str_ref}},
                "work-ans": {"kind": "union", "tag": "_tag", "variants": {"Ask": ask, "Set": ask,
                    "Consult": ask, "Reply": ask, "Done": {"kind": "struct", "fields": {}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "work",
            "protocols": {
                "work": {"states": ["open", "consulting", "done"], "start": "open", "final": ["done"],
                    "data": "work-data", "children": children, "steps": [
                    {"name": "ask", "from": "open", "to": "open", "bound": bound,
                        "needs": [lead("Ask")], "then": [record, open]},
                    {"name": "set", "from": "open", "to": "open", "bound": bound,
                        "needs": [lead("Set")], "then": [record]},
                    {"name": "done", "from": "open", "to": "done", "needs": [lead("Done")], "then": []},
                    {"name": "consult", "from": "open", "to": "consulting", "bound": bound,
                        "needs": [lead("Consult")], "then": []},
                    {"name": "resume", "from": "consulting", "to": "open", "needs": [{"kind": "children",
                        "protocol": "consult", "condition": "state", "state": "ready", "allowEmpty": false}],
                        "then": []}]},
                "consult": {"states": ["asked", "ready", "withdrawn", "replied"], "start": "asked",
                    "final": ["withdrawn", "replied"], "data": "consult-data", "children": [], "steps": [
                    {"name": "withdrawn-by-asker", "from": "asked", "to": "withdrawn",
                        "needs": [need], "then": []},
                    {"name": "reply", "from": "asked", "to": "ready", "needs": [lead("Reply")], "then": []},
                    {"name": "withdrawn-when-ready", "from": "ready", "to": "withdrawn",
                        "needs": [need], "then": []},
                    {"name": "finish", "from": "ready", "to": "replied", "needs": [lead("Set")], "then": []}]}
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn parent(parent_field: &str, child_field: &str) -> Value {
        json!({"kind": "parent", "parentField": parent_field, "op": "ne", "childField": child_field})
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
        fn new() -> Self {
            let mut eng = Engine::new(
                admit(&spec_with(&parent("ask", "ask"), &["consult"])).unwrap(),
                MemoryTrailStore::default(),
                ManualClock::new(TimestampMs::new(100)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), None),
            )
            .unwrap();
            let role = RoleName::new("lead").unwrap();
            let lead = eng.bind_seat(role, SeatKey::All).unwrap().seat_id;
            Self { eng, lead }
        }

        fn open(&mut self, protocol: &str, ask: &str) -> CaseId {
            let name = ProtocolName::new(protocol).unwrap();
            let opened = self.eng.open_case(&name, data(&[("ask", json!(ask))]));
            opened.unwrap().case_id
        }

        fn answer(&mut self, case: &CaseId, tag: &str, ask: &str) -> Vec<Entry> {
            let seat = self.lead.clone();
            let payload = data(&[("_tag", json!(tag)), ("ask", json!(ask))]);
            let admitted = self.eng.admit_answer(case, &seat, State, &payload).unwrap();
            self.eng.submit_answer(&seat, admitted).unwrap()
        }

        fn state(&self, case: &CaseId) -> String {
            let snap = self.eng.snapshot(case).unwrap();
            format!("{:?} {}", snap.phase(), snap.state())
        }

        fn replays(&self) {
            let world = replay_from_store(self.eng.store(), self.eng.validators()).unwrap();
            assert_eq!(world.cases(), &self.eng.snapshots());
            for case in self.eng.snapshots().keys() {
                assert_eq!(world.debts(case), self.eng.debts(case).as_slice());
            }
            assert_eq!(
                world.seat_debts(&self.lead),
                self.eng.seat_debts(&self.lead)
            );
        }

        fn lead_waits(&self, case: &CaseId) -> bool {
            let debts = self.eng.seat_debts(&self.lead);
            let mine = debts.iter().filter(|d: &&OpenDebt| d.case_id() == case);
            let state: Vec<&OpenDebt> = mine.filter(|d| *d.subject() == State).collect();
            assert_eq!(state.len(), 1, "{state:?}");
            state.iter().all(|d| d.is_waiting())
        }
    }

    fn opened_consult(entries: &[Entry]) -> CaseId {
        let found = entries.iter().find_map(|e| {
            let Fact::CaseOpened {
                case_id, protocol, ..
            } = e.fact()
            else {
                return None;
            };
            (protocol.as_str() == "consult").then(|| case_id.clone())
        });
        found.unwrap()
    }

    fn closes(entries: &[Entry], case: &CaseId) -> bool {
        entries
            .iter()
            .any(|e| matches!(e.fact(), Fact::CaseClosed { case_id, .. } if case_id == case))
    }

    #[test]
    fn a_child_ends_in_the_batch_its_parents_field_changes() {
        let mut w = World::new();
        let work = w.open("work", "none");
        let child = opened_consult(&w.answer(&work, "Ask", "q1"));
        assert!(!closes(&w.answer(&work, "Set", "q1"), &child));
        assert_eq!(w.state(&child), "Open asked");
        assert!(closes(&w.answer(&work, "Set", "none"), &child));
        assert_eq!(w.state(&child), "Closed withdrawn");
        w.replays();
    }

    #[test]
    fn a_child_whose_parent_waits_on_it_is_not_moved_by_the_parent() {
        let mut w = World::new();
        let work = w.open("work", "none");
        let child = opened_consult(&w.answer(&work, "Ask", "q1"));
        w.answer(&work, "Consult", "q1");
        assert_eq!(w.state(&work), "Open consulting");
        assert!(w.lead_waits(&child));
        assert!(w.eng.debts(&work).iter().all(|d| !d.is_waiting()));
        assert_eq!(w.eng.awaited_cases(&child), BTreeSet::from([work.clone()]));
        w.replays();
    }

    #[test]
    fn only_the_child_that_holds_the_parent_back_waits() {
        let mut w = World::new();
        let work = w.open("work", "none");
        let ready = opened_consult(&w.answer(&work, "Ask", "q1"));
        w.answer(&ready, "Reply", "q1");
        let asked = opened_consult(&w.answer(&work, "Ask", "q1"));
        w.answer(&work, "Consult", "q1");
        assert_eq!(w.state(&ready), "Open ready");
        assert_eq!(w.state(&asked), "Open asked");
        assert!(!w.lead_waits(&ready));
        assert!(w.lead_waits(&asked));
        w.replays();
    }

    #[test]
    fn a_child_whose_parent_can_still_change_the_field_does_not_wait() {
        let mut w = World::new();
        let work = w.open("work", "none");
        let child = opened_consult(&w.answer(&work, "Ask", "q1"));
        assert_eq!(w.state(&work), "Open open");
        assert!(!w.lead_waits(&child));
        w.replays();
    }

    #[test]
    fn a_root_case_with_the_need_never_moves() {
        let mut w = World::new();
        let root = w.open("consult", "q1");
        let work = w.open("work", "none");
        w.answer(&work, "Set", "other");
        assert_eq!(w.state(&root), "Open asked");
        assert!(w.eng.awaited_cases(&root).is_empty());
        w.replays();
    }

    #[test]
    fn a_child_awaits_its_open_parent_until_the_need_is_met() {
        let mut w = World::new();
        let work = w.open("work", "none");
        let child = opened_consult(&w.answer(&work, "Ask", "q1"));
        assert_eq!(w.eng.awaited_cases(&child), BTreeSet::from([work.clone()]));
        w.answer(&work, "Set", "none");
        assert!(w.eng.awaited_cases(&child).is_empty());
        w.replays();
    }

    fn refused(spec: &Value, path: &str, names: &str) {
        let problems = admit(spec).unwrap_err();
        let hit = problems.iter().any(|p| {
            p.path == path
                && p.kind == SpecProblemKind::UnknownReference
                && p.message.contains(names)
        });
        assert!(hit, "want {path} naming {names}: {problems:?}");
    }

    #[test]
    fn admission_refuses_unknown_fields_and_a_protocol_no_protocol_opens() {
        let at = "protocols.consult.steps[0].needs[0]";
        let child_path = format!("{at}.childField");
        let parent_path = format!("{at}.parentField");
        refused(
            &spec_with(&parent("ask", "nope"), &["consult"]),
            &child_path,
            "nope",
        );
        refused(
            &spec_with(&parent("nope", "ask"), &["consult"]),
            &parent_path,
            "nope",
        );
        let orphan = spec_with(&parent("ask", "ask"), &[]);
        let mut orphan_steps = orphan;
        orphan_steps["protocols"]["work"]["steps"][0]["then"]
            .as_array_mut()
            .unwrap()
            .pop();
        refused(&orphan_steps, at, "as a child");
    }
}
