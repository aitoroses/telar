#[cfg(test)]
mod tests {
    use telar_core::trail::Entry;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::TimestampMs;

    use serde_json::json;
    use telar_core::case::{
        Candidate, CheckOutcome, DebtSubject::State, Engine, EngineError, RoleAvailability,
        replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, ProtocolName, RoleName,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Fact, TrailStore};
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, ManualClock, NoEvaluators,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn answer(roles: &[&str], tag: &str) -> serde_json::Value {
        json!({"kind": "answer", "roles": roles, "shape": "ans", "variants": [tag]})
    }

    fn spec() -> InstallationSpec {
        let empty = json!({"kind": "struct", "fields": {}});
        let str_field = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let classes = ["decide-as-user", "lead-call", "ops"];
        let class_field = json!({"schema": {"kind": "enum", "values": classes}});
        let deployed = json!({"kind": "check", "check": "world.deployed", "args": {"project": {"$field": "project"}}});
        let classify = |class: &str| {
            let record = json!({"kind": "record-data", "mode": "set", "targetField": "projectClass", "value": {"$literal": class}});
            json!({"name": format!("classify-{class}"), "from": "triage", "to": "reviewing", "needs": [answer(&["lead"], class)], "then": [record]})
        };
        let authorization = json!({"kind": "authorization", "classFromCaseField": "projectClass", "allowedClasses": classes});
        let raw = json!({
            "format": "telar.spec/1", "name": "r1-payable",            "schemas": {
                "out": {"kind": "struct", "fields": {"project": str_field, "projectClass": class_field}},
                "node": {"kind": "struct", "fields": {"project": str_field}},
                "ans": {"kind": "union", "tag": "_tag", "variants": {"Finish": empty, "CloseDespiteRegression": empty, "Release": empty, "EndAtReleased": empty, "decide-as-user": empty, "lead-call": empty, "ops": empty}}},
            "classes": {
                "decide-as-user": {"authorizedRoles": ["user", "chief-of-staff"], "requires": [], "admitsImpossible": false},
                "lead-call": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false},
                "ops": {"authorizedRoles": ["user"], "delegatedWhenAway": [{"role": "chief-of-staff", "forRole": "user"}], "requires": [], "admitsImpossible": false}},
            "roles": {"user": {"view": "all"}, "chief-of-staff": {"view": "all"}, "lead": {"view": "all"}},
            "checks": {"world.deployed": {"input": "node"}},
            "actions": {}, "messages": {}, "root": "outcome",
            "protocols": {"outcome": {
                "states": ["triage", "reviewing", "released", "closed"], "start": "triage", "final": ["closed"], "data": "out", "children": [],
                "engineManagedFields": {"projectClass": {"default": "lead-call", "allowFromParentEffect": false}},
                "steps": [
                    classify("decide-as-user"), classify("lead-call"), classify("ops"),
                    {"name": "finish", "from": "reviewing", "to": "closed", "needs": [answer(&["lead"], "Finish")], "then": []},
                    {"name": "close-despite-regression", "from": "reviewing", "to": "closed", "needs": [answer(&["user", "chief-of-staff", "lead"], "CloseDespiteRegression"), authorization], "then": []},
                    {"name": "release", "from": "reviewing", "to": "released", "needs": [answer(&["lead"], "Release")], "then": []},
                    {"name": "end-at-released", "from": "released", "to": "closed", "needs": [answer(&["lead"], "EndAtReleased"), deployed], "then": []}]}},
            "roster": {"seating": {}, "bindings": {"user": {"by": "all"}, "chief-of-staff": {"by": "all"}, "lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    struct World {
        eng: Eng,
        case: CaseId,
        user: SeatId,
        cos: SeatId,
        lead: SeatId,
    }

    fn text(pairs: &[(&str, &str)]) -> DataMap {
        let value = |v: &str| ExactJson::String(v.to_owned());
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), value(v)))
            .collect()
    }

    fn world(class: &str) -> World {
        let clock = ManualClock::new(TimestampMs::new(100));
        let evaluator: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let hooks = (evaluator, None);
        let mut eng = Engine::new(
            spec(),
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            hooks,
        )
        .unwrap();
        let outcome = ProtocolName::new("outcome").unwrap();
        let case = eng.open_case(&outcome, text(&[("project", "alpha")]));
        let case = case.unwrap().case_id;
        let mut seat = |role: &str| {
            let role = RoleName::new(role).unwrap();
            eng.bind_seat(role, SeatKey::All).unwrap().seat_id
        };
        let (user, cos, lead) = (seat("user"), seat("chief-of-staff"), seat("lead"));
        let classify = text(&[("_tag", class)]);
        let admitted = eng.admit_answer(&case, &lead, State, &classify).unwrap();
        eng.submit_answer(&lead, admitted).unwrap();
        World {
            eng,
            case,
            user,
            cos,
            lead,
        }
    }

