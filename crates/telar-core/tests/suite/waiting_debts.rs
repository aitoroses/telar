#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, OpenCaseRequest, OpenDebt, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, ProtocolName, RoleName,
        ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, ManualClock, NoEvaluators, TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn answer(roles: &[&str], shape: &str, variants: &[&str]) -> Value {
        if variants.is_empty() {
            json!({"kind": "answer", "roles": roles, "shape": shape})
        } else {
            json!({"kind": "answer", "roles": roles, "shape": shape, "variants": variants})
        }
    }

    fn waiting_spec() -> InstallationSpec {
        let empty = json!({"kind": "struct", "fields": {}});
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let lead_vars = json!({
            "Go": empty, "Escalate": empty, "Merge": empty, "Close": empty,
            "CloseDespiteRegression": empty
        });
        let raw = json!({
            "format": "telar.spec/1", "name": "waiting-debts",            "schemas": {
                "empty": empty,
                "out-data": {"kind": "struct", "fields": {"head": text}},
                "head-args": {"kind": "struct", "fields": {"head": text}},
                "note": {"kind": "struct", "fields": {"text": text}},
                "lead-ans": {"kind": "union", "tag": "_tag", "variants": lead_vars},
                "conv-ans": {"kind": "union", "tag": "_tag", "variants": {"Order": empty, "CloseRequest": empty}},
                "reopen-req": {"kind": "struct", "fields": {"reason": text}}
            },
            "classes": {
                "go": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false},
                "decide-as-user": {"authorizedRoles": ["user", "cos"], "requires": [], "admitsImpossible": false}
            },
            "roles": {
                "user": {"view": "all"},
                "cos": {"view": "all"},
                "lead": {"view": "all"}
            },
            "checks": {"ci.green": {"input": "head-args"}},
            "actions": {},
            "messages": {
                "poke": {"payload": "note", "template": "{{text}}", "ack": {"kind": "none"}},
                "ask-read": {"payload": "note", "template": "{{text}}", "ack": {"kind": "read", "within": 10, "onMiss": [{"kind": "redeliver"}]}},
                "ask-ans": {"payload": "note", "template": "{{text}}", "ack": {"kind": "answer", "shape": "empty", "within": 10, "onMiss": [{"kind": "redeliver"}]}}
            },
            "root": "conv",
            "protocols": {
                "conv": conv_protocol(),
                "solo-conv": solo_conv_protocol(),
                "outcome": outcome_protocol(),
                "msg-case": msg_case_protocol(),
                "ack-case": ack_case_protocol()
            },
            "roster": {"seating": {}, "bindings": {"user": {"by": "all"}, "cos": {"by": "all"}, "lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn conv_protocol() -> Value {
        let bound = json!({"max": 5, "onLimit": "cos"});
        json!({
            "states": ["talking", "closing", "closed"], "start": "talking", "final": ["closed"],
            "data": "empty", "children": ["outcome"],
            "steps": [
                {"name": "order", "from": "talking", "to": "talking", "bound": bound,
                 "needs": [answer(&["cos"], "conv-ans", &["Order"])],
                 "then": [{"kind": "open-child", "protocol": "outcome", "forRole": "lead", "dataMap": {"head": {"$literal": "h1"}}}]},
                {"name": "begin-close", "from": "talking", "to": "closing", "needs": [answer(&["user", "cos"], "conv-ans", &["CloseRequest"])], "then": []},
                {"name": "reopen-close", "from": "closing", "to": "talking", "bound": bound,
                 "needs": [answer(&["user", "cos"], "reopen-req", &[])], "then": []},
                {"name": "finish", "from": "closing", "to": "closed", "needs": [{"kind": "children", "condition": "ended", "allowEmpty": true}], "then": []}
            ]
        })
    }

    fn solo_conv_protocol() -> Value {
        let bound = json!({"max": 5, "onLimit": "cos"});
        json!({
            "states": ["talking", "closing", "closed"], "start": "talking", "final": ["closed"],
            "data": "empty", "children": ["outcome"],
            "steps": [
                {"name": "order", "from": "talking", "to": "talking", "bound": bound,
                 "needs": [answer(&["cos"], "conv-ans", &["Order"])],
                 "then": [{"kind": "open-child", "protocol": "outcome", "forRole": "lead", "dataMap": {"head": {"$literal": "h1"}}}]},
                {"name": "begin-close", "from": "talking", "to": "closing", "needs": [answer(&["cos"], "conv-ans", &["CloseRequest"])], "then": []},
                {"name": "reopen-close", "from": "closing", "to": "talking", "bound": bound,
                 "needs": [answer(&["cos"], "reopen-req", &[])], "then": []},
                {"name": "finish", "from": "closing", "to": "closed", "needs": [{"kind": "children", "condition": "ended", "allowEmpty": true}], "then": []}
            ]
        })
    }

    fn outcome_protocol() -> Value {
        let ci =
            json!({"kind": "check", "check": "ci.green", "args": {"head": {"$field": "head"}}});
        json!({
            "states": ["shaped", "merging", "closing", "closed"], "start": "shaped", "final": ["closed"],
            "data": "out-data", "children": [],
            "steps": [
                {"name": "go", "from": "shaped", "to": "merging", "needs": [answer(&["lead"], "lead-ans", &["Go"]), {"kind": "authorization", "class": "go"}], "then": []},
                {"name": "escalate-shaped", "from": "shaped", "to": "shaped", "bound": {"max": 1, "onLimit": "lead"}, "needs": [answer(&["lead"], "lead-ans", &["Escalate"])], "then": []},
                {"name": "merge", "from": "merging", "to": "closing", "needs": [answer(&["lead"], "lead-ans", &["Merge"]), ci], "then": []},
                {"name": "escalate-merging", "from": "merging", "to": "merging", "bound": {"max": 1, "onLimit": "lead"}, "needs": [answer(&["lead"], "lead-ans", &["Escalate"])], "then": []},
                {"name": "close", "from": "closing", "to": "closed", "needs": [answer(&["lead"], "lead-ans", &["Close"])], "then": []},
                {"name": "close-despite-regression", "from": "closing", "to": "closed", "needs": [answer(&["user", "cos", "lead"], "lead-ans", &["CloseDespiteRegression"]), {"kind": "authorization", "class": "decide-as-user"}], "then": []}
            ]
        })
    }

    fn msg_case_protocol() -> Value {
        json!({
            "states": ["open", "done"], "start": "open", "final": ["done"],
            "data": "empty", "children": [],
            "steps": [
                {"name": "end", "from": "open", "to": "done", "needs": [answer(&["lead"], "lead-ans", &["Close"])], "then": []},
                {"name": "poke-done", "from": "open", "to": "done", "needs": [{"kind": "message", "messageKind": "poke", "fromRoles": ["cos"]}], "then": []}
            ]
        })
    }

    fn ack_case_protocol() -> Value {
        let emit_read = json!({"kind": "emit-message", "messageKind": "ask-read", "toRole": "user", "payloadMap": {"text": {"$literal": "read this"}}});
        let emit_ans = json!({"kind": "emit-message", "messageKind": "ask-ans", "toRole": "lead", "payloadMap": {"text": {"$literal": "answer this"}}});
        json!({
            "states": ["start", "asked", "done"], "start": "start", "final": ["done"],
            "data": "empty", "children": [],
            "steps": [
                {"name": "ask", "from": "start", "to": "asked", "needs": [], "then": [emit_read, emit_ans]},
                {"name": "finish", "from": "asked", "to": "done", "needs": [answer(&["lead"], "lead-ans", &["Close"])], "then": []}
            ]
        })
    }

    fn engine() -> Eng {
        let clock = ManualClock::new(TimestampMs::new(100));
        let eval: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        Engine::new(
            waiting_spec(),
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (eval, None),
        )
        .unwrap()
    }

    fn seat(eng: &mut Eng, role: &str) -> SeatId {
        eng.bind_seat(RoleName::new(role).unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn text(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ExactJson::String((*v).to_owned())))
            .collect()
    }

    fn pay(eng: &mut Eng, case: &CaseId, seat: &SeatId, tag: &str) {
        let admitted = eng
            .admit_answer(case, seat, DebtSubject::State, &text(&[("_tag", tag)]))
            .unwrap();
        eng.submit_answer(seat, admitted).unwrap();
    }

    fn replays(eng: &Eng, seats: &[&SeatId]) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        for case in eng.snapshots().keys() {
            assert_eq!(replayed.debts(case), eng.debts(case).as_slice());
        }
        for s in seats {
            assert_eq!(replayed.seat_debts(s), eng.seat_debts(s).as_slice());
        }
    }

    fn state_debt(debts: &[OpenDebt], case: &CaseId, role: &str) -> OpenDebt {
        debts
            .iter()
            .find(|d| {
                d.case_id() == case
                    && d.role().as_str() == role
                    && *d.subject() == DebtSubject::State
            })
            .cloned()
            .unwrap()
    }

    #[test]
    fn a_closing_conversations_reopen_request_is_not_waiting() {
        let mut eng = engine();
        let cos = seat(&mut eng, "cos");
        let user = seat(&mut eng, "user");
        let conv = eng
            .open_case(&ProtocolName::new("conv").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        pay(&mut eng, &conv, &cos, "Order");
        pay(&mut eng, &conv, &cos, "CloseRequest");
        assert_eq!(eng.snapshot(&conv).unwrap().state().as_str(), "closing");
        assert!(!state_debt(&eng.seat_debts(&cos), &conv, "cos").is_waiting());
        assert!(!state_debt(&eng.seat_debts(&user), &conv, "user").is_waiting());
        assert!(!state_debt(&eng.debts(&conv), &conv, "cos").is_waiting());

        let solo = eng
            .open_case(&ProtocolName::new("solo-conv").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        pay(&mut eng, &solo, &cos, "Order");
        pay(&mut eng, &solo, &cos, "CloseRequest");
        assert_eq!(eng.snapshot(&solo).unwrap().state().as_str(), "closing");
        assert!(!state_debt(&eng.seat_debts(&cos), &solo, "cos").is_waiting());
        assert!(!state_debt(&eng.debts(&solo), &solo, "cos").is_waiting());
        replays(&eng, &[&cos, &user]);
    }

    #[test]
    fn a_leads_go_on_a_shaped_outcome_is_waiting() {
        let mut eng = engine();
        let outcome = eng
            .open_case(
                &ProtocolName::new("outcome").unwrap(),
                text(&[("head", "h1")]),
            )
            .unwrap()
            .case_id;
        let unseated = state_debt(&eng.debts(&outcome), &outcome, "lead");
        assert!(unseated.is_waiting());
        assert_eq!(
            unseated.variants(),
            Some(&["Escalate".to_owned(), "Go".to_owned()][..])
        );
        let lead = seat(&mut eng, "lead");
        let seated = state_debt(&eng.seat_debts(&lead), &outcome, "lead");
        assert!(seated.is_waiting());
        replays(&eng, &[&lead]);
    }

    #[test]
    fn a_debt_blocked_only_by_a_pending_check_is_not_waiting_until_passed() {
        let mut eng = engine();
        let lead = seat(&mut eng, "lead");
        let outcome = eng
            .open_case(
                &ProtocolName::new("outcome").unwrap(),
                text(&[("head", "h1")]),
            )
            .unwrap()
            .case_id;
        pay(&mut eng, &outcome, &lead, "Go");
        assert_eq!(eng.snapshot(&outcome).unwrap().state().as_str(), "merging");
        assert!(!state_debt(&eng.seat_debts(&lead), &outcome, "lead").is_waiting());

        let check = CheckId::new("ci.green").unwrap();
        let args = text(&[("head", "h1")]);
        eng.observe_check(&check, &args, CheckOutcome::Failed, None)
            .unwrap();
        assert!(!state_debt(&eng.seat_debts(&lead), &outcome, "lead").is_waiting());

        eng.observe_check(&check, &args, CheckOutcome::Passed, None)
            .unwrap();
        let debt = state_debt(&eng.seat_debts(&lead), &outcome, "lead");
        assert!(debt.is_waiting());
        assert_eq!(
            debt.variants(),
            Some(&["Escalate".to_owned(), "Merge".to_owned()][..])
        );
        replays(&eng, &[&lead]);
    }

    #[test]
    fn two_mover_closing_and_message_states_wait_on_each_role_that_can_move_them() {
        let mut eng = engine();
        let lead = seat(&mut eng, "lead");
        let outcome = eng
            .open_case(
                &ProtocolName::new("outcome").unwrap(),
                text(&[("head", "h1")]),
            )
            .unwrap()
            .case_id;
        pay(&mut eng, &outcome, &lead, "Go");
        eng.observe_check(
            &CheckId::new("ci.green").unwrap(),
            &text(&[("head", "h1")]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        pay(&mut eng, &outcome, &lead, "Merge");
        assert_eq!(eng.snapshot(&outcome).unwrap().state().as_str(), "closing");
        assert!(state_debt(&eng.seat_debts(&lead), &outcome, "lead").is_waiting());
        assert!(state_debt(&eng.debts(&outcome), &outcome, "user").is_waiting());
        assert!(state_debt(&eng.debts(&outcome), &outcome, "cos").is_waiting());

        let msg_case = eng
            .open_case(&ProtocolName::new("msg-case").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        assert!(state_debt(&eng.seat_debts(&lead), &msg_case, "lead").is_waiting());
        replays(&eng, &[&lead]);
    }

    #[test]
    fn another_roles_receipt_deadline_blocks_waiting_while_own_ack_debt_waits() {
        let mut eng = engine();
        let lead = seat(&mut eng, "lead");
        let user = seat(&mut eng, "user");
        let case = eng
            .open_case(&ProtocolName::new("ack-case").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        assert!(!state_debt(&eng.seat_debts(&lead), &case, "lead").is_waiting());
        let ack_debt = eng
            .seat_debts(&lead)
            .into_iter()
            .find(|d| matches!(d.subject(), DebtSubject::Message(_)))
            .unwrap();
        assert!(ack_debt.is_waiting());
        let read_msg = eng.seat_messages(&user)[0].message.clone();
        eng.record_read(&case, &user, &read_msg).unwrap();
        assert!(state_debt(&eng.seat_debts(&lead), &case, "lead").is_waiting());
        replays(&eng, &[&lead, &user]);
    }

    #[test]
    fn a_pending_bound_resolution_waits_on_its_owner_despite_a_pending_check() {
        let mut eng = engine();
        let lead = seat(&mut eng, "lead");
        let outcome = eng
            .open_case(
                &ProtocolName::new("outcome").unwrap(),
                text(&[("head", "h1")]),
            )
            .unwrap()
            .case_id;
        pay(&mut eng, &outcome, &lead, "Go");
        pay(&mut eng, &outcome, &lead, "Escalate");
        let admitted = eng
            .admit_answer(
                &outcome,
                &lead,
                DebtSubject::State,
                &text(&[("_tag", "Escalate")]),
            )
            .unwrap();
        let err = eng.submit_answer(&lead, admitted).unwrap_err();
        assert_eq!(err.code(), "BOUND_REACHED");
        let bound_debt = state_debt(&eng.seat_debts(&lead), &outcome, "lead");
        assert!(bound_debt.shape().is_bound_resolution());
        assert!(bound_debt.is_waiting());
        replays(&eng, &[&lead]);
    }

    #[test]
    fn a_child_that_cannot_move_the_parent_does_not_clear_waiting() {
        let mut eng = engine();
        let cos = seat(&mut eng, "cos");
        let solo = eng
            .open_case(&ProtocolName::new("solo-conv").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        pay(&mut eng, &solo, &cos, "Order");
        assert_eq!(eng.snapshot(&solo).unwrap().state().as_str(), "talking");
        assert!(state_debt(&eng.seat_debts(&cos), &solo, "cos").is_waiting());
        replays(&eng, &[&cos]);
    }

    #[test]
    fn a_request_with_parent_works_for_open_child_check() {
        let mut eng = engine();
        let cos = seat(&mut eng, "cos");
        let solo = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("solo-conv").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: DataMap::new(),
            })
            .unwrap()
            .case_id;
        assert!(state_debt(&eng.seat_debts(&cos), &solo, "cos").is_waiting());
        replays(&eng, &[&cos]);
    }

    #[derive(Debug)]
    struct EqEval;

    impl CheckEvaluator for EqEval {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            Ok(if args.get("left") == args.get("right") {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    fn anyof_wait_spec() -> InstallationSpec {
        let bypass = json!({"kind": "check", "check": "cmp.eq", "args": {"left": {"$field": "mode"}, "right": {"$literal": "bypass"}}});
        let raw = json!({
            "format": "telar.spec/1", "name": "anyof-wait",
            "schemas": {
                "cmp": {"kind": "struct", "fields": {
                    "left": {"schema": {"kind": "string", "nonEmpty": true}},
                    "right": {"schema": {"kind": "string", "nonEmpty": true}}
                }},
                "p-data": {"kind": "struct", "fields": {
                    "mode": {"schema": {"kind": "string", "nonEmpty": true}},
                    "after": {"schema": {"kind": "array", "item": {"kind": "string", "brand": "CaseRef"}}}
                }},
                "empty": {"kind": "struct", "fields": {}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {"cmp.eq": {"input": "cmp", "evaluator": "telar.std/compare/1"}},
            "actions": {}, "messages": {}, "root": "parent",
            "protocols": {
                "parent": {
                    "states": ["open", "ready", "next", "done"], "start": "open", "final": ["done"],
                    "data": "p-data", "children": ["kid"],
                    "steps": [
                        {"name": "spawn", "from": "open", "to": "ready", "needs": [],
                         "then": [{"kind": "open-child", "protocol": "kid", "forRole": "lead", "dataMap": {}}]},
                        {"name": "advance", "from": "ready", "to": "next",
                         "needs": [
                             answer(&["lead"], "empty", &[]),
                             {"kind": "any", "of": [{"kind": "children", "condition": "ended", "allowEmpty": false}, bypass]},
                             {"kind": "any", "of": [{"kind": "cases-ended", "field": "after"}, bypass]}
                         ], "then": []},
                        {"name": "finish", "from": "next", "to": "done",
                         "needs": [{"kind": "children", "condition": "ended", "allowEmpty": true}], "then": []}
                    ]
                },
                "kid": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "done", "needs": [answer(&["lead"], "empty", &[])], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    #[test]
    fn satisfied_std_branch_in_anyof_short_circuits_open_case_and_child_wait() {
        let mut eng = Engine::new(
            anyof_wait_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(EqEval), None),
        )
        .unwrap();
        let kid = eng
            .open_case(&ProtocolName::new("kid").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let mk_data = |mode: &str| {
            DataMap::from([
                ("mode".to_owned(), ExactJson::String(mode.to_owned())),
                (
                    "after".to_owned(),
                    ExactJson::Array(vec![ExactJson::String(kid.as_str().to_owned())]),
                ),
            ])
        };
        let parent = ProtocolName::new("parent").unwrap();
        let bypass = eng.open_case(&parent, mk_data("bypass")).unwrap().case_id;
        assert!(state_debt(&eng.debts(&bypass), &bypass, "lead").is_waiting());

        let blocked = eng.open_case(&parent, mk_data("wait")).unwrap().case_id;
        assert!(!state_debt(&eng.debts(&blocked), &blocked, "lead").is_waiting());
    }

    #[test]
    fn an_optional_step_is_answerable_but_never_owed() {
        let empty = json!({"kind": "struct", "fields": {}});
        let raw = json!({
            "format": "telar.spec/1", "name": "optional-debts",
            "schemas": {"empty": empty, "ans": {"kind": "union", "tag": "_tag", "variants": {"Build": empty, "Stop": empty}}},
            "classes": {}, "roles": {"lead": {"view": "all"}}, "checks": {}, "actions": {}, "messages": {},
            "root": "work",
            "protocols": {"work": {
                "states": ["open", "built", "stopped"], "start": "open", "final": ["built", "stopped"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "build", "from": "open", "to": "built", "needs": [answer(&["lead"], "ans", &["Build"])], "then": []},
                    {"name": "stop", "from": "open", "to": "stopped", "needs": [answer(&["lead"], "ans", &["Stop"])], "then": [], "optional": true}
                ]
            }},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        let eval: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let mut eng = Engine::new(
            InstallationSpec::from_json(&raw.to_string()).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (eval, None),
        )
        .unwrap();
        let lead = seat(&mut eng, "lead");
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let variants = |d: &OpenDebt| {
            (
                d.variants().unwrap().to_vec(),
                d.is_optional(),
                d.is_waiting(),
            )
        };
        let owed: Vec<_> = eng.seat_debts(&lead).iter().map(variants).collect();
        assert_eq!(owed, [(vec![String::from("Build")], false, true)]);
        let answerable: Vec<_> = eng.seat_answerable(&lead).iter().map(variants).collect();
        assert_eq!(
            answerable,
            [
                (vec![String::from("Build")], false, true),
                (vec![String::from("Stop")], true, false)
            ]
        );
        replays(&eng, &[&lead]);
        pay(&mut eng, &case, &lead, "Stop");
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "stopped");
    }
}
