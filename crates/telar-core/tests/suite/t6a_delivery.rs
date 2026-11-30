#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::TrailStore;
    use telar_core::world::TimestampMs;

    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::ReadScope;
    use telar_core::case::{
        DebtSubject::State, Engine, OpenCaseRequest, ReplayError, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::SchemaName;
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, LabelKey, LabelValue, MessageKindName,
        NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey, SeatLabels};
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
            r#"{{"format":"telar.spec/1","name":"deliv","governedBy":"ops",{hook}"schemas":{{"d":{{"kind":"struct","fields":{{"project":{{"schema":{{"kind":"string","nonEmpty":true}},"optional":true}}}}}},"m":{{"kind":"struct","fields":{{"text":{{"schema":{{"kind":"string","nonEmpty":true}}}}}}}},"ans":{{"kind":"struct","fields":{{"ok":{{"schema":{{"kind":"boolean"}}}}}}}}}},"classes":{{"ops":{{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}}}},"roles":{{"lead":{{"view":"all","seatLabels":{{"rung":["cheap","strong"]}}}},"worker":{{"view":"all"}}}},"checks":{{}},"actions":{{}},"messages":{{"note":{{"payload":"m","template":"Note: {{{{text}}}}","ack":{{"kind":"none"}}}}}},"root":"p","protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{{"name":"finish","from":"open","to":"done","needs":[{{"kind":"answer","roles":["lead"],"shape":"ans"}}],"then":[]}}]}}}},"roster":{{"seating":{{}},"bindings":{{"lead":{{"by":"all"}},"worker":{{"by":"all"}}}},"caps":{{}},"grants":{{}}}}}}"#
        )
    }

    struct DenySecretGate;

    impl SendGate for DenySecretGate {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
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
                MemoryTrailStore::default(),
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
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            self.0.borrow_mut().push(input.clone());
            Ok(SendVerdict::Allow)
        }
    }

    #[test]
    fn a_draft_and_a_message_to_one_seat_give_the_hook_the_same_case_and_seat() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut eng = Engine::new(
            InstallationSpec::from_json(&spec_json(HookMode::Send)).unwrap(),
            MemoryTrailStore::default(),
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
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let rung = (
            LabelKey::new("rung").unwrap(),
            LabelValue::new("cheap").unwrap(),
        );
        let l1 = eng
            .bind_seat_with_labels(
                RoleName::new("lead").unwrap(),
                SeatKey::All,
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
        eng: Engine<MemoryTrailStore, ManualClock>,
        c1: CaseId,
        w1: SeatId,
        l1: SeatId,
    }

    fn setup(mode: HookMode) -> Fixture {
        let spec = InstallationSpec::from_json(&spec_json(mode)).unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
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
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let l1 = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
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
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        assert_eq!(late.entries.len(), 2);
        assert!(
            matches!(late.entries[1].fact(), Fact::MessageDelivered(d) if d.seat_id() == &late.seat_id)
        );
        replay_from_store(eng.store(), eng.validators()).unwrap();
        let artifacts = eng.store().read_spec_artifacts().unwrap();
        let mut entries = eng.store().read_all().unwrap();
        entries.pop();
        let dropped = MemoryTrailStore::from_parts(artifacts, entries);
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
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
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

        let artifacts = eng.store().read_spec_artifacts().unwrap();
        let mut entries = eng.store().read_all().unwrap();
        entries.pop();
        let dropped = MemoryTrailStore::from_parts(artifacts.clone(), entries);
        assert!(matches!(
            replay_from_store(&dropped, eng.validators()),
            Err(ReplayError::IncompleteBatchPendingDelivery { .. })
        ));

        let mut entries = eng.store().read_all().unwrap();
        let last = entries.pop().unwrap();
        entries.pop();
        entries.push(last);
        let missing_obs = MemoryTrailStore::from_parts(artifacts, entries);
        assert!(matches!(
            replay_from_store(&missing_obs, eng.validators()),
            Err(ReplayError::InvalidDelivery { .. })
        ));
    }

    fn copy_store(store: &MemoryTrailStore) -> MemoryTrailStore {
        MemoryTrailStore::from_parts(
            store.read_spec_artifacts().unwrap(),
            store.read_all().unwrap(),
        )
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
        let dropped = copy_store(eng.store());
        let artifacts = dropped.read_spec_artifacts().unwrap();
        let mut entries = dropped.read_all().unwrap();
        entries.pop();
        let dropped = MemoryTrailStore::from_parts(artifacts, entries);
        assert!(matches!(
            replay_from_store(&dropped, eng.validators()),
            Err(ReplayError::IncompleteBatchPendingDelivery { .. })
        ));
    }

    #[test]
    fn a_hooked_case_opened_without_delivery_tracking_is_refused() {
        let Fixture { eng, .. } = setup(HookMode::Send);
        let untracked = copy_store(eng.store());
        let mut entries = untracked.read_all().unwrap();
        let opened = &mut entries[0];
        assert_eq!(opened.kind, "case-opened");
        let ExactJson::Object(payload) = &mut opened.payload else {
            panic!("case-opened payload is an object");
        };
        for marker in ["tracks_delivery", "send_origin", "blind_case_bound"] {
            assert_eq!(payload.remove(marker), Some(ExactJson::Bool(true)));
        }
        let untracked =
            MemoryTrailStore::from_parts(untracked.read_spec_artifacts().unwrap(), entries);
        assert!(matches!(
            replay_from_store(&untracked, eng.validators()),
            Err(ReplayError::InvalidDelivery { .. })
        ));
    }

    #[test]
    fn send_origin_without_tracks_delivery_is_refused() {
        let Fixture { eng, .. } = setup(HookMode::Absent);
        let store = copy_store(eng.store());
        let mut entries = store.read_all().unwrap();
        let ExactJson::Object(opened) = &mut entries[0].payload else {
            panic!("case-opened payload is an object");
        };
        assert_eq!(opened.get("send_origin"), Some(&ExactJson::Bool(true)));
        opened.remove("tracks_delivery");
        let store = MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries);
        let Err(ReplayError::UnwrittenOpenMarkers { markers, .. }) =
            replay_from_store(&store, eng.validators())
        else {
            panic!("send_origin needs tracks_delivery");
        };
        assert_eq!(markers, "{send_origin, blind_case_bound}");
    }
}

