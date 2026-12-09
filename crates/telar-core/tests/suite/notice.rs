#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{
        CaseProgress, DebtSubject, Engine, EngineError, ReadScope, RecordNoticeRequest,
        ReplayError, SeatDelivery, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, MessageKindName, NonEmptyString,
        ProtocolName, RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, MessageOrigin, TrailStore};
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendOrigin, SendSubject,
        SendVerdict, TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Clone, Copy)]
    enum HookMode {
        None,
        Gated,
    }

    fn spec_value(mode: HookMode) -> Value {
        let mut root = json!({
            "format": "telar.spec/1",
            "name": "acme",
            "roles": {
                "worker": { "view": "all" },
                "chief": { "view": "all" }
            },
            "classes": {
                "ops": { "authorizedRoles": ["worker", "chief"], "requires": [], "admitsImpossible": false }
            },
            "schemas": {
                "empty": { "kind": "struct", "fields": {} }
            },
            "checks": {},
            "actions": {},
            "messages": {},
            "protocols": {
                "work": {
                    "data": "empty",
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "empty" }],
                        "then": []
                    }]
                }
            },
            "root": "work",
            "roster": {
                "seating": {},
                "caps": {},
                "bindings": { "chief": { "by": "all" } },
                "grants": {}
            }
        });
        if matches!(mode, HookMode::Gated) {
            root["hooks"] = json!({ "send": "acme.gate" });
        }
        root
    }

    fn build_engine(
        mode: HookMode,
        gate: Option<Box<dyn SendGate>>,
    ) -> (Eng, CaseId, SeatId, SeatId) {
        let spec = InstallationSpec::from_json(&spec_value(mode).to_string()).unwrap();
        let store = MemoryTrailStore::new();
        let clock = ManualClock::new(TimestampMs::new(1_700_000_000_000));
        let mut engine = Engine::new(
            spec,
            store,
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), gate),
        )
        .unwrap();
        let opened = engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        let worker = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: opened.case_id.clone(),
                },
            )
            .unwrap()
            .seat_id;
        let chief = engine
            .bind_seat(RoleName::new("chief").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (engine, opened.case_id, worker, chief)
    }

    fn notice_req(case_id: &CaseId, role: &str) -> RecordNoticeRequest {
        RecordNoticeRequest {
            case_id: case_id.clone(),
            to_role: RoleName::new(role).unwrap(),
            message_kind: MessageKindName::new("stuck-notice").unwrap(),
            payload: BTreeMap::from([(
                String::from("seat"),
                ExactJson::String(String::from("s-000001")),
            )]),
            rendered: String::from("telar stuck notice: case c-000001"),
        }
    }

    #[test]
    fn system_notice_round_trips_codec_and_agrees_between_live_and_replay() {
        let (mut engine, case_id, _worker, chief) = build_engine(HookMode::None, None);
        let entries = engine.record_notice(notice_req(&case_id, "chief")).unwrap();
        let recorded = entries
            .iter()
            .find(|e| matches!(e.fact(), Fact::MessageRecorded { .. }))
            .unwrap();
        assert!(matches!(
            recorded.fact(),
            Fact::MessageRecorded {
                origin: MessageOrigin::System,
                from_role: None,
                ..
            }
        ));
        let stored = engine
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .find(|e| e.kind == "message-recorded")
            .unwrap();
        assert_eq!(
            stored.payload.get("origin").and_then(|o| o.get("kind")),
            Some(&ExactJson::String(String::from("system")))
        );
        let checked: Entry = stored.check().unwrap();
        assert_eq!(checked.fact(), recorded.fact());

        let live_msgs = engine.seat_messages(&chief);
        assert_eq!(live_msgs.len(), 1);
        assert!(live_msgs[0].is_unread());
        let live_prog = engine.case_progress(&case_id).unwrap();
        assert!(matches!(live_prog, CaseProgress::Actionable { .. }));

        let world = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.case_progress(&case_id), Some(&live_prog));

        let msg_id = live_msgs[0].message.clone();
        engine.record_read(&case_id, &chief, &msg_id).unwrap();
        assert!(!engine.seat_messages(&chief)[0].is_unread());
    }

    #[test]
    fn record_notice_refuses_closed_case_and_unknown_role() {
        let (mut engine, case_id, worker, _chief) = build_engine(HookMode::None, None);
        let unknown = engine.record_notice(notice_req(&case_id, "ghost"));
        assert!(matches!(unknown, Err(EngineError::UnknownRole { .. })));

        let admitted = engine
            .admit_answer(&case_id, &worker, DebtSubject::State, &DataMap::new())
            .unwrap();
        engine.submit_answer(&worker, admitted).unwrap();
        let closed = engine.record_notice(notice_req(&case_id, "chief"));
        assert!(matches!(closed, Err(EngineError::CaseNotOpen { .. })));
    }

    #[test]
    fn replay_rejects_tampered_system_notice_with_from_role() {
        let (mut engine, case_id, _worker, _chief) = build_engine(HookMode::None, None);
        engine.record_notice(notice_req(&case_id, "chief")).unwrap();

        let artifacts = engine.store().read_spec_artifacts().unwrap();
        let mut entries = engine.store().read_all().unwrap();
        let target = entries
            .iter_mut()
            .find(|e| e.kind == "message-recorded")
            .unwrap();
        let ExactJson::Object(map) = &mut target.payload else {
            panic!("expected payload object");
        };
        map.insert(
            String::from("from_role"),
            parse_exact_json(r#""worker""#).unwrap(),
        );
        let tampered = MemoryTrailStore::from_parts(artifacts, entries);
        let replayed = replay_from_store(&tampered, &ValidatorRegistry::new());
        assert!(matches!(replayed, Err(ReplayError::InvalidMessage { .. })));
    }

    struct CaptureGate {
        allow: bool,
        seen: Rc<RefCell<Vec<SendInput>>>,
    }

    impl SendGate for CaptureGate {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            self.seen.borrow_mut().push(input.clone());
            if self.allow {
                Ok(SendVerdict::Allow)
            } else {
                let reason = NonEmptyString::new("held").map_err(|err| GateError::Failed {
                    message: err.to_string(),
                })?;
                Ok(SendVerdict::Deny { reason })
            }
        }
    }

    #[test]
    fn system_notice_respects_send_hook_allow_and_deny_with_origin_omitted_on_wire() {
        for allow in [true, false] {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let gate = Box::new(CaptureGate {
                allow,
                seen: Rc::clone(&seen),
            });
            let (mut engine, case_id, _worker, chief) = build_engine(HookMode::Gated, Some(gate));
            engine.record_notice(notice_req(&case_id, "chief")).unwrap();

            let captured = seen.borrow();
            assert_eq!(captured.len(), 1);
            assert!(matches!(
                captured[0].subject,
                SendSubject::Message {
                    origin: Some(SendOrigin::System),
                    ..
                }
            ));
            let wire = captured[0].to_hook_args();
            assert!(wire["subject"].get("origin").is_none(), "{wire}");

            let msgs = engine.seat_messages(&chief);
            assert_eq!(msgs.len(), 1);
            if allow {
                assert!(matches!(msgs[0].delivery, SeatDelivery::Delivered { .. }));
            } else {
                assert!(matches!(msgs[0].delivery, SeatDelivery::Withheld));
            }
            replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        }
    }
}
