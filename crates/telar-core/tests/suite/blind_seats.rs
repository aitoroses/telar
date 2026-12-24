#[cfg(test)]
mod tests {
    use crate::fixture::fixture_store;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, TrailStore};
    use telar_core::world::TimestampMs;

    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, OpenCaseRequest, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, MessageKindName, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry, ViewPolicy,
    };
    use telar_core::seat::{SeatId, SeatKey, ViewKind};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"blind-seats","schemas":{"str":{"kind":"string","nonEmpty":true},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"d":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["architect"],"requires":[],"admitsImpossible":false}},"roles":{"architect":{"view":"all"},"verifier":{"view":"blind"}},"checks":{},"actions":{},"messages":{"brief":{"payload":"ans","template":"{{text}}","ack":{"kind":"none"}}},"root":"outcome","protocols":{"outcome":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":["reading"],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["architect"],"shape":"ans"}],"then":[]}]},"reading":{"states":["open","asked","done"],"start":"open","final":["done"],"data":"d","children":[],"roleViews":{"architect":{"view":"blind"}},"steps":[{"name":"brief","from":"open","to":"asked","needs":[],"then":[{"kind":"emit-message","messageKind":"brief","payloadMap":{"text":{"$literal":"read"}},"toRole":"architect"}]},{"name":"judge","from":"asked","to":"done","needs":[{"kind":"answer","roles":["architect","verifier"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"architect":{"by":"all"},"verifier":{"by":"ancestor","protocol":"outcome"}},"caps":{},"grants":{}}}"#;

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn engine() -> Eng {
        with_spec(SPEC)
    }

    fn with_spec(raw: &str) -> Eng {
        let spec = StoredInstallationSpec::from_json_str(raw).unwrap();
        Engine::new(
            spec.admit().unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn reopen(store: MemoryTrailStore) -> Eng {
        let clock = ManualClock::new(TimestampMs::new(200));
        let none = |_: Option<&_>| Ok(None);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), none);
        Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins).unwrap()
    }

    fn open(eng: &mut Eng, protocol: &str, parent: Option<&CaseId>) -> CaseId {
        let req = OpenCaseRequest {
            protocol: ProtocolName::new(protocol).unwrap(),
            parent: parent.cloned(),
            for_role: None,
            scope: Some(NonEmptyString::new("alpha").unwrap()),
            data: DataMap::new(),
        };
        eng.open_case_with(req).unwrap().case_id
    }

    fn seat(eng: &mut Eng, role: &str, binding: SeatKey) -> SeatId {
        let role = RoleName::new(role).unwrap();
        eng.bind_seat(role, binding).unwrap().seat_id
    }

    fn text(value: &str) -> DataMap {
        DataMap::from([(String::from("text"), ExactJson::String(value.to_owned()))])
    }

    fn answer(eng: &mut Eng, case: &CaseId, seat: &SeatId) -> Result<Vec<Entry>, EngineError> {
        eng.admit_answer(case, seat, State, &text("ok"))
            .and_then(|admitted| eng.submit_answer(seat, admitted))
    }

    fn brief(case: &CaseId, seat: &SeatId) -> SendMessageRequest {
        SendMessageRequest {
            case_id: case.clone(),
            seat_id: seat.clone(),
            to_role: RoleName::new("architect").unwrap(),
            message_kind: MessageKindName::new("brief").unwrap(),
            payload: text("direct"),
        }
    }

    fn not_eligible(res: Result<Vec<Entry>, EngineError>) {
        assert_eq!(res.unwrap_err().code(), "SEAT_NOT_ELIGIBLE");
    }

    fn owes_on(eng: &Eng, seat: &SeatId, case: &CaseId) -> bool {
        eng.seat_debts(seat).iter().any(|d| d.case_id() == case)
    }

    fn delivered_to(eng: &Eng, seat: &SeatId) -> Vec<String> {
        let to_seat = ExactJson::String(seat.as_str().to_owned());
        let entries = eng.store().read_all().unwrap().into_iter();
        let delivered = entries.filter(|e| {
            let ExactJson::Object(payload) = &e.payload else {
                return false;
            };
            e.kind == "message-delivered" && payload.get("seat_id") == Some(&to_seat)
        });
        delivered.filter_map(|e| e.case_id).collect()
    }

    fn visible(eng: &Eng, seat: &SeatId) -> Vec<CaseId> {
        let view = eng.seat_view(seat).unwrap();
        view.visible_cases().iter().cloned().collect()
    }

    fn agrees_on_replay(eng: &Eng) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
        for seat in eng.seats().keys() {
            assert_eq!(replayed.seat_debts(seat), eng.seat_debts(seat));
            assert_eq!(replayed.seat_view(seat), eng.seat_view(seat).as_ref());
            assert_eq!(replayed.seat_brief(seat), eng.seat_brief(seat).as_ref());
        }
    }

    fn reply_spec() -> serde_json::Value {
        use serde_json::json;
        let mut spec: serde_json::Value = serde_json::from_str(SPEC).unwrap();
        let string = json!({"schema":{"kind":"ref","schema":"str"}});
        spec["schemas"]["reply"] = json!({"kind":"struct","fields":{
            "recipient":string, "request":string, "result":string, "private":string
        }});
        spec["protocols"]["reading"]["data"] = json!("ans");
        spec["protocols"]["reading"]["children"] = json!(["reply"]);
        spec["protocols"]["reply"] = json!({
            "states":["open","done"],"start":"open","final":["done"],"data":"reply","children":[],
            "steps":[{"name":"send","from":"open","to":"done","needs":[
                {"kind":"answer","roles":["architect"],"shape":"ans"}
            ],"then":[]}]
        });
        spec["roles"]["verifier"]["brief"] = json!({"reading":{"childReply":{
            "protocol":"reply","state":"done","parentField":"text","childField":"request",
            "recipientField":"recipient","field":"result"
        }}});
        spec
    }

    fn open_reply(eng: &mut Eng, reading: &CaseId, recipient: &SeatId, key: &str) -> CaseId {
        let data = [
            ("recipient", recipient.as_str()),
            ("request", key),
            ("result", "accepted"),
            ("private", "omitted"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), ExactJson::String(v.to_owned())))
        .collect();
        eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new("reply").unwrap(),
            parent: Some(reading.clone()),
            for_role: None,
            scope: None,
            data,
        })
        .unwrap()
        .case_id
    }

    #[test]
    fn child_reply_is_scoped_to_one_closed_match_and_its_recipient() {
        let mut eng = with_spec(&reply_spec().to_string());
        let parent = open(&mut eng, "outcome", None);
        let reading = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("reading").unwrap(),
                parent: Some(parent.clone()),
                for_role: None,
                scope: None,
                data: text("current"),
            })
            .unwrap()
            .case_id;
        let bound = SeatKey::Case {
            case_id: reading.clone(),
        };
        let reader = seat(&mut eng, "verifier", bound.clone());
        let other = seat(&mut eng, "architect", bound);
        let owner = seat(&mut eng, "architect", SeatKey::All);
        let reply = |eng: &Eng| eng.seat_brief(&reader).unwrap().child_reply;
        for id in [
            open_reply(&mut eng, &reading, &reader, "old"),
            open_reply(&mut eng, &reading, &other, "current"),
        ] {
            answer(&mut eng, &id, &owner).unwrap();
        }
        let id = open_reply(&mut eng, &reading, &reader, "current");
        assert_eq!(reply(&eng), None);
        answer(&mut eng, &id, &owner).unwrap();
        assert_eq!(reply(&eng), Some(ExactJson::String("accepted".into())));
        assert_eq!(eng.seat_brief(&other).unwrap().child_reply, None);
        assert_eq!(visible(&eng, &reader), [parent, reading.clone()]);
        agrees_on_replay(&eng);
        let duplicate = open_reply(&mut eng, &reading, &reader, "current");
        answer(&mut eng, &duplicate, &owner).unwrap();
        assert_eq!(reply(&eng), None);
    }

    #[test]
    fn invalid_child_reply_references_fail_admission() {
        let mut duplicate = reply_spec();
        duplicate["schemas"]["ans"]["fields"]["childReply"] =
            duplicate["schemas"]["ans"]["fields"]["text"].clone();
        duplicate["roles"]["verifier"]["brief"]["reading"]["fields"] =
            serde_json::json!(["childReply"]);
        let stored = StoredInstallationSpec::from_json_str(&duplicate.to_string()).unwrap();
        assert!(stored.admit().is_err());
        for (key, value) in [
            ("protocol", "outcome"),
            ("state", "open"),
            ("parentField", "missing"),
            ("childField", "missing"),
            ("recipientField", "missing"),
            ("field", "missing"),
        ] {
            let mut spec = reply_spec();
            spec["roles"]["verifier"]["brief"]["reading"]["childReply"][key] = value.into();
            let stored = StoredInstallationSpec::from_json_str(&spec.to_string()).unwrap();
            assert!(stored.admit().is_err(), "{key}");
        }
    }

    #[test]
    fn effective_role_view_takes_the_protocol_override_before_the_role_default() {
        let spec = StoredInstallationSpec::from_json_str(SPEC).unwrap();
        let admitted = spec.admit().unwrap();
        let view = |protocol: &str, role: &str| {
            let (protocol, role) = (
                ProtocolName::new(protocol).unwrap(),
                RoleName::new(role).unwrap(),
            );
            admitted
                .cases()
                .effective_role_view(&protocol, &role)
                .map(ViewPolicy::kind)
        };
        assert_eq!(view("reading", "architect"), Some(ViewKind::Blind));
        assert_eq!(view("outcome", "architect"), Some(ViewKind::All));
        assert_eq!(view("reading", "verifier"), Some(ViewKind::Blind));
        assert_eq!(view("reading", "nobody"), None);
    }

    #[test]
    fn all_seat_is_not_eligible_on_blind_override() {
        let mut eng = engine();
        let architect = seat(&mut eng, "architect", SeatKey::All);
        let outcome = open(&mut eng, "outcome", None);
        let reading = open(&mut eng, "reading", Some(&outcome));
        not_eligible(answer(&mut eng, &reading, &architect));
        not_eligible(eng.send_message(brief(&reading, &architect)));
        assert!(!owes_on(&eng, &architect, &reading));
        assert!(!owes_on(&eng, &architect, &outcome));
        let ended_first = answer(&mut eng, &outcome, &architect).unwrap_err();
        assert_eq!(ended_first.code(), "OPEN_CHILDREN_REMAIN");
        assert_eq!(delivered_to(&eng, &architect), Vec::<String>::new());
        assert_eq!(visible(&eng, &architect), [outcome, reading]);
        agrees_on_replay(&eng);
    }

    #[test]
    fn keyed_seat_is_not_eligible_on_blind_case() {
        let mut eng = engine();
        let outcome = open(&mut eng, "outcome", None);
        let under = SeatKey::Ancestor {
            protocol: ProtocolName::new("outcome").unwrap(),
            case_id: outcome.clone(),
        };
        let verifier = seat(&mut eng, "verifier", under);
        let reading = open(&mut eng, "reading", Some(&outcome));
        not_eligible(answer(&mut eng, &reading, &verifier));
        assert_eq!(eng.seat_debts(&verifier), []);
        assert_eq!(visible(&eng, &verifier), []);
        agrees_on_replay(&eng);
    }

    #[test]
    fn case_seat_on_blind_case_sees_own_and_parent_and_answers() {
        let mut eng = engine();
        let outcome = open(&mut eng, "outcome", None);
        let reading = open(&mut eng, "reading", Some(&outcome));
        let sibling = open(&mut eng, "reading", Some(&outcome));
        let bound = SeatKey::Case {
            case_id: reading.clone(),
        };
        let reader = seat(&mut eng, "architect", bound);
        assert_eq!(visible(&eng, &reader), [outcome, reading.clone()]);
        assert_eq!(delivered_to(&eng, &reader), [reading.as_str()]);
        assert!(owes_on(&eng, &reader, &reading));
        not_eligible(answer(&mut eng, &sibling, &reader));
        eng.send_message(brief(&reading, &reader)).unwrap();
        answer(&mut eng, &reading, &reader).unwrap();
        assert_eq!(eng.snapshot(&reading).unwrap().state().as_str(), "done");
        agrees_on_replay(&eng);
    }

    #[test]
    fn pre_blind_rule_trail_replays_and_appends() {
        let raw = include_str!("../fixtures/pre-blind-rule-trail.json");
        replay_from_store(&fixture_store(raw), &ValidatorRegistry::new()).unwrap();
        let mut eng = reopen(fixture_store(raw));
        let architect = SeatId::new("s-000001").unwrap();
        let (outcome, old) = (
            CaseId::new("c-000001").unwrap(),
            CaseId::new("c-000003").unwrap(),
        );
        let done = eng.snapshot(&CaseId::new("c-000002").unwrap()).unwrap();
        assert_eq!(done.state().as_str(), "done");
        assert!(owes_on(&eng, &architect, &old));
        let new = open(&mut eng, "reading", Some(&outcome));
        not_eligible(answer(&mut eng, &new, &architect));
        assert!(!owes_on(&eng, &architect, &new));
        answer(&mut eng, &old, &architect).unwrap();
        agrees_on_replay(&eng);
        reopen(eng.store().clone());
    }
}
