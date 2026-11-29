#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{
        DebtSubject::State, Engine, OpenCaseRequest, ReplayError, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::SchemaName;
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, LabelKey, LabelValue, MessageKindName,
        NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatBinding, SeatId, SeatLabels};
    use telar_core::trail::Fact;
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendSubject, SendVerdict,
    };

    #[derive(Clone, Copy)]
    enum HookMode {
        Absent,
        Send,
    }

    fn spec_json(mode: HookMode) -> String {
        let hook = match mode {
            HookMode::Absent => "",
            HookMode::Send => r#""hooks":{"send":"guild.send"},"#,
        };
        format!(
            r#"{{"format":"telar.spec/1","name":"deliv","governedBy":"ops",{hook}"schemas":{{"d":{{"kind":"struct","fields":{{"project":{{"schema":{{"kind":"string","nonEmpty":true}},"optional":true}}}}}},"m":{{"kind":"struct","fields":{{"text":{{"schema":{{"kind":"string","nonEmpty":true}}}}}}}},"ans":{{"kind":"struct","fields":{{"ok":{{"schema":{{"kind":"boolean"}}}}}}}}}},"classes":{{"ops":{{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}}}},"roles":{{"lead":{{"view":"all","seatLabels":{{"rung":["cheap","strong"]}}}},"worker":{{"view":"all"}}}},"checks":{{}},"actions":{{}},"messages":{{"note":{{"payload":"m","template":"Note: {{{{text}}}}","ack":{{"kind":"none"}}}}}},"root":"p","protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{{"name":"finish","from":"open","to":"done","needs":[{{"kind":"answer","roles":["lead"],"shape":"ans"}}],"then":[]}}]}}}},"roster":{{"seating":{{}},"caps":{{}},"grants":{{}}}}}}"#
        )
    }

    struct DenySecretGate;

    impl SendGate for DenySecretGate {
        fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
            if input.rendered.contains("secret") {
                let reason =
                    NonEmptyString::new("contains secret").map_err(|err| GateError::Failed {
                        message: err.to_string(),
                    })?;
                Ok(SendVerdict::Deny { reason })
            } else {
                Ok(SendVerdict::Allow)
            }
        }
    }

    fn gate_for(mode: HookMode) -> Option<Box<dyn SendGate>> {
        match mode {
            HookMode::Absent => None,
            HookMode::Send => Some(Box::new(DenySecretGate)),
        }
    }

    #[test]
    fn a_declared_send_hook_without_a_gate_never_delivers() {
        let fresh = |mode: HookMode, gate: Option<Box<dyn SendGate>>| {
            Engine::new(
                InstallationSpec::from_json(&spec_json(mode)).unwrap(),
                TestStore::default(),
                ManualClock::new(TimestampMs::new(10)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), gate),
            )
            .map(|_| ())
            .map_err(|err| err.code())
        };
        assert_eq!(fresh(HookMode::Send, None), Err("SEND_GATE_REQUIRED"));
        assert_eq!(
            fresh(HookMode::Absent, Some(Box::new(DenySecretGate))),
            Err("SEND_GATE_UNDECLARED")
        );
        assert_eq!(fresh(HookMode::Absent, None), Ok(()));
        assert_eq!(fresh(HookMode::Send, gate_for(HookMode::Send)), Ok(()));
    }

    struct Recording(Rc<RefCell<Vec<SendInput>>>);

    impl SendGate for Recording {
        fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
            self.0.borrow_mut().push(input.clone());
            Ok(SendVerdict::Allow)
        }
    }

    #[test]
    fn a_draft_and_a_message_to_one_seat_give_the_hook_the_same_case_and_seat() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut eng = Engine::new(
            InstallationSpec::from_json(&spec_json(HookMode::Send)).unwrap(),
            TestStore::default(),
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (
                Box::new(NoEvaluators),
                Some(Box::new(Recording(Rc::clone(&seen)))),
            ),
        )
        .unwrap();
        let c1 = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let w1 = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let rung = (
            LabelKey::new("rung").unwrap(),
            LabelValue::new("cheap").unwrap(),
        );
        let l1 = eng
            .bind_seat_with_labels(
                RoleName::new("lead").unwrap(),
                SeatBinding::All,
                SeatLabels::from([rung]),
            )
            .unwrap()
            .seat_id;
        eng.send_message(note(c1.clone(), w1, "hello")).unwrap();
        let shape = (SchemaName::new("ans").unwrap(), None);
        let draft = eng
            .draft_send_input(&c1, &l1, shape, String::from("{}"))
            .unwrap();
        assert_eq!(eng.decide_draft(&draft).unwrap(), SendVerdict::Allow);
        let seen = seen.borrow();
        let (message, drafted) = (&seen[0], &seen[1]);
        assert!(matches!(message.subject, SendSubject::Message { .. }));
        assert!(matches!(drafted.subject, SendSubject::Draft { .. }));
        assert_eq!(
            (&drafted.case, &drafted.seat, &drafted.to_role),
            (&message.case, &message.seat, &message.to_role)
        );
        let labels = BTreeMap::from([(String::from("rung"), String::from("cheap"))]);
        assert_eq!(message.seat.labels, labels);
    }

    struct Fixture {
        eng: Engine<TestStore, ManualClock>,
        c1: CaseId,
        w1: SeatId,
        l1: SeatId,
    }

    fn setup(mode: HookMode) -> Fixture {
        let spec = InstallationSpec::from_json(&spec_json(mode)).unwrap();
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), gate_for(mode)),
        )
        .unwrap();
        let c1 = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("p").unwrap(),
                parent: None,
                for_role: None,
                scope: Some(NonEmptyString::new("alpha").unwrap()),
                data: DataMap::new(),
            })
            .unwrap()
            .case_id;
        let w1 = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let l1 = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        Fixture { eng, c1, w1, l1 }
    }

    fn note(case_id: CaseId, seat_id: SeatId, text: &str) -> SendMessageRequest {
        SendMessageRequest {
            case_id,
            seat_id,
            to_role: RoleName::new("lead").unwrap(),
            message_kind: MessageKindName::new("note").unwrap(),
            payload: BTreeMap::from([(String::from("text"), ExactJson::String(text.to_owned()))]),
        }
    }

    #[test]
    fn no_hook_delivers_and_late_seat_bound_receives_open_cases_only() {
        let Fixture {
            mut eng,
            c1,
            w1,
            l1,
        } = setup(HookMode::Absent);
        let sent = eng.send_message(note(c1.clone(), w1, "hello")).unwrap();
        assert_eq!(sent.len(), 2);
        assert!(matches!(sent[1].fact(), Fact::MessageDelivered(d) if d.seat_id() == &l1));
        assert!(
            !sent
                .iter()
                .any(|e| matches!(e.fact(), Fact::ExtensionObserved(_)))
        );
        let late = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap();
        assert_eq!(late.entries.len(), 2);
        assert!(
            matches!(late.entries[1].fact(), Fact::MessageDelivered(d) if d.seat_id() == &late.seat_id)
        );
        replay_from_store(eng.store(), eng.validators()).unwrap();
        let mut dropped = TestStore {
            artifacts: eng.store().artifacts.clone(),
            entries: eng.store().entries.clone(),
        };
        dropped.entries.pop();
        assert!(matches!(
            replay_from_store(&dropped, eng.validators()),
            Err(ReplayError::IncompleteBatchPendingDelivery { .. })
        ));
        eng.admit_answer(
            &c1,
            &l1,
            State,
            &BTreeMap::from([(String::from("ok"), ExactJson::Bool(true))]),
        )
        .and_then(|admitted| eng.submit_answer(&l1, admitted))
        .unwrap();
        let after_close = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap();
        assert_eq!(after_close.entries.len(), 1);
        replay_from_store(eng.store(), eng.validators()).unwrap();
    }

    #[test]
    fn hook_allow_deny_and_replay_tamper_checks() {
        let Fixture {
            mut eng,
            c1,
            w1,
            l1,
        } = setup(HookMode::Send);
        let denied = eng
            .send_message(note(c1.clone(), w1.clone(), "top secret"))
            .unwrap();
        assert_eq!(denied.len(), 3);
        assert!(matches!(denied[1].fact(), Fact::ExtensionObserved(_)));
        assert!(
            matches!(denied[2].fact(), Fact::MessageWithheld { seat_id, reason, .. } if seat_id == &l1 && reason.as_str() == "contains secret")
        );
        let allowed = eng.send_message(note(c1, w1, "public update")).unwrap();
        assert!(matches!(allowed[2].fact(), Fact::MessageDelivered(_)));
        replay_from_store(eng.store(), eng.validators()).unwrap();

        let mut dropped = TestStore {
            artifacts: eng.store().artifacts.clone(),
            entries: eng.store().entries.clone(),
        };
        dropped.entries.pop();
        assert!(matches!(
            replay_from_store(&dropped, eng.validators()),
            Err(ReplayError::IncompleteBatchPendingDelivery { .. })
        ));

        let mut missing_obs = TestStore {
            artifacts: eng.store().artifacts.clone(),
            entries: eng.store().entries.clone(),
        };
        let last = missing_obs.entries.pop().unwrap();
        missing_obs.entries.pop();
        missing_obs.entries.push(last);
        assert!(matches!(
            replay_from_store(&missing_obs, eng.validators()),
            Err(ReplayError::InvalidDelivery { .. })
        ));
    }

    fn copy_store(store: &TestStore) -> TestStore {
        TestStore {
            artifacts: store.artifacts.clone(),
            entries: store.entries.clone(),
        }
    }

    #[test]
    fn a_no_hook_trail_that_loses_its_only_delivery_fact_is_refused() {
        let Fixture {
            mut eng, c1, w1, ..
        } = setup(HookMode::Absent);
        let sent = eng.send_message(note(c1, w1, "first update")).unwrap();
        assert!(matches!(
            sent.last().unwrap().fact(),
            Fact::MessageDelivered(_)
        ));
        replay_from_store(eng.store(), eng.validators()).unwrap();
        let mut dropped = copy_store(eng.store());
        dropped.entries.pop();
        assert!(matches!(
            replay_from_store(&dropped, eng.validators()),
            Err(ReplayError::IncompleteBatchPendingDelivery { .. })
        ));
    }

    #[test]
    fn a_hooked_case_opened_without_delivery_tracking_is_refused() {
        let Fixture { eng, .. } = setup(HookMode::Send);
        let mut untracked = copy_store(eng.store());
        let opened = &mut untracked.entries[0];
        assert_eq!(opened.kind, "case-opened");
        let ExactJson::Object(payload) = &mut opened.payload else {
            panic!("case-opened payload is an object");
        };
        assert_eq!(
            payload.remove("tracks_delivery"),
            Some(ExactJson::Bool(true))
        );
        assert!(matches!(
            replay_from_store(&untracked, eng.validators()),
            Err(ReplayError::InvalidDelivery { .. })
        ));
    }

    #[test]
    fn send_origin_without_tracks_delivery_is_refused() {
        let Fixture { eng, .. } = setup(HookMode::Absent);
        let mut store = copy_store(eng.store());
        let ExactJson::Object(opened) = &mut store.entries[0].payload else {
            panic!("case-opened payload is an object");
        };
        assert_eq!(opened.get("send_origin"), Some(&ExactJson::Bool(true)));
        opened.remove("tracks_delivery");
        let Err(ReplayError::InvalidDelivery { reason, .. }) =
            replay_from_store(&store, eng.validators())
        else {
            panic!("send_origin needs tracks_delivery");
        };
        assert_eq!(reason, "send_origin requires tracks_delivery");
    }
}
