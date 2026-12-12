#[cfg(test)]
mod tests {
    use core::iter;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        ASK_INPUT, Engine, EngineError, REPLY_INPUT, REPLY_READ_INPUT, ReplayError,
        replay_from_store,
    };
    use telar_core::protocol::{
        ExactJson, InstallationSpec, NamespacedName, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        ExtensionObservation, ExtensionPoint, InputDigest, MemoryTrailStore, StepIndex, TrailStore,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type TestEngine = Engine<MemoryTrailStore, ManualClock>;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");

    fn engine() -> TestEngine {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, vals) = (MemoryTrailStore::default(), ValidatorRegistry::new());
        Engine::new(spec, store, clock, vals, (Box::new(NoEvaluators), None)).unwrap()
    }

    fn observation(e: &TestEngine, name: &str, val: Value) -> ExtensionObservation {
        let next = e.extension_observations().keys().next_back();
        let step = StepIndex::new(next.map_or(0, |s| s.as_u64().saturating_add(1))).unwrap();
        let name = NamespacedName::new(name).unwrap();
        let digest = InputDigest::from_call(&val, None).unwrap();
        let point = ExtensionPoint::Input(name.clone());
        ExtensionObservation::new(step, point, digest, BTreeMap::from([(name, val)])).unwrap()
    }

    fn input(e: &mut TestEngine, name: &str, val: Value, by: &str) -> Result<String, EngineError> {
        let obs = observation(e, name, val);
        let entry = e.record_extension_observation(obs, Some(by.to_owned()))?;
        Ok(entry.id().as_str().to_owned())
    }

    fn ask(e: &mut TestEngine, seat: &SeatId, question: &str) -> String {
        let val =
            json!({"seat": seat.as_str(), "role": "owner", "cases": [], "question": question});
        input(e, ASK_INPUT, val, seat.as_str()).unwrap()
    }

    fn reply(e: &mut TestEngine, seat: &SeatId, ask: &str) -> Result<String, EngineError> {
        let val = json!({"askId": ask, "seat": seat.as_str(), "answer": "Target main."});
        input(e, REPLY_INPUT, val, &format!("{REPLY_INPUT}:{ask}"))
    }

    fn refused(result: &Result<String, EngineError>) -> bool {
        let invalid =
            |e: &EngineError| matches!(e, EngineError::Replay(ReplayError::InvalidReply { .. }));
        result.as_ref().is_err_and(invalid)
    }

    fn seated() -> (TestEngine, SeatId) {
        let mut e = engine();
        let version = ExactJson::String(String::from("1.0.0"));
        let data = iter::once((String::from("version"), version)).collect();
        let opened = e.open_case(&ProtocolName::new("release").unwrap(), data);
        let binding = SeatKey::Case {
            case_id: opened.unwrap().case_id,
        };
        let seat = e
            .bind_seat(RoleName::new("owner").unwrap(), binding)
            .unwrap()
            .seat_id;
        (e, seat)
    }

    #[test]
    fn a_refused_reply_appends_nothing() {
        let (mut e, seat) = seated();
        let q1 = ask(&mut e, &seat, "Which branch?");
        let before = e.store().read_all().unwrap().len();
        let foreign = json!({"askId": q1, "seat": seat.as_str(), "answer": "main"});
        assert!(refused(&input(&mut e, REPLY_INPUT, foreign, seat.as_str())));
        assert!(refused(&reply(&mut e, &seat, "f-999999")));
        let blank = json!({"askId": q1, "seat": seat.as_str(), "answer": "  "});
        let by = format!("{REPLY_INPUT}:{q1}");
        assert!(refused(&input(&mut e, REPLY_INPUT, blank, &by)));
        assert_eq!(e.store().read_all().unwrap().len(), before);
        assert_eq!(e.open_asks()[seat.as_str()].len(), 1);
    }

    #[test]
    fn a_reply_resolves_one_question_and_delivers_once_in_live_and_replay() {
        let (mut e, seat) = seated();
        let (q1, q2) = (ask(&mut e, &seat, "Same?"), ask(&mut e, &seat, "Same?"));
        let id = reply(&mut e, &seat, &q1).unwrap();
        assert!(
            refused(&reply(&mut e, &seat, &q1)),
            "a question is answered once"
        );
        let open: Vec<&str> = e.open_asks()[seat.as_str()]
            .iter()
            .map(|a| a.0.as_str())
            .collect();
        assert_eq!(open, [q2.as_str()], "identical questions stay distinct");
        let replies = e.seat_replies(&seat);
        let rows: Vec<_> = replies
            .iter()
            .map(|r| (r.id.as_str(), r.ask_id.as_str()))
            .collect();
        assert_eq!(rows, [(id.as_str(), q1.as_str())]);
        assert_eq!(
            (&*replies[0].question, &*replies[0].answer),
            ("Same?", "Target main.")
        );
        let replayed = replay_from_store(e.store(), e.validators()).unwrap();
        assert_eq!(replayed.seat_replies(&seat), replies.as_slice());

        let read = json!({"seat": seat.as_str(), "replyId": id});
        assert!(refused(&input(
            &mut e,
            REPLY_READ_INPUT,
            read.clone(),
            "s-999999"
        )));
        input(&mut e, REPLY_READ_INPUT, read.clone(), seat.as_str()).unwrap();
        assert!(refused(&input(
            &mut e,
            REPLY_READ_INPUT,
            read,
            seat.as_str()
        )));
        assert_eq!(e.seat_replies(&seat), []);
    }

    #[test]
    fn closing_a_seat_drops_its_questions_and_unread_replies() {
        let (mut e, seat) = seated();
        let (q1, _) = (ask(&mut e, &seat, "First?"), ask(&mut e, &seat, "Second?"));
        reply(&mut e, &seat, &q1).unwrap();
        e.close_seat(&seat).unwrap();
        assert_eq!(
            (e.open_asks().get(seat.as_str()), e.seat_replies(&seat)),
            (None, vec![])
        );
        let replayed = replay_from_store(e.store(), e.validators()).unwrap();
        assert_eq!(replayed.seat_replies(&seat), []);
        let entries = e.store().read_all().unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|x| x.kind == "extension-observed")
                .count(),
            3
        );
    }
}
