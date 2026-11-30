#![cfg(test)]

include!("common/mod.rs");

mod tests {
    use super::MemoryTrailStore;
    use serde_json::{Value, json};
    use telar_core::case::{CasePhase, DebtSubject::State, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblem, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::Entry;
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn spec_with(field: &str, item: &Value) -> Value {
        let refs = json!({"kind": "array", "item": item});
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "work-ans", "variants": [tag]});
        let plan = json!({"name": "plan", "from": "queued", "to": "queued",
            "needs": [lead("Plan")], "bound": {"max": 3, "onLimit": "lead"},
            "then": [{"kind": "record-data", "mode": "set", "targetField": "after", "fromAnswerField": "after"}]});
        let release = json!({"name": "release", "from": "queued", "to": "ready", "then": [],
            "needs": [{"kind": "cases-ended", "field": field}]});
        let finish = json!({"name": "finish", "from": "ready", "to": "done", "then": [],
            "needs": [lead("Done")]});
        json!({
            "format": "telar.spec/1", "name": "cases-ended", "governedBy": "ops",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "case-ref": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"},
                "work-data": {"kind": "struct", "fields": {
                    "title": {"schema": {"kind": "ref", "schema": "str"}},
                    "after": {"schema": refs, "optional": true}}},
                "work-open": {"kind": "struct", "fields": {
                    "title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "work-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Plan": {"kind": "struct", "fields": {"after": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}}}}},
                    "Done": {"kind": "struct", "fields": {}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "work",
            "protocols": {"work": {
                "states": ["queued", "ready", "done"], "start": "queued", "final": ["done"],
                "data": "work-data", "openData": "work-open", "children": [],
                "engineManagedFields": {"after": {"allowFromParentEffect": false}},
                "steps": [plan, release, finish]}},
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn spec() -> Value {
        spec_with("after", &json!({"kind": "ref", "schema": "case-ref"}))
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
                admit(&spec()).unwrap(),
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

        fn open(&mut self, title: &str) -> CaseId {
            let work = ProtocolName::new("work").unwrap();
            let opened = self.eng.open_case(&work, data(&[("title", json!(title))]));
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

        fn plan(&mut self, case: &CaseId, after: &[&CaseId]) {
            let refs: Vec<&str> = after.iter().map(|c| c.as_str()).collect();
            let payload = [("_tag", json!("Plan")), ("after", json!(refs))];
            self.answer(case, &payload).unwrap();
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
        }
    }

    #[test]
    fn a_case_stays_queued_until_every_case_it_names_has_ended() {
        let mut w = World::new();
        let (a, b, c) = (w.open("a"), w.open("b"), w.open("c"));
        w.plan(&b, &[&a, &c]);
        assert_eq!(w.state(&b), "Open queued");
        w.plan(&a, &[]);
        w.answer(&a, &[("_tag", json!("Done"))]).unwrap();
        assert_eq!(w.state(&a), "Closed done");
        assert_eq!(w.state(&b), "Open queued");
        w.replays();
        w.eng.cancel_case(&c, String::from("stop")).unwrap();
        assert_eq!(w.eng.snapshot(&c).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(w.state(&b), "Open ready");
        w.replays();
    }

    #[test]
    fn a_case_that_names_a_closed_case_moves_in_the_same_call() {
        let mut w = World::new();
        let (a, b) = (w.open("a"), w.open("b"));
        w.plan(&a, &[]);
        w.answer(&a, &[("_tag", json!("Done"))]).unwrap();
        w.plan(&b, &[&a]);
        assert_eq!(w.state(&b), "Open ready");
        w.replays();
    }

    #[test]
    fn an_empty_list_holds_and_an_unset_field_does_not() {
        let mut w = World::new();
        let (unset, empty) = (w.open("unset"), w.open("empty"));
        w.plan(&empty, &[]);
        assert_eq!(w.state(&empty), "Open ready");
        assert_eq!(w.state(&unset), "Open queued");
        w.replays();
    }

    #[test]
    fn an_unknown_id_never_holds() {
        let mut w = World::new();
        let (a, b) = (w.open("a"), w.open("b"));
        let payload = [("_tag", json!("Plan")), ("after", json!(["c-000099"]))];
        w.answer(&b, &payload).unwrap();
        w.plan(&a, &[]);
        w.answer(&a, &[("_tag", json!("Done"))]).unwrap();
        assert_eq!(w.state(&b), "Open queued");
        w.replays();
    }

    fn refused(spec: &Value) -> Vec<SpecProblem> {
        admit(spec).unwrap_err()
    }

    #[test]
    fn a_field_that_is_not_a_case_ref_array_is_refused_with_its_code_path_and_fix() {
        let path = "protocols.work.steps[1].needs[0].field";
        let fix = |field: &str| {
            format!(
                "(fix: declare \"{field}\" in the data schema as an array of strings branded \"CaseRef\", or name a field that is)"
            )
        };
        let cases = [
            (
                "title",
                spec_with("title", &json!({"kind": "ref", "schema": "case-ref"})),
            ),
            (
                "missing",
                spec_with("missing", &json!({"kind": "ref", "schema": "case-ref"})),
            ),
            (
                "after",
                spec_with("after", &json!({"kind": "ref", "schema": "str"})),
            ),
        ];
        for (field, bad) in cases {
            let problems = refused(&bad);
            let hit = problems.iter().find(|p| {
                p.kind == SpecProblemKind::CasesEndedFieldNotCaseRefs
                    && p.kind.code() == "CASES_ENDED_FIELD_NOT_CASE_REFS"
                    && p.path == path
                    && p.message.starts_with("CASES_ENDED_FIELD_NOT_CASE_REFS: ")
                    && p.message.ends_with(&fix(field))
            });
            assert!(hit.is_some(), "{field}: {problems:?}");
        }
    }
}
