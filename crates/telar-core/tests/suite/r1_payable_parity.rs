#[cfg(test)]
mod tests {
    use telar_core::trail::Entry;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::TimestampMs;

    use serde_json::json;
    use telar_core::case::{
        CheckOutcome, DebtSubject::State, Engine, EngineError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName,
        ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn answer(tag: &str) -> serde_json::Value {
        json!({"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": [tag]})
    }

    fn spec() -> InstallationSpec {
        let empty = json!({"kind": "struct", "fields": {}});
        let project = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let data = json!({"kind": "struct", "fields": {"project": project}});
        let deployed = json!({"kind": "check", "check": "world.deployed", "args": {"project": {"$field": "project"}}});
        let authorization = json!({"kind": "authorization", "class": "lead-call"});
        let spawn = json!({"kind": "open-child", "protocol": "task", "forRole": "lead",
            "dataMap": {"project": {"$field": "project"}}});
        let variants = ["Waive", "Abandon", "Spawn", "Done"].map(|v| (v, empty.clone()));
        let raw = json!({
            "format": "telar.spec/1", "name": "r1-parity", "governedBy": "lead-call",
            "schemas": {"data": data, "ans": {"kind": "union", "tag": "_tag", "variants": serde_json::Map::from_iter(variants.map(|(k, v)| (k.to_owned(), v)))}},
            "classes": {"lead-call": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {"world.deployed": {"input": "data"}},
            "actions": {}, "messages": {}, "root": "job",
            "protocols": {
                "job": {
                    "states": ["open", "closed"], "start": "open", "final": ["closed"], "data": "data", "children": ["task"],
                    "steps": [
                        {"name": "waive", "from": "open", "to": "closed", "needs": [answer("Waive"), {"kind": "any", "of": [authorization, deployed]}], "then": []},
                        {"name": "spawn", "from": "open", "to": "open", "bound": {"max": 2, "onLimit": "lead"}, "needs": [answer("Spawn")], "then": [spawn]},
                        {"name": "abandon", "from": "open", "to": "closed", "needs": [answer("Abandon")], "then": []}]},
                "task": {
                    "states": ["open", "done"], "start": "open", "final": ["done"], "data": "data", "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "done", "needs": [answer("Done")], "then": []}]}},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn text(pairs: &[(&str, &str)]) -> DataMap {
        let value = |v: &str| ExactJson::String(v.to_owned());
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), value(v)))
            .collect()
    }

    struct World {
        eng: Eng,
        job: CaseId,
        lead: SeatId,
    }

    fn world() -> World {
        let clock = ManualClock::new(TimestampMs::new(100));
        let evaluator: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let mut eng = Engine::new(
            spec(),
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (evaluator, None),
        )
        .unwrap();
        let job = ProtocolName::new("job").unwrap();
        let job = eng.open_case(&job, text(&[("project", "alpha")]));
        let role = RoleName::new("lead").unwrap();
        let lead = eng.bind_seat(role, SeatKey::All).unwrap().seat_id;
        World {
            eng,
            job: job.unwrap().case_id,
            lead,
        }
    }

    impl World {
        fn owed(&self, case: &CaseId) -> Vec<String> {
            let debts = self.eng.seat_debts(&self.lead).into_iter();
            let on_case = debts.filter(|d| d.case_id() == case);
            on_case
                .flat_map(|d| d.variants().unwrap_or_default().to_vec())
                .collect()
        }

        fn case_owes(&self, case: &CaseId) -> Vec<String> {
            let debts = self.eng.debts(case).into_iter();
            debts
                .flat_map(|d| d.variants().unwrap_or_default().to_vec())
                .collect()
        }

        fn pay(&mut self, case: &CaseId, tag: &str) -> Result<Vec<Entry>, EngineError> {
            let lead = self.lead.clone();
            let admitted = self
                .eng
                .admit_answer(case, &lead, State, &text(&[("_tag", tag)]));
            admitted.and_then(|a| self.eng.submit_answer(&lead, a))
        }

        fn refused(&mut self, case: &CaseId, tag: &str, code: &str) {
            assert_eq!(self.pay(case, tag).unwrap_err().code(), code, "{tag}");
        }

        fn state(&self, case: &CaseId) -> String {
            let snapshot = self.eng.snapshot(case).unwrap();
            snapshot.state().as_str().to_owned()
        }

        fn replays(&self) {
            let replayed = replay_from_store(self.eng.store(), &ValidatorRegistry::new()).unwrap();
            assert_eq!(
                replayed.seat_debts(&self.lead),
                self.eng.seat_debts(&self.lead)
            );
            assert_eq!(
                replayed.debts(&self.job),
                self.eng.debts(&self.job).as_slice()
            );
        }
    }

    #[test]
    fn an_authorization_inside_any_is_hidden_until_its_observed_alternative_passes() {
        let mut w = world();
        let job = w.job.clone();
        assert_eq!(w.owed(&job), ["Abandon", "Spawn"]);
        assert_eq!(w.case_owes(&job), ["Abandon", "Spawn"]);
        w.refused(&job, "Waive", "UNSATISFIED_NEED");
        w.replays();
        let check = CheckId::new("world.deployed").unwrap();
        let args = text(&[("project", "alpha")]);
        w.eng
            .observe_check(&check, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(w.owed(&job), ["Abandon", "Spawn", "Waive"]);
        assert_eq!(w.case_owes(&job), ["Abandon", "Spawn", "Waive"]);
        w.replays();
        w.pay(&job, "Waive").unwrap();
        assert_eq!(w.state(&job), "closed");
    }

    #[test]
    fn a_step_to_a_final_state_is_hidden_while_children_are_open() {
        let mut w = world();
        let job = w.job.clone();
        assert_eq!(w.owed(&job), ["Abandon", "Spawn"]);
        w.pay(&job, "Spawn").unwrap();
        let task = w.eng.snapshots().into_keys().find(|c| c != &job).unwrap();
        assert_eq!(w.owed(&job), ["Spawn"]);
        assert_eq!(w.owed(&task), ["Done"]);
        w.refused(&job, "Abandon", "OPEN_CHILDREN_REMAIN");
        w.replays();
        w.pay(&task, "Done").unwrap();
        assert_eq!(w.owed(&job), ["Abandon", "Spawn"]);
        w.replays();
        w.pay(&job, "Abandon").unwrap();
        assert_eq!(w.state(&job), "closed");
    }
}
