#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{
        DebtSubject::State, Engine, OpenCaseRequest, ReadScope, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, MessageKindName, NonEmptyString,
        ProtocolName, RoleName, StateName, ValidatorRegistry,
    };
    use telar_core::seat::{Principal, SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, Fact};
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict, TimestampMs,
    };

    type Seen = Rc<RefCell<Vec<(Option<StateName>, bool)>>>;

    struct NeedsBriefed {
        seen: Seen,
        elsewhere: CaseId,
    }

    impl SendGate for NeedsBriefed {
        fn decide(
            &mut self,
            input: &SendInput,
            read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            let state = read.case(&input.case.id).map(|doc| doc.state);
            let hidden = read.case(&self.elsewhere).is_none();
            self.seen.borrow_mut().push((state.clone(), hidden));
            if state.is_some_and(|state| state.as_str() == "briefed") {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("the case is not briefed");
            let reason = reason.map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    struct World {
        eng: Engine<MemoryTrailStore, ManualClock>,
        seen: Seen,
        case: CaseId,
        lead: SeatId,
    }

    fn open(eng: &mut Engine<MemoryTrailStore, ManualClock>) -> CaseId {
        let req = OpenCaseRequest {
            protocol: ProtocolName::new("p").unwrap(),
            parent: None,
            for_role: None,
            scope: None,
            data: DataMap::new(),
        };
        eng.open_case_with(req).unwrap().case_id
    }

    fn world() -> World {
        let spec = include_str!("../fixtures/t6a-origin.spec.json")
            .replace(r#""user":{"view":"all"}"#, r#""user":{"view":"lineage"}"#)
            .replace(r#""user":{"by":"all"}"#, r#""user":{"by":"case"}"#);
        let seen = Seen::default();
        let mut eng = Engine::new(
            InstallationSpec::from_json(&spec).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (
                Box::new(NoEvaluators),
                Some(Box::new(NeedsBriefed {
                    seen: Rc::clone(&seen),
                    elsewhere: CaseId::new("c-000002").unwrap(),
                })),
            ),
        )
        .unwrap();
        let case = open(&mut eng);
        assert_eq!(open(&mut eng).as_str(), "c-000002");
        let user = SeatKey::Case {
            case_id: case.clone(),
        };
        eng.bind_seat(RoleName::new("user").unwrap(), user).unwrap();
        let lead = eng.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All);
        World {
            eng,
            seen,
            case,
            lead: lead.unwrap().seat_id,
        }
    }

    impl World {
        fn direct_to_user(&self) -> SendMessageRequest {
            let text = ExactJson::String(String::from("direct"));
            SendMessageRequest {
                case_id: self.case.clone(),
                seat_id: self.lead.clone(),
                to_role: RoleName::new("user").unwrap(),
                message_kind: MessageKindName::new("ask-brief").unwrap(),
                payload: BTreeMap::from([(String::from("text"), text)]),
            }
        }
    }

    fn outcomes(batch: &[Entry]) -> Vec<&'static str> {
        let outcome = |entry: &Entry| {
            if matches!(entry.fact(), Fact::MessageDelivered(_)) {
                return Some("delivered");
            }
            matches!(entry.fact(), Fact::MessageWithheld { .. }).then_some("withheld")
        };
        batch.iter().filter_map(outcome).collect()
    }

    fn state(name: &str) -> StateName {
        StateName::new(name).unwrap()
    }

    #[test]
    fn the_hook_reads_the_state_the_answer_just_moved_and_the_view_of_the_recipient() {
        let mut w = world();
        let withheld = w.eng.send_message(w.direct_to_user()).unwrap();
        assert_eq!(outcomes(&withheld), ["withheld"]);
        assert_eq!(*w.seen.borrow(), [(Some(state("open")), true)]);

        let ok = BTreeMap::from([(String::from("ok"), ExactJson::Bool(true))]);
        let admitted = w.eng.admit_answer(&w.case, &w.lead, State, &ok).unwrap();
        let batch = w.eng.submit_answer(&w.lead, admitted).unwrap();

        assert_eq!(outcomes(&batch), ["delivered"]);
        assert_eq!(w.seen.borrow()[1], (Some(state("briefed")), true));
        let committed = w.eng.read_scope(&Principal::Installation);
        assert_eq!(committed.case(&w.case).unwrap().state.as_str(), "briefed");
        replay_from_store(w.eng.store(), w.eng.validators()).unwrap();
    }
}
