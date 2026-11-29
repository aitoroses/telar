#[cfg(test)]
mod tests {
    include!("common/mod.rs");
    use telar_core::world::TimestampMs;

    use telar_core::case::{DebtSubject, Engine, EngineError, SendMessageRequest};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FactId, InstallationSpec, MessageKindName, ProtocolName,
        RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatBinding, SeatId};
    use telar_core::trail::Fact;
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = include_str!("fixtures/t9a-acks.spec.json");
    const PARITY: &str = include_str!("../../../docs/design/examples/std-ack-parity.json");

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn object(value: &ExactJson) -> DataMap {
        value.as_object().cloned().unwrap()
    }

    fn rows(parity: &ExactJson, key: &str) -> Vec<(String, DataMap)> {
        let rows = parity.get(key).and_then(ExactJson::as_array).unwrap();
        rows.iter()
            .map(|row| {
                let name = row.get("name").and_then(ExactJson::as_str).unwrap();
                (name.to_owned(), object(row.get("payload").unwrap()))
            })
            .collect()
    }

    fn world() -> (Eng, CaseId, SeatId, FactId) {
        let spec = InstallationSpec::from_json(SPEC).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let store = MemoryTrailStore::default();
        let validators = ValidatorRegistry::new();
        let mut eng = Engine::new(
            spec,
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let role = |name| RoleName::new(name).unwrap();
        let sender = eng
            .bind_seat(role("chief-of-staff"), SeatBinding::All)
            .unwrap()
            .seat_id;
        let lead = eng
            .bind_seat(role("lead"), SeatBinding::All)
            .unwrap()
            .seat_id;
        let sent = SendMessageRequest {
            case_id: case.clone(),
            seat_id: sender,
            to_role: role("lead"),
            message_kind: MessageKindName::new("ping").unwrap(),
            payload: object(&parse_exact_json(r#"{"text":"hi"}"#).unwrap()),
        };
        let message = eng
            .send_message(sent)
            .unwrap()
            .iter()
            .find(|e| matches!(e.fact(), Fact::MessageRecorded { .. }))
            .map(|e| e.id().clone())
            .unwrap();
        (eng, case, lead, message)
    }

    #[test]
    fn std_ack_parity_runs_through_check_answer_on_the_built_in_schema() {
        let (eng, case, lead, message) = world();
        let parity = parse_exact_json(PARITY).unwrap();
        let admit = |payload: &DataMap| {
            eng.admit_answer(&case, &lead, DebtSubject::Message(message.clone()), payload)
        };
        for (name, payload) in rows(&parity, "valid") {
            assert!(admit(&payload).is_ok(), "{name} should be admitted");
        }
        for (name, payload) in rows(&parity, "invalid") {
            assert!(
                matches!(admit(&payload), Err(EngineError::InvalidAnswerShape { .. })),
                "{name} should be refused as INVALID_ANSWER_SHAPE"
            );
        }
    }
}
