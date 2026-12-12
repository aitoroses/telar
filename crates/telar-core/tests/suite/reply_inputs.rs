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
        parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        ExtensionObservation, ExtensionPoint, InputDigest, MemoryTrailStore, StepIndex,
        StoredEntry, TrailStore,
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

    fn observation(
        e: &TestEngine,
        name: &str,
        val: Value,
        extra: &[(&str, Value)],
    ) -> ExtensionObservation {
        let next = e.extension_observations().keys().next_back();
        let step = StepIndex::new(next.map_or(0, |s| s.as_u64().saturating_add(1))).unwrap();
        let name = NamespacedName::new(name).unwrap();
        let digest = InputDigest::from_call(&val, None).unwrap();
        let point = ExtensionPoint::Input(name.clone());
        let mut entries = BTreeMap::from([(name, val)]);
        entries.extend(
            extra
                .iter()
                .map(|(k, v)| (NamespacedName::new(*k).unwrap(), v.clone())),
        );
        ExtensionObservation::new(step, point, digest, entries).unwrap()
    }

    fn input_with(
        e: &mut TestEngine,
        (name, val, by): (&str, Value, &str),
        extra: &[(&str, Value)],
    ) -> Result<String, EngineError> {
        let obs = observation(e, name, val, extra);
        let entry = e.record_extension_observation(obs, Some(by.to_owned()))?;
        Ok(entry.id().as_str().to_owned())
    }

    fn input(e: &mut TestEngine, name: &str, val: Value, by: &str) -> Result<String, EngineError> {
        input_with(e, (name, val, by), &[])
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

    fn seat(e: &mut TestEngine) -> SeatId {
        let version = ExactJson::String(String::from("1.0.0"));
        let data = iter::once((String::from("version"), version)).collect();
        let opened = e.open_case(&ProtocolName::new("release").unwrap(), data);
        let binding = SeatKey::Case {
            case_id: opened.unwrap().case_id,
        };
        let bound = e.bind_seat(RoleName::new("owner").unwrap(), binding);
        bound.unwrap().seat_id
    }

    fn seated() -> (TestEngine, SeatId) {
        let mut e = engine();
        let seat = seat(&mut e);
        (e, seat)
    }

    fn replay_tampered(e: &TestEngine, from: &str, to: &str) -> Result<(), ReplayError> {
        replay_edited(e, |x| {
            let raw = x.payload.to_json_string().replace(from, to);
            x.payload = parse_exact_json(&raw).unwrap();
        })
    }

    fn replay_edited(e: &TestEngine, edit: impl Fn(&mut StoredEntry)) -> Result<(), ReplayError> {
        replay_from_store(&edited(e, edit), e.validators()).map(|_| ())
    }

    fn edited(e: &TestEngine, edit: impl Fn(&mut StoredEntry)) -> MemoryTrailStore {
        let mut entries = e.store().read_all().unwrap();
        let observed = entries
            .iter_mut()
            .filter(|x| x.kind == "extension-observed");
        observed.for_each(edit);
        let artifacts = e.store().read_spec_artifacts().unwrap();
        MemoryTrailStore::from_parts(artifacts, entries)
    }

    fn open_roles(e: &TestEngine) -> Vec<(String, String)> {
        let rows = e.open_questions().into_iter();
        rows.map(|q| (q.id.to_string(), q.role.to_string()))
            .collect()
    }

    #[test]
    fn an_input_reads_only_its_own_payload_and_its_provenance_owns_it() {
        let (mut e, seat) = seated();
        let other = self::seat(&mut e);
        let q = ask(&mut e, &seat, "Which branch?");
        let before = e.store().read_all().unwrap().len();
        let foreign = json!({"seat": other.as_str(), "question": "Which tag?"});
        assert!(refused(&input(&mut e, ASK_INPUT, foreign, seat.as_str())));
        let answer = json!({"askId": q, "seat": seat.as_str(), "answer": "main"});
        let by = format!("{REPLY_INPUT}:{q}");
        let decoy = [(ASK_INPUT, json!({"seat": other.as_str(), "question": "x"}))];
        assert!(refused(&input_with(
            &mut e,
            (REPLY_INPUT, answer, &by),
            &decoy
        )));
        assert_eq!(e.store().read_all().unwrap().len(), before);
        reply(&mut e, &seat, &q).unwrap();
        assert_eq!(replay_edited(&e, |_| {}), Ok(()));
        let (mine, theirs) = (seat.to_string(), other.to_string());
        let moved = replay_edited(&e, |x| {
            if x.provenance.r#ref.as_deref() == Some(mine.as_str()) {
                x.provenance.r#ref = Some(theirs.clone());
            }
        });
        assert!(
            matches!(moved, Err(ReplayError::InvalidReply { .. })),
            "{moved:?}"
        );
        let extra = format!("{{\"{ASK_INPUT}\":{{\"seat\":\"{other}\"}},\"{REPLY_INPUT}\":");
        let decoyed = replay_tampered(&e, &format!("{{\"{REPLY_INPUT}\":"), &extra);
        assert!(
            matches!(decoyed, Err(ReplayError::InvalidReply { .. })),
            "{decoyed:?}"
        );
    }

    #[test]
    fn a_question_takes_its_role_from_its_seat_live_and_on_replay() {
        let (mut e, seat) = seated();
        let bare = json!({"seat": seat.as_str(), "question": "No role?"});
        let q1 = input(&mut e, ASK_INPUT, bare, seat.as_str()).unwrap();
        let wrong = json!({"seat": seat.as_str(), "role": "lead", "question": "Wrong role?"});
        let q2 = input(&mut e, ASK_INPUT, wrong, seat.as_str()).unwrap();
        let owner = String::from("owner");
        assert_eq!(open_roles(&e), [(q1, owner.clone()), (q2, owner)]);
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, vals) = (edited(&e, |_| {}), ValidatorRegistry::new());
        let reopened: TestEngine = Engine::open_existing(
            store,
            clock,
            vals,
            (Box::new(NoEvaluators), |_hook| Ok(None)),
        )
        .unwrap();
        assert_eq!(open_roles(&reopened), open_roles(&e));
    }

    #[test]
    fn an_ask_needs_question_text_and_an_active_seat_live_and_on_replay() {
        let (mut e, seat) = seated();
        let closed = self::seat(&mut e);
        e.close_seat(&closed).unwrap();
        let before = e.store().read_all().unwrap().len();
        let asked =
            |s: &SeatId, q: Value| json!({"seat": s.as_str(), "role": "owner", "question": q});
        let unknown = SeatId::new("s-999999").unwrap();
        let bad = [
            (json!({"seat": seat.as_str(), "role": "owner"}), &seat),
            (asked(&seat, json!(" ")), &seat),
            (asked(&unknown, json!("Which branch?")), &unknown),
            (asked(&closed, json!("Which branch?")), &closed),
            (
                json!({"seat": seat.as_str(), "question": "Q?", "cases": [""]}),
                &seat,
            ),
            (
                json!({"seat": seat.as_str(), "question": "Q?", "cases": "c-1"}),
                &seat,
            ),
        ];
        for (val, by) in bad {
            assert!(refused(&input(&mut e, ASK_INPUT, val, by.as_str())));
        }
        assert_eq!(e.store().read_all().unwrap().len(), before);
        let q = ask(&mut e, &seat, "Which branch?");
        reply(&mut e, &seat, &q).unwrap();
        assert_eq!(replay_tampered(&e, "", ""), Ok(()));
        let (s, c) = (format!("\"{seat}\""), format!("\"{closed}\""));
        for (from, to) in [
            ("\"question\"", "\"note\""),
            ("\"Which branch?\"", "\" \""),
            ("\"cases\":[]", "\"cases\":[\"\"]"),
            (s.as_str(), "\"s-999999\""),
            (s.as_str(), c.as_str()),
        ] {
            let replayed = replay_tampered(&e, from, to);
            assert!(
                matches!(replayed, Err(ReplayError::InvalidReply { .. })),
                "{from}: {replayed:?}"
            );
        }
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
        assert_eq!(e.open_questions().len(), 1);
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
        let open: Vec<String> = e
            .open_questions()
            .iter()
            .map(|q| q.id.to_string())
            .collect();
        assert_eq!(open, [q2], "identical questions stay distinct");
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
            (e.open_questions(), e.seat_replies(&seat)),
            (vec![], vec![])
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