    impl World {
        fn owed(&self, seat: &SeatId) -> Vec<String> {
            let debts = self.eng.seat_debts(seat).into_iter();
            let on_case = debts.filter(|d| d.case_id() == &self.case);
            on_case
                .flat_map(|d| d.variants().unwrap_or_default().to_vec())
                .collect()
        }

        fn pay(&mut self, seat: &SeatId, tag: &str) -> Result<Vec<Entry>, EngineError> {
            let admitted = self
                .eng
                .admit_answer(&self.case, seat, State, &text(&[("_tag", tag)]));
            admitted.and_then(|a| self.eng.submit_answer(seat, a))
        }

        fn refused(&mut self, seat: &SeatId, tag: &str, code: &str) {
            assert_eq!(self.pay(seat, tag).unwrap_err().code(), code, "{tag}");
        }

        fn away(&mut self, availability: RoleAvailability) {
            let user = RoleName::new("user").unwrap();
            self.eng
                .set_role_availability(user, availability, None)
                .unwrap();
        }

        fn observe(&mut self, outcome: CheckOutcome) {
            let check = CheckId::new("world.deployed").unwrap();
            let args = text(&[("project", "alpha")]);
            self.eng
                .observe_check(&check, &args, outcome, None)
                .unwrap();
        }

        fn replays(&self) {
            let replayed = replay_from_store(self.eng.store(), &ValidatorRegistry::new()).unwrap();
            for seat in [&self.user, &self.cos, &self.lead] {
                assert_eq!(replayed.seat_debts(seat), self.eng.seat_debts(seat));
            }
        }
    }

    const CLOSE: &str = "CloseDespiteRegression";

    #[test]
    fn an_authorization_debt_shows_only_to_the_roles_its_case_class_authorizes() {
        let mut w = world("lead-call");
        assert_eq!(w.owed(&w.user), Vec::<String>::new());
        assert_eq!(w.owed(&w.cos), Vec::<String>::new());
        assert_eq!(w.owed(&w.lead), [CLOSE, "Finish", "Release"]);
        let (user, cos, lead) = (w.user.clone(), w.cos.clone(), w.lead.clone());
        w.refused(&user, CLOSE, "UNAUTHORIZED_CLASS");
        w.refused(&cos, CLOSE, "UNAUTHORIZED_CLASS");
        w.replays();
        w.pay(&lead, CLOSE).unwrap();

        let mut w = world("decide-as-user");
        assert_eq!(w.owed(&w.user), [CLOSE]);
        assert_eq!(w.owed(&w.cos), [CLOSE]);
        assert_eq!(w.owed(&w.lead), ["Finish", "Release"]);
        let (user, lead) = (w.user.clone(), w.lead.clone());
        w.refused(&lead, CLOSE, "UNAUTHORIZED_CLASS");
        w.replays();
        w.pay(&user, CLOSE).unwrap();
    }

    #[test]
    fn an_observed_check_debt_waits_for_its_evidence() {
        let mut w = world("lead-call");
        let lead = w.lead.clone();
        w.pay(&lead, "Release").unwrap();
        assert_eq!(w.owed(&lead), Vec::<String>::new());
        w.refused(&lead, "EndAtReleased", "UNSATISFIED_NEED");
        w.observe(CheckOutcome::Failed);
        assert_eq!(w.owed(&lead), Vec::<String>::new());
        w.replays();
        w.observe(CheckOutcome::Passed);
        assert_eq!(w.owed(&lead), ["EndAtReleased"]);
        w.replays();
        w.pay(&lead, "EndAtReleased").unwrap();
        let phase = w.eng.snapshot(&w.case).unwrap().phase().as_str();
        assert_eq!(phase, "closed");
    }

    #[test]
    fn a_delegated_role_sees_the_authorization_debt_only_while_the_authorizer_is_away() {
        let mut w = world("ops");
        let cos = w.cos.clone();
        assert_eq!(w.owed(&w.user), [CLOSE]);
        assert_eq!(w.owed(&cos), Vec::<String>::new());
        w.refused(&cos, CLOSE, "UNAUTHORIZED_CLASS");
        w.away(RoleAvailability::Away);
        assert_eq!(w.owed(&cos), [CLOSE]);
        w.replays();
        w.away(RoleAvailability::Available);
        assert_eq!(w.owed(&cos), Vec::<String>::new());
        w.replays();
        w.away(RoleAvailability::Away);
        let paid = w.pay(&cos, CLOSE).unwrap();
        let on_behalf = paid.iter().any(|e| {
            matches!(e.fact(), Fact::AuthorizationRecorded { on_behalf_of: Some(r), .. } if r.as_str() == "user")
        });
        assert!(on_behalf, "{paid:?}");
    }

    #[derive(Debug)]
    struct Above;

