#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::case::{Engine, OpenCaseRequest, ReadScope};
    use telar_core::protocol::{
        DataMap, InstallationSpec, NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict, TimestampMs,
    };
    use telar_std::host::{parse_runner_report, record_report};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"acme","hooks":{"send":"acme.send"},
      "schemas":{"d":{"kind":"struct","fields":{}},"note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},
      "classes":{"ops":{"authorizedRoles":["worker"],"requires":[],"admitsImpossible":false}},
      "roles":{"worker":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"work",
      "protocols":{"work":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],
        "steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"note"}],"then":[]}]}},
      "roster":{"seating":{},"bindings":{"worker":{"by":"all"}},"caps":{},"grants":{}}}"#;

    struct DenyWord;

    impl SendGate for DenyWord {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            if !input.rendered.contains("secret") {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("no secrets").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    fn world() -> (Engine<MemoryTrailStore, ManualClock>, SeatId) {
        world_of(SPEC)
    }

    fn world_of(spec: &str) -> (Engine<MemoryTrailStore, ManualClock>, SeatId) {
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), Some(Box::new(DenyWord))),
        )
        .unwrap();
        eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new("work").unwrap(),
            parent: None,
            for_role: None,
            scope: None,
            data: DataMap::new(),
        })
        .unwrap();
        let seat = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap();
        (eng, seat.seat_id)
    }

    fn open_debts(eng: &Engine<MemoryTrailStore, ManualClock>, seat: &SeatId) -> usize {
        eng.seat_debts(seat).len()
    }

    fn relay_refused(eng: &Engine<MemoryTrailStore, ManualClock>, seat: &SeatId) -> String {
        let key = NonEmptyString::new("relayRefused").unwrap();
        let held = eng.seats().get(seat).unwrap().holder().get(&key).cloned();
        held.map_or_else(String::new, |v| v.as_str().to_owned())
    }

    #[test]
    fn a_relayed_answer_passes_the_send_hook_before_it_is_recorded() {
        let (mut eng, seat) = world();
        let report = |text: &str| {
            let raw = json!({"ref": "t-1", "state": "working",
                "answers": [{"case": "c-000001", "payload": {"text": text}}]});
            parse_runner_report(&raw.to_string()).unwrap()
        };
        let denied = record_report(&mut eng, &seat, &report("a secret")).unwrap();
        let codes: Vec<_> = denied.refused.iter().map(|r| r.code).collect();
        assert_eq!(codes, ["SEND_DENIED"]);
        assert!(denied.refused[0].message.contains("no secrets"));
        assert_eq!(open_debts(&eng, &seat), 1);
        assert_eq!(relay_refused(&eng, &seat), "c-000001:SEND_DENIED");

        let landed = record_report(&mut eng, &seat, &report("done")).unwrap();
        assert_eq!(landed.refused.len(), 0);
        assert_eq!(open_debts(&eng, &seat), 0);
        assert_eq!(relay_refused(&eng, &seat), "");
    }

    #[test]
    fn a_report_with_a_bad_answer_or_the_reserved_holder_key_is_refused_whole() {
        for (raw, want) in [
            (
                json!({"ref": "t-1", "state": "idle", "answers": [{"case": "c-000001", "payload": "done"}]}),
                "must be a JSON object",
            ),
            (
                json!({"ref": "t-1", "state": "idle", "answers": [{"case": "", "payload": {}}]}),
                "answers[].case must be a non-empty string",
            ),
            (
                json!({"ref": "t-1", "state": "idle", "holder": {"relayRefused": "x"}}),
                "report.holder.relayRefused is reserved",
            ),
        ] {
            let err = parse_runner_report(&raw.to_string())
                .unwrap_err()
                .to_string();
            assert!(err.contains(want), "{raw}: {err}");
        }
    }

    #[test]
    fn a_repeated_relay_pays_the_next_open_debt_of_the_same_shape() {
        let two_steps = SPEC
            .replace(r#"["open","done"]"#, r#"["open","mid","done"]"#)
            .replace(
                r#"{"name":"finish","from":"open","to":"done""#,
                r#"{"name":"start","from":"open","to":"mid","needs":[{"kind":"answer","roles":["worker"],"shape":"note"}],"then":[]},{"name":"finish","from":"mid","to":"done""#,
            );
        let (mut eng, seat) = world_of(&two_steps);
        let raw = json!({"ref": "t-1", "state": "working",
            "answers": [{"case": "c-000001", "payload": {"text": "done"}}]});
        let report = parse_runner_report(&raw.to_string()).unwrap();
        let relay = |eng: &mut Engine<MemoryTrailStore, ManualClock>| {
            record_report(eng, &seat, &report).unwrap().refused.len()
        };
        assert_eq!((relay(&mut eng), open_debts(&eng, &seat)), (0, 1));
        assert_eq!((relay(&mut eng), open_debts(&eng, &seat)), (0, 0));
        let third = record_report(&mut eng, &seat, &report).unwrap();
        let codes: Vec<_> = third.refused.iter().map(|r| r.code).collect();
        assert_eq!(codes, ["DEBT_NOT_OPEN"]);
    }
}
