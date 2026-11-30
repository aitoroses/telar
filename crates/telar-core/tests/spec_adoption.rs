#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{CasePhase, DebtSubject, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesHash, DataMap, InstallationSpec, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatBinding, SeatId};
    use telar_core::trail::{Fact, MemoryTrailStore, StoredEntry};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    fn json_obj(val: &Value) -> DataMap {
        let exact = parse_exact_json(&val.to_string()).unwrap();
        exact.as_object().unwrap().clone()
    }

    fn work_steps(reopen_max: u64, finish_step_name: &str) -> Value {
        json!([
            {
                "name": "retry",
                "from": "open",
                "to": "open",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Retry"]}],
                "then": [],
                "bound": {"max": reopen_max, "onLimit": "lead"}
            },
            {
                "name": finish_step_name,
                "from": "open",
                "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}],
                "then": []
            }
        ])
    }

    fn versioned_spec(reopen_max: u64, finish_step_name: &str) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopt-core-test",
            "governedBy": "ops",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "choice": {
                    "kind": "union",
                    "tag": "_tag",
                    "variants": {
                        "Retry": {"kind": "struct", "fields": {}},
                        "Done": {"kind": "struct", "fields": {}}
                    }
                }
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "empty",
                    "children": [],
                    "steps": work_steps(reopen_max, finish_step_name)
                }
            },
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        });
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn new_engine(
        spec: InstallationSpec,
        store: MemoryTrailStore,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn reopen_engine(store: MemoryTrailStore) -> Engine<MemoryTrailStore, ManualClock> {
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(200)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn answer_choice(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
        tag: &str,
    ) -> Result<(), EngineError> {
        let admitted = eng.admit_answer(
            case_id,
            seat_id,
            DebtSubject::State,
            &json_obj(&json!({"_tag": tag})),
        )?;
        eng.submit_answer(seat_id, admitted)?;
        Ok(())
    }

    fn resolve_hold(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case_id: &CaseId,
        gov: &SeatId,
    ) {
        let adm = eng
            .admit_answer(
                case_id,
                gov,
                DebtSubject::State,
                &json_obj(&json!({"_tag": "Hold", "rationale": "continue"})),
            )
            .unwrap();
        eng.submit_answer(gov, adm).unwrap();
    }

    fn steps_for_case(entries: &[StoredEntry], target: &CaseId) -> Vec<String> {
        let mut out = Vec::new();
        for raw in entries {
            let entry = raw.clone().check().unwrap();
            if let Fact::StepTaken { case_id, step, .. } = entry.fact()
                && case_id == target
            {
                out.push(step.as_str().to_owned());
            }
        }
        out
    }

    fn assert_unauthorized_adoptions(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        v2: &InstallationSpec,
        worker: &SeatId,
        c1: &CaseId,
    ) {
        assert!(matches!(
            eng.adopt_spec(v2.clone(), worker, None),
            Err(EngineError::UnauthorizedClass { .. })
        ));
        let case_lead = eng
            .bind_seat(
                RoleName::new("lead").unwrap(),
                SeatBinding::Case {
                    case_id: c1.clone(),
                },
            )
            .unwrap()
            .seat_id;
        assert!(matches!(
            eng.adopt_spec(v2.clone(), &case_lead, None),
            Err(EngineError::UnauthorizedClass { .. })
        ));
    }

    fn finish_both_cases_and_check_replay(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        (c1, c2): (&CaseId, &CaseId),
        (gov, worker): (&SeatId, &SeatId),
        (v1_hash, v2_hash): (&CasesHash, &CasesHash),
    ) {
        answer_choice(eng, c2, worker, "Retry").unwrap();
        answer_choice(eng, c2, worker, "Retry").unwrap();
        assert!(matches!(
            answer_choice(eng, c2, worker, "Retry"),
            Err(EngineError::BoundReached { .. })
        ));
        resolve_hold(eng, c1, gov);
        resolve_hold(eng, c2, gov);
        answer_choice(eng, c1, worker, "Done").unwrap();
        answer_choice(eng, c2, worker, "Done").unwrap();
        assert_eq!(eng.snapshot(c1).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(c2).unwrap().phase(), CasePhase::Closed);

        let entries = eng.store().entries();
        assert!(steps_for_case(entries, c1).contains(&String::from("finish-v1")));
        assert!(steps_for_case(entries, c2).contains(&String::from("finish-v2")));

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().get(c1).unwrap().phase(), CasePhase::Closed);
        assert_eq!(replayed.cases().get(c2).unwrap().phase(), CasePhase::Closed);
        assert_eq!(replayed.cases().get(c1).unwrap().spec_version(), v1_hash);
        assert_eq!(replayed.cases().get(c2).unwrap().spec_version(), v2_hash);
    }

    #[test]
    fn open_v1_case_keeps_v1_steps_and_bounds_while_new_cases_run_v2_and_replay_matches() {
        let v1 = versioned_spec(1, "finish-v1");
        let v2 = versioned_spec(2, "finish-v2");
        let v1_hash = v1.cases().cases_hash().clone();
        let v2_hash = v2.cases().cases_hash().clone();
        assert_ne!(v1_hash, v2_hash);

        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let gov = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;

        assert_unauthorized_adoptions(&mut eng, &v2, &worker, &c1);

        let plan = eng.plan_adoption(&v2, &gov).unwrap();
        assert_eq!(plan.previous, v1_hash);
        assert_eq!(plan.next, v2_hash);
        assert_eq!(plan.open_by_version.get(&v1_hash), Some(&1));

        let entry = eng.adopt_spec(v2.clone(), &gov, None).unwrap().unwrap();
        assert!(matches!(entry.fact(), Fact::SpecAdopted { .. }));
        assert_eq!(entry.spec_version(), &v2_hash);
        assert!(eng.adopt_spec(v2, &gov, None).unwrap().is_none());

        answer_choice(&mut eng, &c1, &worker, "Retry").unwrap();

        let store = eng.store().clone();
        let mut eng = reopen_engine(store);
        assert_eq!(eng.cases_spec().cases_hash(), &v2_hash);
        assert!(matches!(
            answer_choice(&mut eng, &c1, &worker, "Retry"),
            Err(EngineError::BoundReached { .. })
        ));

        let c2 = eng
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&c1).unwrap().spec_version(), &v1_hash);
        assert_eq!(eng.snapshot(&c2).unwrap().spec_version(), &v2_hash);

        finish_both_cases_and_check_replay(
            &mut eng,
            (&c1, &c2),
            (&gov, &worker),
            (&v1_hash, &v2_hash),
        );
    }
}
