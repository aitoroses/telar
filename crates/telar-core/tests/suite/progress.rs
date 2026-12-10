#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, CaseProgress, CheckOutcome, DebtSubject, Engine, MissingNeed,
        SendMessageRequest, replay_from_store, seat_is_actionable,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, FieldName, InstallationSpec, MessageKindName, NonEmptyString,
        ProtocolName, RoleName, SlotLimit, SlotName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{MemoryTrailStore, WaitTarget};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn schemas_json() -> Value {
        json!({
            "str": {"kind": "string", "nonEmpty": true},
            "case-ref": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"},
            "empty": {"kind": "struct", "fields": {}},
            "ci-in": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
            "note": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
            "work-data": {"kind": "struct", "fields": {
                "title": {"schema": {"kind": "ref", "schema": "str"}},
                "after": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}}, "optional": true}
            }},
            "act": {"kind": "union", "tag": "_tag", "variants": {
                "ToCheck": {"kind": "struct", "fields": {}},
                "ToCases": {"kind": "struct", "fields": {"after": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}}}}},
                "ToBound": {"kind": "struct", "fields": {}},
                "ToSlot": {"kind": "struct", "fields": {}},
                "Poke": {"kind": "struct", "fields": {}},
                "Finish": {"kind": "struct", "fields": {}}
            }}
        })
    }

    fn spec_json() -> Value {
        let w = |t: &str| json!({"kind": "answer", "roles": ["worker"], "shape": "act", "variants": [t]});
        let l =
            |t: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "act", "variants": [t]});
        json!({
            "format": "telar.spec/1", "name": "progress-test", "schemas": schemas_json(),
            "classes": {"ops": {"authorizedRoles": ["lead", "worker"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {"ci.green": {"input": "ci-in"}}, "actions": {},
            "messages": {"ping": {"payload": "note", "template": "{{text}}", "ack": {"kind": "none"}}},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "checking", "waiting-cases", "bounded", "queued", "building", "done"],
                    "start": "open", "final": ["done"], "data": "work-data", "children": [],
                    "slots": {"build": ["building"]},
                    "bounds": {"pokes": {"max": 1, "onLimit": "lead"}},
                    "steps": [
                        {"name": "to-check", "from": "open", "to": "checking", "needs": [w("ToCheck")], "then": []},
                        {"name": "to-cases", "from": "open", "to": "waiting-cases", "needs": [w("ToCases")],
                            "then": [{"kind": "record-data", "mode": "set", "targetField": "after", "fromAnswerField": "after"}]},
                        {"name": "to-bound", "from": "open", "to": "bounded", "needs": [w("ToBound")], "then": []},
                        {"name": "to-slot", "from": "open", "to": "queued", "needs": [w("ToSlot")], "then": []},
                        {"name": "check-pass", "from": "checking", "to": "done",
                            "needs": [{"kind": "check", "check": "ci.green", "args": {"title": {"$field": "title"}}}], "then": []},
                        {"name": "cases-pass", "from": "waiting-cases", "to": "done",
                            "needs": [{"kind": "cases-ended", "field": "after"}], "then": []},
                        {"name": "poke", "from": "bounded", "to": "bounded", "bound": {"ref": "pokes"}, "needs": [w("Poke")], "then": []},
                        {"name": "finish-bound", "from": "bounded", "to": "done", "bound": {"ref": "pokes"}, "needs": [l("Finish")], "then": []},
                        {"name": "enter-build", "from": "queued", "to": "building", "needs": [{"kind": "slot", "slot": "build"}], "then": []},
                        {"name": "finish", "from": "building", "to": "done", "needs": [l("Finish")], "then": []}
                    ]
                }
            },
            "roster": {
                "seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}},
                "caps": {}, "grants": {}, "slots": {"build": 1}
            }
        })
    }

    fn data_map(v: &Value) -> DataMap {
        parse_exact_json(&v.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn new_engine() -> Eng {
        let spec = InstallationSpec::from_json(&spec_json().to_string()).unwrap();
        let store = MemoryTrailStore::new();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        Engine::new(
            spec,
            store,
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn open_work(engine: &mut Eng, title: &str) -> CaseId {
        let proto = ProtocolName::new("work").unwrap();
        engine
            .open_case(&proto, data_map(&json!({"title": title})))
            .unwrap()
            .case_id
    }

    fn bind_all(engine: &mut Eng, role: &str) -> SeatId {
        engine
            .bind_seat(RoleName::new(role).unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn answer(engine: &mut Eng, seat: &SeatId, case_id: &CaseId, payload: &Value) {
        let admitted = engine
            .admit_answer(case_id, seat, DebtSubject::State, &data_map(payload))
            .unwrap();
        engine.submit_answer(seat, admitted).unwrap();
    }

    #[test]
    fn progress_waiting_debt_is_actionable() {
        let mut engine = new_engine();
        let cid = open_work(&mut engine, "alpha");
        let progress = engine.case_progress(&cid).unwrap();
        let CaseProgress::Actionable {
            roles,
            debts,
            unread_messages,
            since_ms,
        } = progress
        else {
            panic!("expected Actionable");
        };
        assert!(roles.contains(&RoleName::new("worker").unwrap()));
        assert_ne!(debts, []);
        assert_eq!(unread_messages, []);
        assert_eq!(since_ms, TimestampMs::new(1_000));
    }

    #[test]
    fn progress_unread_delivered_message_is_actionable() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let lead = bind_all(&mut engine, "lead");
        let cid = open_work(&mut engine, "msg-case");
        answer(&mut engine, &worker, &cid, &json!({"_tag": "ToCheck"}));
        assert!(matches!(
            engine.case_progress(&cid),
            Some(CaseProgress::Waiting { .. })
        ));
        engine
            .send_message(SendMessageRequest {
                case_id: cid.clone(),
                seat_id: lead,
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new("ping").unwrap(),
                payload: data_map(&json!({"text": "hello"})),
            })
            .unwrap();
        let CaseProgress::Actionable {
            roles,
            debts,
            unread_messages,
            ..
        } = engine.case_progress(&cid).unwrap()
        else {
            panic!("expected Actionable on unread message");
        };
        assert!(roles.contains(&RoleName::new("worker").unwrap()));
        assert_eq!(debts, []);
        assert_eq!(unread_messages.len(), 1);
        assert!(unread_messages[0].unread_seats.contains(&worker));
    }

    #[test]
    fn progress_active_wait_and_cases_ended_name_missing_case() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let target = open_work(&mut engine, "blocker");
        let c_wait = open_work(&mut engine, "explicit-wait");
        engine
            .record_wait(
                &c_wait,
                &worker,
                vec![WaitTarget::Case {
                    case_id: target.clone(),
                }],
                Some(NonEmptyString::new("waiting on blocker").unwrap()),
            )
            .unwrap();
        let CaseProgress::Waiting {
            missing: MissingNeed::CaseWait { targets, reason },
            ..
        } = engine.case_progress(&c_wait).unwrap()
        else {
            panic!("expected CaseWait");
        };
        assert_eq!(
            targets,
            vec![WaitTarget::Case {
                case_id: target.clone()
            }]
        );
        assert_eq!(
            reason.as_ref().map(NonEmptyString::as_str),
            Some("waiting on blocker")
        );

        let c_ended = open_work(&mut engine, "cases-ended");
        answer(
            &mut engine,
            &worker,
            &c_ended,
            &json!({"_tag": "ToCases", "after": [target.as_str()]}),
        );
        let CaseProgress::Waiting {
            missing: MissingNeed::CasesEnded { field, pending },
            ..
        } = engine.case_progress(&c_ended).unwrap()
        else {
            panic!("expected CasesEnded");
        };
        assert_eq!(field, FieldName::new("after").unwrap());
        assert_eq!(pending, vec![target]);
    }

    #[test]
    fn progress_unmet_check_names_the_check() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let cid = open_work(&mut engine, "check-case");
        engine.clock_mut().set(TimestampMs::new(2_500));
        answer(&mut engine, &worker, &cid, &json!({"_tag": "ToCheck"}));
        let CaseProgress::Waiting {
            missing:
                MissingNeed::Check {
                    check,
                    expect,
                    failed,
                },
            since_ms,
        } = engine.case_progress(&cid).unwrap()
        else {
            panic!("expected Check missing need");
        };
        assert_eq!(check, CheckId::new("ci.green").unwrap());
        assert!(expect);
        assert!(!failed);
        assert_eq!(since_ms, TimestampMs::new(2_500));

        engine
            .observe_check(
                &CheckId::new("ci.green").unwrap(),
                &data_map(&json!({"title": "check-case"})),
                CheckOutcome::Failed,
                None,
            )
            .unwrap();
        let CaseProgress::Waiting {
            missing: MissingNeed::Check { failed, .. },
            ..
        } = engine.case_progress(&cid).unwrap()
        else {
            panic!("expected failed Check");
        };
        assert!(failed);
    }

    #[test]
    fn progress_bound_reached_with_no_exit_is_idle() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let lead = bind_all(&mut engine, "lead");
        let cid = open_work(&mut engine, "bound-case");
        answer(&mut engine, &worker, &cid, &json!({"_tag": "ToBound"}));
        answer(&mut engine, &worker, &cid, &json!({"_tag": "Poke"}));
        let admitted = engine
            .admit_answer(
                &cid,
                &worker,
                DebtSubject::State,
                &data_map(&json!({"_tag": "Poke"})),
            )
            .unwrap();
        drop(engine.submit_answer(&worker, admitted));
        answer(
            &mut engine,
            &lead,
            &cid,
            &json!({"_tag": "Hold", "rationale": "keep bound locked"}),
        );
        assert!(matches!(
            engine.case_progress(&cid),
            Some(CaseProgress::Idle { .. })
        ));
    }

    #[test]
    fn closed_case_unread_message_is_not_a_turn_in_progress_or_inbox() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let lead = bind_all(&mut engine, "lead");
        let cid = open_work(&mut engine, "closing-ask");
        answer(&mut engine, &worker, &cid, &json!({"_tag": "ToSlot"}));
        engine
            .send_message(SendMessageRequest {
                case_id: cid.clone(),
                seat_id: lead.clone(),
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new("ping").unwrap(),
                payload: data_map(&json!({"text": "check this"})),
            })
            .unwrap();
        let open_msgs = engine.seat_messages(&worker);
        assert_eq!(open_msgs.len(), 1);
        assert_eq!(open_msgs[0].case_phase, CasePhase::Open);
        assert!(open_msgs[0].is_unread());
        assert!(open_msgs[0].is_open_unread());
        assert!(seat_is_actionable(&engine.seat_debts(&worker), &open_msgs));
        assert!(matches!(
            engine.case_progress(&cid),
            Some(CaseProgress::Actionable { .. })
        ));

        answer(&mut engine, &lead, &cid, &json!({"_tag": "Finish"}));
        let closed_msgs = engine.seat_messages(&worker);
        assert_eq!(closed_msgs.len(), 1);
        assert_eq!(closed_msgs[0].case_phase, CasePhase::Closed);
        assert!(closed_msgs[0].is_unread());
        assert!(!closed_msgs[0].is_open_unread());
        assert!(!seat_is_actionable(
            &engine.seat_debts(&worker),
            &closed_msgs
        ));
        assert_eq!(engine.case_progress(&cid), None);

        let replayed = replay_from_store(engine.store(), engine.validators()).unwrap();
        assert_eq!(replayed.case_progress(&cid), None);
        assert!(!replayed.seat_messages(&worker)[0].is_open_unread());
        assert!(replayed.seat_messages(&worker)[0].is_unread());
    }

    #[test]
    fn progress_slot_full_and_live_replay_agree() {
        let mut engine = new_engine();
        let worker = bind_all(&mut engine, "worker");
        let c1 = open_work(&mut engine, "slot-holder");
        let c2 = open_work(&mut engine, "slot-waiter");
        let c3 = open_work(&mut engine, "check-waiter");
        answer(&mut engine, &worker, &c1, &json!({"_tag": "ToSlot"}));
        answer(&mut engine, &worker, &c2, &json!({"_tag": "ToSlot"}));
        answer(&mut engine, &worker, &c3, &json!({"_tag": "ToCheck"}));
        let CaseProgress::Waiting {
            missing: MissingNeed::Slot { slot, used, limit },
            ..
        } = engine.case_progress(&c2).unwrap()
        else {
            panic!("expected Slot missing need");
        };
        assert_eq!(slot, SlotName::new("build").unwrap());
        assert_eq!(used, 1);
        assert_eq!(limit.map(SlotLimit::get), Some(1));
        let replayed = replay_from_store(engine.store(), engine.validators()).unwrap();
        for cid in [&c1, &c2, &c3] {
            assert_eq!(
                engine.case_progress(cid),
                replayed.case_progress(cid).cloned()
            );
        }
    }
}