#[cfg(test)]
mod origin {
    use crate::fixture::fixture_store;
    use telar_core::trail::MemoryTrailStore;

    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::ReadScope;
    use telar_core::case::{
        DebtSubject::State, Engine, SendMessageRequest, replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, MessageKindName, NamespacedName,
        NonEmptyString, ProtocolName, RoleBinding, RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, InputDigest, StoredEntry, TrailStore};
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendOrigin,
        SendSubject, SendVerdict, TimestampMs,
    };

    type Seen = Rc<RefCell<Vec<SendInput>>>;

    struct BriefPolicy(Seen);

    impl SendGate for BriefPolicy {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            self.0.borrow_mut().push(input.clone());
            let direct = matches!(
                input.subject,
                SendSubject::Message {
                    origin: Some(SendOrigin::Seat { .. }),
                    ..
                }
            );
            if direct && input.to_role.as_str() == "user" {
                let reason = NonEmptyString::new("a Brief must come from brief-clear");
                let reason = reason.map_err(|err| GateError::Failed {
                    message: err.to_string(),
                })?;
                return Ok(SendVerdict::Deny { reason });
            }
            Ok(SendVerdict::Allow)
        }
    }

    struct World {
        eng: Engine<MemoryTrailStore, ManualClock>,
        seen: Seen,
        case: CaseId,
        sender: SeatId,
    }

    fn role(name: &str) -> RoleName {
        RoleName::new(name).unwrap()
    }

    fn world(spec: &str, (protocol, sender): (&str, &str)) -> World {
        let seen = Seen::default();
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (
                Box::new(NoEvaluators),
                Some(Box::new(BriefPolicy(Rc::clone(&seen)))),
            ),
        )
        .unwrap();
        let protocol = ProtocolName::new(protocol).unwrap();
        let case = eng.open_case(&protocol, DataMap::new()).unwrap().case_id;
        let sender = eng.bind_seat(role(sender), SeatKey::All);
        let sender = sender.unwrap().seat_id;
        World {
            eng,
            seen,
            case,
            sender,
        }
    }

    fn origin_world() -> World {
        world(
            include_str!("../fixtures/t6a-origin.spec.json"),
            ("p", "lead"),
        )
    }

    impl World {
        fn send(&mut self, (kind, to): (&str, &str)) -> Vec<Entry> {
            let text = ExactJson::String(String::from("direct"));
            let req = SendMessageRequest {
                case_id: self.case.clone(),
                seat_id: self.sender.clone(),
                to_role: role(to),
                message_kind: MessageKindName::new(kind).unwrap(),
                payload: BTreeMap::from([(String::from("text"), text)]),
            };
            self.eng.send_message(req).unwrap()
        }

        fn brief_clear(&mut self) -> Vec<Entry> {
            let ok = BTreeMap::from([(String::from("ok"), ExactJson::Bool(true))]);
            let admitted = self.eng.admit_answer(&self.case, &self.sender, State, &ok);
            self.eng
                .submit_answer(&self.sender, admitted.unwrap())
                .unwrap()
        }

        fn bind(&mut self, name: &str) -> Vec<Entry> {
            let bound = self.eng.bind_seat(role(name), SeatKey::All);
            bound.unwrap().entries
        }

        fn subjects(&self) -> Vec<Value> {
            let seen = self.seen.borrow();
            seen.iter()
                .map(|i| i.to_hook_args()["subject"].clone())
                .collect()
        }
    }

    fn recorded(batch: &[Entry]) -> String {
        let id = batch
            .iter()
            .find(|e| matches!(e.fact(), Fact::MessageRecorded { .. }));
        id.unwrap().id().as_str().to_owned()
    }

    fn deliveries(batch: &[Entry]) -> Vec<(&'static str, String)> {
        let outcome = |e: &Entry| {
            if let Fact::MessageDelivered(d) = e.fact() {
                return Some(("delivered", d.message().as_str().to_owned()));
            }
            let Fact::MessageWithheld { message, .. } = e.fact() else {
                return None;
            };
            Some(("withheld", message.as_str().to_owned()))
        };
        batch.iter().filter_map(outcome).collect()
    }

    fn step_subject(message: &str) -> Value {
        json!({"_tag": "Message", "message": message, "messageKind": "ask-brief",
            "origin": {"_tag": "Step", "step": "brief-clear"}})
    }

    fn seat_subject(message: &str, seat: &SeatId) -> Value {
        json!({"_tag": "Message", "message": message, "messageKind": "ask-brief",
            "origin": {"_tag": "Seat", "seat": seat.as_str(), "role": "lead"}})
    }

    #[test]
    fn hook_sees_step_origin_for_emitted_message() {
        let mut w = origin_world();
        w.bind("user");
        let batch = w.brief_clear();
        let message = recorded(&batch);
        assert_eq!(w.subjects(), [step_subject(&message)]);
        assert_eq!(deliveries(&batch), [("delivered", message)]);
    }

    #[test]
    fn hook_sees_sending_seat_for_direct_message() {
        let mut w = origin_world();
        w.bind("user");
        let batch = w.send(("ask-brief", "user"));
        let message = recorded(&batch);
        assert_eq!(w.subjects(), [seat_subject(&message, &w.sender)]);
    }

    #[test]
    fn hook_denying_direct_sends_withholds_and_replays() {
        let mut w = origin_world();
        w.bind("user");
        let direct = w.send(("ask-brief", "user"));
        let emitted = w.brief_clear();
        assert_eq!(deliveries(&direct), [("withheld", recorded(&direct))]);
        assert_eq!(deliveries(&emitted), [("delivered", recorded(&emitted))]);
        replay_from_store(w.eng.store(), w.eng.validators()).unwrap();
    }

    #[test]
    fn late_bound_seat_gets_original_origins() {
        let mut w = origin_world();
        let direct = recorded(&w.send(("ask-brief", "user")));
        let emitted = recorded(&w.brief_clear());
        assert!(w.seen.borrow().is_empty());
        let bound = w.bind("user");
        assert_eq!(
            w.subjects(),
            [seat_subject(&direct, &w.sender), step_subject(&emitted)]
        );
        assert_eq!(
            deliveries(&bound),
            [("withheld", direct), ("delivered", emitted)]
        );
        replay_from_store(w.eng.store(), w.eng.validators()).unwrap();
    }

    fn reopen(
        store: MemoryTrailStore,
        seen: &Seen,
    ) -> Result<Engine<MemoryTrailStore, ManualClock>, String> {
        let seen = Rc::clone(seen);
        let gate = move |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(BriefPolicy(seen));
            Ok(Some(gate))
        };
        let clock = ManualClock::new(TimestampMs::new(5000));
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn pre_origin_trail_replays_and_appends_on_old_args() {
        let raw = include_str!("../fixtures/t6a-pre-origin-delivery-trail.json");
        replay_from_store(&fixture_store(raw), &ValidatorRegistry::new()).unwrap();
        let seen = Seen::default();
        let mut w = World {
            eng: reopen(fixture_store(raw), &seen)
                .unwrap()
                .with_role_bindings(BTreeMap::from([(role("user"), RoleBinding::All)])),
            seen,
            case: CaseId::new("c-000001").unwrap(),
            sender: SeatId::new("s-000001").unwrap(),
        };
        let caught_up = w.bind("user");
        let direct = w.send(("ask-brief", "user"));
        let old = |message: &str| json!({"_tag": "Message", "message": message, "messageKind": "ask-brief"});
        let id = recorded(&direct);
        let expected = [old("f-000003"), old("f-000006"), old(&id), old(&id)];
        assert_eq!(w.subjects(), expected);
        let both = [("delivered", "f-000003"), ("delivered", "f-000006")];
        assert_eq!(deliveries(&caught_up), both.map(|(o, m)| (o, m.to_owned())));
        assert_eq!(
            deliveries(&direct),
            [("delivered", id.clone()), ("delivered", id)]
        );
        let protocol = ProtocolName::new("p").unwrap();
        let opened = w.eng.open_case(&protocol, DataMap::new()).unwrap();
        let Fact::CaseOpened { send_origin, .. } = opened.entries[0].fact() else {
            panic!("an open records case-opened");
        };
        assert!(send_origin);
        w.case = opened.case_id;
        let fresh = recorded(&w.send(("ask-brief", "user")));
        let seat = seat_subject(&fresh, &w.sender);
        assert_eq!(w.subjects()[4..], [seat.clone(), seat]);
        replay_from_store(w.eng.store(), w.eng.validators()).unwrap();
    }

    fn payload(entry: &mut StoredEntry) -> &mut BTreeMap<String, ExactJson> {
        let ExactJson::Object(payload) = &mut entry.payload else {
            panic!("a fact payload is an object");
        };
        payload
    }

    fn without_origin(store: &MemoryTrailStore, seen: &Seen, hook: usize) -> MemoryTrailStore {
        let mut input = seen.borrow()[hook].clone();
        let SendSubject::Message { origin, .. } = &mut input.subject else {
            panic!("a message delivery");
        };
        assert!(origin.take().is_some());
        let digest = InputDigest::from_hook_args(&input.to_hook_args()).unwrap();
        let artifacts = store.read_spec_artifacts().unwrap();
        let mut entries = store.read_all().unwrap();
        let mut hooks = entries
            .iter_mut()
            .filter(|e| e.kind == "extension-observed");
        let obs = payload(hooks.nth(hook).unwrap());
        let digest = parse_exact_json(&json!(digest.as_str()).to_string()).unwrap();
        obs.insert(String::from("input_digest"), digest);
        MemoryTrailStore::from_parts(artifacts, entries)
    }

    fn assert_digest_refused<T>(result: Result<T, String>) {
        let Err(reason) = result else {
            panic!("a digest without the origin must fail replay");
        };
        assert!(reason.contains("digest differs"), "{reason}");
    }

    fn replayed(store: &MemoryTrailStore) -> Result<(), String> {
        let none = &ValidatorRegistry::new();
        let world = replay_from_store_with(store, none, &mut NoEvaluators);
        world.map(drop).map_err(|err| err.to_string())
    }

    #[test]
    fn observation_digest_without_origin_fails_replay() {
        let mut w = origin_world();
        w.bind("user");
        w.send(("ask-brief", "user"));
        assert_digest_refused(replayed(&without_origin(w.eng.store(), &w.seen, 0)));

        let spec = include_str!("../fixtures/t9a-origin-miss.spec.json");
        let mut w = world(spec, ("work", "writer"));
        w.bind("lead");
        w.send(("late", "lead"));
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let batch = w.eng.advance_clock().unwrap();
        assert!(matches!(batch[1].fact(), Fact::AckMissed { .. }));
        let tampered = without_origin(w.eng.store(), &w.seen, 1);
        assert_digest_refused(replayed(&tampered));
        assert_digest_refused(reopen(tampered, &Seen::default()));
    }
}