    impl CheckEvaluator for Above {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let num = |k: &str| args.get(k).map(ExactJson::to_json_string);
            let num = |k: &str| num(k).and_then(|v| v.parse::<f64>().ok());
            Ok(if num("score") > num("limit") {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    fn gated_spec() -> InstallationSpec {
        let num = json!({"schema": {"kind": "number"}});
        let empty = json!({"kind": "struct", "fields": {}});
        let above = json!({"kind": "check", "check": "std.above", "args": {"score": {"$field": "score"}, "limit": {"$field": "limit"}}});
        let auth = json!({"kind": "authorization", "class": "ops"});
        let raise = json!({"kind": "record-data", "mode": "set", "targetField": "score", "value": {"$literal": 5}});
        let raw = json!({
            "format": "telar.spec/1", "name": "r1-ruled-out",
            "schemas": {
                "data": {"kind": "struct", "fields": {"score": num, "limit": num}},
                "ans": {"kind": "union", "tag": "_tag", "variants": {"Go": empty, "Raise": empty}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "other": {"view": "all"}, "setter": {"view": "all"}},
            "checks": {"std.above": {"input": "data", "evaluator": "telar.std/compare/1"}},
            "actions": {}, "messages": {}, "root": "gate",
            "protocols": {"gate": {
                "states": ["waiting", "done"], "start": "waiting", "final": ["done"], "data": "data", "children": [],
                "steps": [
                    {"name": "go", "from": "waiting", "to": "done", "needs": [answer(&["lead", "other"], "Go"), auth, above], "then": []},
                    {"name": "raise", "from": "waiting", "to": "waiting", "bound": {"max": 1, "onLimit": "setter"}, "needs": [answer(&["setter"], "Raise")], "then": [raise]}]}},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "other": {"by": "all"}, "setter": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn go_refusals(eng: &mut Eng, case: &CaseId, seat: &SeatId) -> [String; 2] {
        let candidate = Candidate::Answer {
            variant: Some("Go".to_owned()),
        };
        let listed = eng.admission((case, seat), &candidate).unwrap_err();
        let go = text(&[("_tag", "Go")]);
        let admitted = eng.admit_answer(case, seat, State, &go);
        let submitted = admitted
            .and_then(|a| eng.submit_answer(seat, a))
            .unwrap_err();
        [listed, submitted].map(|e| format!("{} {e}", e.code()))
    }

    #[test]
    fn a_step_the_case_data_rules_out_is_listed_in_the_batch_that_changes_the_data() {
        let hooks: (Box<dyn CheckEvaluator>, _) = (Box::new(Above), None);
        let clock = ManualClock::new(TimestampMs::new(100));
        let store = MemoryTrailStore::default();
        let mut eng =
            Engine::new(gated_spec(), store, clock, ValidatorRegistry::new(), hooks).unwrap();
        let num = |v: &str| parse_exact_json(v).unwrap();
        let data = [("score", num("1")), ("limit", num("3"))].map(|(k, v)| (k.to_owned(), v));
        let gate = ProtocolName::new("gate").unwrap();
        let case = eng
            .open_case(&gate, data.into_iter().collect())
            .unwrap()
            .case_id;
        let mut seat = |role: &str| {
            let role = RoleName::new(role).unwrap();
            eng.bind_seat(role, SeatKey::All).unwrap().seat_id
        };
        let (lead, other, setter) = (seat("lead"), seat("other"), seat("setter"));
        let roles = |eng: &Eng| -> Vec<String> {
            let needs = eng.payable_answer_needs(&case).into_iter();
            needs.map(|n| n.role().as_str().to_owned()).collect()
        };
        assert_eq!(eng.seat_debts(&lead), []);
        assert_eq!(roles(&eng), ["setter"]);
        let before = eng.store().read_all().unwrap().len();
        let [listed, submitted] = go_refusals(&mut eng, &case, &lead);
        assert_eq!(listed, submitted);
        assert!(
            listed.ends_with("step go needs are not satisfied"),
            "{listed}"
        );
        let [listed, submitted] = go_refusals(&mut eng, &case, &other);
        assert_eq!(listed, submitted);
        assert!(listed.starts_with("UNAUTHORIZED_CLASS"), "{listed}");
        assert_eq!(eng.store().read_all().unwrap().len(), before);

        let raise = text(&[("_tag", "Raise")]);
        let admitted = eng.admit_answer(&case, &setter, State, &raise).unwrap();
        eng.submit_answer(&setter, admitted).unwrap();
        let owed = eng.seat_debts(&lead);
        assert_eq!(owed.len(), 1, "{owed:?}");
        assert!(
            owed.iter()
                .all(|d| d.variants() == Some(&["Go".to_owned()][..]))
        );
        assert_eq!(roles(&eng), ["lead", "setter"]);
        let replayed = replay_from_store_with(eng.store(), eng.validators(), &mut Above).unwrap();
        for seat in [&lead, &other, &setter] {
            assert_eq!(replayed.seat_debts(seat), eng.seat_debts(seat));
        }
    }
}
