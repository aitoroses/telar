#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{DebtSubject, Engine, EngineError, OpenDebt};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName, StepName,
        ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn answer(role: &str, variant: &str) -> Value {
        json!({"kind": "answer", "roles": [role], "shape": "ans", "variants": [variant]})
    }

    fn step(name: &str, (from, to): (&str, &str), need: &Value, then: &Value) -> Value {
        json!({"name": name, "from": from, "to": to, "needs": [need], "then": then, "bound": {"max": 5, "onLimit": "boss"}})
    }

    fn spec(escalate_max: u64) -> InstallationSpec {
        let empty = json!({"kind": "struct", "fields": {}});
        let variants = json!({"Escalate": empty, "Note": empty, "Park": empty, "Resume": empty, "Close": empty});
        let open_child =
            json!([{"kind": "open-child", "protocol": "esc", "forRole": "worker", "dataMap": {}}]);
        let mut escalate = step(
            "escalate",
            ("open", "open"),
            &answer("worker", "Escalate"),
            &open_child,
        );
        escalate["bound"]["max"] = json!(escalate_max);
        let record = json!([{"kind": "record-data", "mode": "set", "targetField": "note", "value": {"$literal": "n"}}]);
        let raw = json!({
            "format": "telar.spec/1", "name": "spent-loops",
            "schemas": {
                "ans": {"kind": "union", "tag": "_tag", "variants": variants},
                "lane-data": {"kind": "struct", "fields": {"note": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}}},
                "empty": empty
            },
            "classes": {}, "roles": {"worker": {"view": "all"}, "boss": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "lane",
            "protocols": {
                "lane": {
                    "states": ["open", "held", "done"], "start": "open", "final": ["done"],
                    "data": "lane-data", "children": ["esc"],
                    "steps": [
                        escalate,
                        step("note", ("open", "open"), &answer("boss", "Note"), &record),
                        step("park", ("open", "held"), &answer("boss", "Park"), &json!([])),
                        step("resume", ("held", "open"), &answer("boss", "Resume"), &json!([])),
                        step("close", ("held", "done"), &answer("boss", "Close"), &json!([]))
                    ]
                },
                "esc": {
                    "states": ["open", "closed"], "start": "open", "final": ["closed"],
                    "data": "empty", "children": [],
                    "steps": [step("close", ("open", "closed"), &answer("worker", "Close"), &json!([]))]
                }
            },
            "roster": {"seating": {}, "bindings": {"worker": {"by": "all"}, "boss": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn engine(escalate_max: u64) -> Eng {
        Engine::new(
            spec(escalate_max),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn seat(eng: &mut Eng, role: &str) -> SeatId {
        eng.bind_seat(RoleName::new(role).unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn pay(eng: &mut Eng, case: &CaseId, seat: &SeatId, tag: &str) {
        let payload: DataMap = [("_tag".to_owned(), ExactJson::String(tag.to_owned()))].into();
        let admitted = eng
            .admit_answer(case, seat, DebtSubject::State, &payload)
            .unwrap();
        eng.submit_answer(seat, admitted).unwrap();
    }

    fn worker_debt(eng: &Eng, case: &CaseId) -> OpenDebt {
        let mut debts = eng.debts(case).into_iter();
        debts.find(|d| d.role().as_str() == "worker").unwrap()
    }

    fn replayed(eng: &Eng) -> Eng {
        Engine::open_existing(
            eng.store().clone(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn assert_spent(eng: &Eng, case: &CaseId, want: Option<&[&str]>) {
        let want = want.map(|w| w.iter().map(|s| StepName::new(*s).unwrap()).collect());
        assert_eq!(eng.debt_spent_steps(&worker_debt(eng, case)), want);
        let replayed = replayed(eng);
        assert_eq!(
            replayed.debt_spent_steps(&worker_debt(&replayed, case)),
            want
        );
    }

    #[test]
    fn a_self_loop_that_only_opens_a_child_is_spent_until_any_other_step() {
        let mut eng = engine(5);
        let worker = seat(&mut eng, "worker");
        let boss = seat(&mut eng, "boss");
        let lane = eng
            .open_case(&ProtocolName::new("lane").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        assert_spent(&eng, &lane, None);

        pay(&mut eng, &lane, &worker, "Escalate");
        assert_spent(&eng, &lane, Some(&["escalate"]));
        let child = (eng.snapshots().keys())
            .find(|id| *id != &lane)
            .cloned()
            .unwrap();
        pay(&mut eng, &child, &worker, "Close");
        assert_spent(&eng, &lane, Some(&["escalate"]));

        pay(&mut eng, &lane, &boss, "Note");
        assert_spent(&eng, &lane, None);

        pay(&mut eng, &lane, &worker, "Escalate");
        assert_spent(&eng, &lane, Some(&["escalate"]));
        pay(&mut eng, &lane, &boss, "Park");
        pay(&mut eng, &lane, &boss, "Resume");
        assert_spent(&eng, &lane, None);
    }

    #[test]
    fn a_self_loop_whose_next_run_first_hits_its_bound_is_not_spent() {
        let mut eng = engine(1);
        let worker = seat(&mut eng, "worker");
        let lane = eng
            .open_case(&ProtocolName::new("lane").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        pay(&mut eng, &lane, &worker, "Escalate");
        let child = (eng.snapshots().keys())
            .find(|id| *id != &lane)
            .cloned()
            .unwrap();
        pay(&mut eng, &child, &worker, "Close");
        assert_spent(&eng, &lane, None);

        let payload: DataMap =
            [("_tag".to_owned(), ExactJson::String("Escalate".to_owned()))].into();
        let admitted = eng
            .admit_answer(&lane, &worker, DebtSubject::State, &payload)
            .unwrap();
        let refused = eng.submit_answer(&worker, admitted).unwrap_err();
        assert!(
            matches!(&refused, EngineError::BoundReached { entries, .. } if !entries.is_empty()),
            "{refused:?}"
        );
        let owes_hold = |d: &OpenDebt| d.variants().is_some_and(|v| v.iter().any(|x| x == "Hold"));
        assert!(eng.debts(&lane).iter().any(owes_hold));
    }
}
