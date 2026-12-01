#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::iter;
    use telar_core::case::{
        Admission, Candidate, DebtSubject, Engine, EngineError, SendMessageRequest,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, MessageKindName, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, SendGate, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;
    type Plugins = (Box<dyn CheckEvaluator>, Option<Box<dyn SendGate>>);

    fn base(steps: &Value, messages: &Value) -> Value {
        let variant = json!({"kind": "struct", "fields": {}});
        json!({"format": "telar.spec/1", "name": "r3-admission", "governedBy": "ops",
            "schemas": {"empty": {"kind": "struct", "fields": {}},
                "pick": {"kind": "union", "tag": "_tag",
                    "variants": {"Again": variant, "Finish": variant}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "writer": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": messages, "root": "loop",
            "protocols": {"loop": {"states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [], "steps": steps}},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}})
    }

    fn locked_message() -> Value {
        let msg = |kind: &str, role: &str| json!({"kind": "message", "messageKind": kind, "fromRoles": [role]});
        let none = json!({"payload": "empty", "template": "ok", "ack": {"kind": "none"}});
        let steps = json!([
            {"name": "again", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"},
                "needs": [msg("tick", "lead")], "then": []},
            {"name": "finish", "from": "open", "to": "done", "needs": [msg("finish", "writer")], "then": []}]);
        base(&steps, &json!({"tick": none, "finish": none}))
    }

    fn conjoined_variants() -> Value {
        let pick = |v: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "pick", "variants": [v]});
        let steps = json!([{"name": "again", "from": "open", "to": "done",
            "needs": [pick("Again"), pick("Finish")], "then": []}]);
        base(&steps, &json!({}))
    }

    fn engine(spec: &Value) -> Eng {
        let stored = StoredInstallationSpec::from_json_str(&spec.to_string()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, validators) = (MemoryTrailStore::new(), ValidatorRegistry::new());
        let plugins: Plugins = (Box::new(NoEvaluators), None);
        Engine::new(stored.admit().unwrap(), store, clock, validators, plugins).unwrap()
    }

    fn replayed(eng: &Eng) -> Eng {
        let clock = ManualClock::new(TimestampMs::new(100));
        let gate = |_: Option<&_>| Ok(None);
        let store = eng.store().clone();
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate)).unwrap()
    }

    fn role(name: &str) -> RoleName {
        RoleName::new(name).unwrap()
    }

    fn kind(name: &str) -> MessageKindName {
        MessageKindName::new(name).unwrap()
    }

    fn payload(variant: &str) -> DataMap {
        let text = |s: &str| ExactJson::String(s.to_owned());
        let note = match variant {
            "Hold" => Some("rationale"),
            "Abort" => Some("reason"),
            _ => None,
        };
        let tag = (String::from("_tag"), text(variant));
        let note = note.map(|field| (field.to_owned(), text("why")));
        iter::once(tag).chain(note).collect()
    }

    fn send(eng: &mut Eng, (case, seat): (&CaseId, &SeatId), kind: &MessageKindName) -> Called {
        eng.send_message(SendMessageRequest {
            case_id: case.clone(),
            seat_id: seat.clone(),
            to_role: role("lead"),
            message_kind: kind.clone(),
            payload: DataMap::new(),
        })
    }

    type Called = Result<Vec<Entry>, EngineError>;

    fn submit(eng: &mut Eng, (case, seat): (&CaseId, &SeatId), candidate: &Candidate) -> Called {
        match candidate {
            Candidate::Answer { variant } => {
                let p = payload(variant.as_deref().unwrap_or("Again"));
                let admitted = eng.admit_answer(case, seat, DebtSubject::State, &p)?;
                eng.submit_answer(seat, admitted)
            }
            Candidate::Message { kind } => send(eng, (case, seat), kind),
        }
    }

    fn moved(case: &CaseId, called: &Called) -> bool {
        let (Ok(entries) | Err(EngineError::BoundReached { entries, .. })) = called else {
            return false;
        };
        entries.iter().any(|e| {
            let moving = matches!(
                e.fact(),
                Fact::StepTaken { .. }
                    | Fact::BoundLimitReached { .. }
                    | Fact::BoundResolved { .. }
            );
            moving && e.fact().case_id() == Some(case)
        })
    }

    fn listed(eng: &Eng, (case, seat): (&CaseId, &SeatId), candidate: &Candidate) -> bool {
        match candidate {
            Candidate::Answer { variant } => eng.seat_debts(seat).iter().any(|d| {
                d.case_id() == case
                    && d.subject() == &DebtSubject::State
                    && d.variants()
                        .is_none_or(|vs| variant.as_ref().is_some_and(|v| vs.contains(v)))
            }),
            Candidate::Message { kind } => (eng.message_moves(case).iter())
                .any(|m| m.seat_id() == seat && m.message_kind() == kind),
        }
    }

    fn candidates(eng: &Eng) -> Vec<Candidate> {
        let variants = ["Again", "Finish", "Hold", "Abort"];
        let answers = variants.map(|v| Candidate::Answer {
            variant: Some(v.to_owned()),
        });
        let kinds = eng.cases_spec().messages().keys().cloned();
        let messages = kinds.map(|kind| Candidate::Message { kind });
        answers.into_iter().chain(messages).collect()
    }

    fn assert_listed_iff_moves(eng: &Eng, case: &CaseId) {
        let seats = eng.seats().keys();
        let pairs = seats.flat_map(|seat| candidates(eng).into_iter().map(move |c| (seat, c)));
        for (seat, candidate) in pairs {
            let target = (case, seat);
            let called = submit(&mut replayed(eng), target, &candidate);
            let moves = moved(case, &called);
            let shown = listed(eng, target, &candidate);
            assert_eq!(shown, moves, "{seat} {candidate:?}: {called:?}");
            assert_eq!(shown, listed(&replayed(eng), target, &candidate));
            let admission = eng.admission(target, &candidate);
            assert_eq!(admission.as_ref().is_ok_and(Admission::moves), moves);
            let codes = (admission.err(), called.err());
            if let (Some(refused), Some(submitted)) = codes {
                assert_eq!(refused.code(), submitted.code(), "{candidate:?}");
            }
        }
    }

    fn open(eng: &mut Eng) -> CaseId {
        let proto = ProtocolName::new("loop").unwrap();
        eng.open_case(&proto, DataMap::new()).unwrap().case_id
    }

    fn seat(eng: &mut Eng, name: &str) -> SeatId {
        eng.bind_seat(role(name), SeatKey::All).unwrap().seat_id
    }

    #[test]
    fn a_send_a_locked_bound_refuses_is_not_a_move() {
        let mut eng = engine(&locked_message());
        let lead = seat(&mut eng, "lead");
        let case = open(&mut eng);
        let tick = kind("tick");
        assert_listed_iff_moves(&eng, &case);
        send(&mut eng, (&case, &lead), &tick).unwrap();
        assert_listed_iff_moves(&eng, &case);
        let hit = send(&mut eng, (&case, &lead), &tick);
        assert!(
            matches!(hit, Err(EngineError::BoundReached { ref entries, .. }) if !entries.is_empty())
        );
        assert_listed_iff_moves(&eng, &case);
        let hold = eng.admit_answer(&case, &lead, DebtSubject::State, &payload("Hold"));
        eng.submit_answer(&lead, hold.unwrap()).unwrap();
        assert_eq!(eng.message_moves(&case), Vec::new());
        let candidate = Candidate::Message { kind: tick };
        let refused = eng.admission((&case, &lead), &candidate).unwrap_err();
        assert_eq!(refused.code(), "BOUND_REACHED");
        assert_listed_iff_moves(&eng, &case);
        assert_eq!(replayed(&eng).message_moves(&case), Vec::new());
    }

    #[test]
    fn a_variant_the_rest_of_its_step_refuses_is_not_a_debt() {
        let mut eng = engine(&conjoined_variants());
        let lead = seat(&mut eng, "lead");
        let case = open(&mut eng);
        assert_eq!(eng.payable_answer_needs(&case), Vec::new());
        assert_eq!(eng.seat_debts(&lead), Vec::new());
        assert_eq!(eng.debts(&case), Vec::new());
        for variant in ["Again", "Finish"] {
            let candidate = Candidate::Answer {
                variant: Some(variant.to_owned()),
            };
            let refused = eng.admission((&case, &lead), &candidate).unwrap_err();
            assert_eq!(refused.code(), "UNSATISFIED_NEED");
        }
        assert_listed_iff_moves(&eng, &case);
        assert_eq!(replayed(&eng).payable_answer_needs(&case), Vec::new());
    }
}
