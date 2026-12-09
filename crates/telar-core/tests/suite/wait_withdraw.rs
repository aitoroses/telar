#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::fmt::Debug;
    use telar_core::case::{
        ActionOutcome, CaseMove, CasePhase, CheckOutcome, DebtSubject, Engine, EngineError,
        Refusal, ReplayError, SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, MessageKindName, NonEmptyString, ProtocolName,
        RoleName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Entry, Fact, MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore, WaitClearCause,
        WaitTarget,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn schemas_json() -> Value {
        json!({
            "str": {"kind": "string", "nonEmpty": true},
            "case-ref": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"},
            "empty": {"kind": "struct", "fields": {}},
            "note": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
            "ci-in": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
            "work-data": {"kind": "struct", "fields": {
                "title": {"schema": {"kind": "ref", "schema": "str"}},
                "withdrawnBy": {"schema": {"kind": "ref", "schema": "str"}, "optional": true},
                "after": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}}, "optional": true}
            }},
            "work-open": {"kind": "struct", "fields": {
                "title": {"schema": {"kind": "ref", "schema": "str"}}
            }},
            "work-ans": {"kind": "union", "tag": "_tag", "variants": {
                "Build": {"kind": "struct", "fields": {}},
                "Plan": {"kind": "struct", "fields": {"after": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "case-ref"}}}}},
                "Spawn": {"kind": "struct", "fields": {}},
                "Finish": {"kind": "struct", "fields": {}}
            }}
        })
    }

    fn work_protocol_json() -> Value {
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "work-ans", "variants": [tag]});
        let worker = |tag: &str| json!({"kind": "answer", "roles": ["worker"], "shape": "work-ans", "variants": [tag]});
        json!({
            "states": ["open", "built", "done"],
            "start": "open",
            "final": ["done"],
            "data": "work-data",
            "openData": "work-open",
            "children": ["sub"],
            "engineManagedFields": {"after": {"allowFromParentEffect": false}},
            "steps": [
                {"name": "build", "from": "open", "to": "built", "needs": [worker("Build")], "then": []},
                {"name": "plan", "from": "open", "to": "open", "needs": [lead("Plan")], "bound": {"max": 1, "onLimit": "lead"},
                    "then": [{"kind": "record-data", "mode": "set", "targetField": "after", "fromAnswerField": "after"}]},
                {"name": "spawn", "from": "open", "to": "open", "needs": [lead("Spawn")], "bound": {"max": 3, "onLimit": "lead"},
                    "then": [{"kind": "open-child", "protocol": "sub", "forRole": "lead", "dataMap": {"title": {"$field": "title"}}}]},
                {"name": "finish-open", "from": "open", "to": "built", "needs": [lead("Finish"), {"kind": "cases-ended", "field": "after"}], "then": []},
                {"name": "finish-built", "from": "built", "to": "done", "needs": [lead("Finish")], "then": []}
            ],
            "withdraw": {
                "roles": ["lead"],
                "states": ["open"],
                "guide": "finish {{title}} instead of withdrawing",
                "then": [
                    {"kind": "record-data", "mode": "set", "targetField": "withdrawnBy", "value": {"$seat": "id"}},
                    {"kind": "emit-message", "toRole": "worker", "messageKind": "notice", "payloadMap": {"text": {"$cause": "fact"}}},
                    {"kind": "call-action", "action": "cleanup.run", "args": {"title": {"$field": "title"}}}
                ]
            }
        })
    }

    fn base_spec() -> Value {
        let lead_finish = json!({"kind": "answer", "roles": ["lead"], "shape": "work-ans", "variants": ["Finish"]});
        json!({
            "format": "telar.spec/1",
            "name": "wait-withdraw",
            "schemas": schemas_json(),
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {
                "ci.green": {"input": "ci-in"},
                "comp.ok": {"input": "ci-in", "evaluator": "ev.ok"}
            },
            "actions": {"cleanup.run": {"input": "ci-in", "output": "empty"}},
            "messages": {"notice": {"payload": "note", "template": "{{text}}", "ack": {"kind": "none"}}},
            "root": "work",
            "protocols": {
                "work": work_protocol_json(),
                "sub": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "work-open",
                    "children": [],
                    "steps": [
                        {"name": "finish", "from": "open", "to": "done",
                            "needs": [lead_finish, {"kind": "parent", "parentField": "withdrawnBy", "op": "eq", "childField": "title"}],
                            "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn admit(spec: &Value) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        let parse = |v: &Value| parse_exact_json(&v.to_string()).unwrap();
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse(v)))
            .collect()
    }

    fn nes(s: &str) -> NonEmptyString {
        NonEmptyString::new(s).unwrap()
    }

    fn refusal_of<T: Debug>(res: Result<T, EngineError>) -> Refusal {
        res.unwrap_err().to_refusal()
    }

    fn push_forged_batch(
        store: &MemoryTrailStore,
        hash: &str,
        facts: &[(&str, Value)],
    ) -> MemoryTrailStore {
        let mut entries = store.read_all().unwrap();
        let batch_num = u64::try_from(entries.len()).unwrap().saturating_add(1);
        let batch_id = format!("b-{batch_num:06}");
        for (kind, payload) in facts {
            let seq = u64::try_from(entries.len()).unwrap().saturating_add(1);
            let case_id = payload
                .get("case_id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            entries.push(StoredEntry {
                seq: Some(seq),
                batch_id: batch_id.clone(),
                id: format!("f-{seq:06}"),
                at_ms: 200,
                spec_version: hash.to_owned(),
                case_id,
                provenance: StoredProvenance {
                    source: "engine".into(),
                    r#ref: None,
                    method: "test".into(),
                },
                kind: (*kind).to_owned(),
                payload: parse_exact_json(&payload.to_string()).unwrap(),
            });
        }
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    fn push_forged(
        store: &MemoryTrailStore,
        hash: &str,
        kind: &str,
        payload: &Value,
    ) -> MemoryTrailStore {
        push_forged_batch(store, hash, &[(kind, payload.clone())])
    }

    struct World {
        eng: Eng,
        lead: SeatId,
        worker: SeatId,
    }

    impl World {
        fn new() -> Self {
            let mut eng = Engine::new(
                admit(&base_spec()),
                MemoryTrailStore::default(),
                ManualClock::new(TimestampMs::new(100)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), None),
            )
            .unwrap();
            let lead = eng
                .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            let worker = eng
                .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            Self { eng, lead, worker }
        }

        fn open(&mut self, title: &str) -> CaseId {
            let proto = ProtocolName::new("work").unwrap();
            self.eng
                .open_case(&proto, data(&[("title", json!(title))]))
                .unwrap()
                .case_id
        }

        fn spawn_child(&mut self, parent: &CaseId) -> CaseId {
            let before = self.eng.snapshots().len();
            let lead = self.lead.clone();
            self.answer(&lead, parent, &[("_tag", json!("Spawn"))])
                .unwrap();
            let snaps = self.eng.snapshots();
            assert_eq!(snaps.len(), before.saturating_add(1));
            snaps
                .iter()
                .find(|(_, s)| s.parent() == Some(parent))
                .unwrap()
                .0
                .clone()
        }

        fn answer(
            &mut self,
            seat: &SeatId,
            case: &CaseId,
            pairs: &[(&str, Value)],
        ) -> Result<Vec<Entry>, EngineError> {
            let admitted = self
                .eng
                .admit_answer(case, seat, DebtSubject::State, &data(pairs))?;
            self.eng.submit_answer(seat, admitted)
        }

        fn assert_replay_agrees(&self) {
            let replayed = replay_from_store(self.eng.store(), &ValidatorRegistry::new()).unwrap();
            assert_eq!(replayed.cases(), &self.eng.snapshots());
            for cid in self.eng.snapshots().keys() {
                assert_eq!(replayed.active_wait(cid), self.eng.active_wait(cid));
            }
        }
    }

    #[test]
    fn wait_on_cases_clears_when_last_target_settles_and_replays() {
        let mut w = World::new();
        let (c1, c2, c3) = (w.open("first"), w.open("second"), w.open("third"));
        let targets = vec![
            WaitTarget::Case {
                case_id: c1.clone(),
            },
            WaitTarget::Case {
                case_id: c2.clone(),
            },
        ];
        w.eng
            .record_wait(&c3, &w.lead, targets, Some(nes("needs both")))
            .unwrap();
        assert!(w.eng.active_wait(&c3).is_some());
        assert_eq!(w.eng.awaited_cases(&c3).len(), 2);
        assert!(
            w.eng
                .seat_debts(&w.lead)
                .iter()
                .filter(|d| d.case_id() == &c3)
                .all(|d| !d.is_waiting())
        );
        let (lead, worker) = (w.lead.clone(), w.worker.clone());
        w.answer(&worker, &c1, &[("_tag", json!("Build"))]).unwrap();
        w.answer(&lead, &c1, &[("_tag", json!("Finish"))]).unwrap();
        assert!(w.eng.active_wait(&c3).is_some());
        let entries = w.eng.cancel_case(&c2, String::from("dropped")).unwrap();
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                case_id,
                cause: WaitClearCause::Settled,
                ..
            } if case_id == &c3
        )));
        assert!(w.eng.active_wait(&c3).is_none());
        assert!(
            w.eng
                .seat_debts(&w.lead)
                .iter()
                .any(|d| d.case_id() == &c3 && d.is_waiting())
        );
        w.assert_replay_agrees();
    }

    #[test]
    fn wait_rejects_self_two_hop_and_three_hop_cycles() {
        let mut w = World::new();
        let (c1, c2, c3) = (w.open("a"), w.open("b"), w.open("c"));
        let lead = w.lead.clone();
        let wait_on = |eng: &mut Eng, from: &CaseId, to: &CaseId| {
            eng.record_wait(
                from,
                &lead,
                vec![WaitTarget::Case {
                    case_id: to.clone(),
                }],
                None,
            )
        };
        assert_eq!(
            refusal_of(wait_on(&mut w.eng, &c1, &c1)).code(),
            "WAIT_CYCLE"
        );
        wait_on(&mut w.eng, &c1, &c2).unwrap();
        assert_eq!(
            refusal_of(wait_on(&mut w.eng, &c2, &c1)).code(),
            "WAIT_CYCLE"
        );
        wait_on(&mut w.eng, &c2, &c3).unwrap();
        assert_eq!(
            refusal_of(wait_on(&mut w.eng, &c3, &c1)).code(),
            "WAIT_CYCLE"
        );
        w.assert_replay_agrees();
    }

    #[test]
    fn wait_rejects_cycle_through_cases_ended_and_parent() {
        let mut w = World::new();
        let (parent, other) = (w.open("parent"), w.open("other"));
        let child = w.spawn_child(&parent);
        let lead = w.lead.clone();
        let r1 = refusal_of(w.eng.record_wait(
            &parent,
            &lead,
            vec![WaitTarget::Case { case_id: child }],
            None,
        ));
        assert_eq!(r1.code(), "WAIT_CYCLE");
        w.answer(
            &lead,
            &parent,
            &[("_tag", json!("Plan")), ("after", json!([other.as_str()]))],
        )
        .unwrap();
        let r2 = refusal_of(w.eng.record_wait(
            &other,
            &lead,
            vec![WaitTarget::Case { case_id: parent }],
            None,
        ));
        assert_eq!(r2.code(), "WAIT_CYCLE");
        w.assert_replay_agrees();
    }

    #[test]
    fn wait_on_observed_check_populates_awaited_checks_and_clears_on_pass() {
        let mut w = World::new();
        let c1 = w.open("ship");
        let ci = CheckId::new("ci.green").unwrap();
        let comp = CheckId::new("comp.ok").unwrap();
        let args = data(&[("title", json!("ship"))]);
        let check_wait = |check: CheckId, args: DataMap| vec![WaitTarget::Check { check, args }];
        let bad = refusal_of(
            w.eng
                .record_wait(&c1, &w.lead, check_wait(comp, args.clone()), None),
        );
        assert_eq!(bad.code(), "COMPUTED_CHECK_NOT_OBSERVABLE");
        w.eng
            .record_wait(
                &c1,
                &w.lead,
                check_wait(ci.clone(), args.clone()),
                Some(nes("ci")),
            )
            .unwrap();
        assert_eq!(w.eng.awaited_checks().len(), 1);
        assert_eq!(w.eng.awaited_checks()[0].check(), &ci);
        w.eng
            .observe_check(&ci, &args, CheckOutcome::Failed, None)
            .unwrap();
        assert!(w.eng.active_wait(&c1).is_some());
        let entries = w
            .eng
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                cause: WaitClearCause::Settled,
                ..
            }
        )));
        assert!(w.eng.active_wait(&c1).is_none());
        let again = refusal_of(w.eng.record_wait(&c1, &w.lead, check_wait(ci, args), None));
        assert_eq!(again.code(), "INVALID_WAIT");
        w.assert_replay_agrees();
    }

    #[test]
    fn wait_replaces_existing_wait_and_clears_on_step() {
        let mut w = World::new();
        let (c1, c2, c3) = (w.open("first"), w.open("second"), w.open("third"));
        w.eng
            .record_wait(&c3, &w.lead, vec![WaitTarget::Case { case_id: c1 }], None)
            .unwrap();
        let rep = w
            .eng
            .record_wait(
                &c3,
                &w.lead,
                vec![WaitTarget::Case { case_id: c2 }],
                Some(nes("switched")),
            )
            .unwrap();
        assert!(matches!(
            rep[0].fact(),
            Fact::CaseWaitCleared {
                cause: WaitClearCause::Replaced,
                ..
            }
        ));
        assert!(matches!(rep[1].fact(), Fact::CaseWaitRecorded { .. }));
        let worker = w.worker.clone();
        let stepped = w.answer(&worker, &c3, &[("_tag", json!("Build"))]).unwrap();
        assert!(stepped.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                cause: WaitClearCause::StepTaken,
                ..
            }
        )));
        assert!(w.eng.active_wait(&c3).is_none());
        w.assert_replay_agrees();
    }

    #[test]
    fn withdraw_refuses_wrong_role_undeclared_protocol_and_wrong_state() {
        let mut w = World::new();
        let parent = w.open("alpha");
        let child = w.spawn_child(&parent);
        let (lead, worker) = (w.lead.clone(), w.worker.clone());
        assert_eq!(
            refusal_of(w.eng.withdraw_case(&parent, &worker, None)).code(),
            "WRONG_ROLE"
        );
        assert_eq!(
            refusal_of(w.eng.withdraw_case(&child, &lead, None)).code(),
            "WITHDRAW_NOT_ALLOWED"
        );
        let other = w.open("beta");
        w.answer(&worker, &other, &[("_tag", json!("Build"))])
            .unwrap();
        let r = refusal_of(w.eng.withdraw_case(&other, &lead, None));
        assert_eq!(r.code(), "WITHDRAW_NOT_ALLOWED_IN_STATE");
        assert_eq!(r.guide(), Some("finish beta instead of withdrawing"));
    }

    #[test]
    fn withdraw_runs_effects_cancels_descendants_post_order_and_replays() {
        let mut w = World::new();
        let parent = w.open("alpha");
        let child = w.spawn_child(&parent);
        let lead = w.lead.clone();
        let rehearsed = w
            .eng
            .rehearse_withdraw(&parent, &lead, Some(nes("not needed")))
            .unwrap();
        assert!(
            rehearsed
                .iter()
                .any(|e| matches!(e.fact(), Fact::CaseWithdrawn { .. }))
        );
        assert_eq!(w.eng.snapshot(&parent).unwrap().phase(), CasePhase::Open);
        let entries = w
            .eng
            .withdraw_case(&parent, &lead, Some(nes("not needed")))
            .unwrap();
        let pos = |cid: &CaseId| {
            entries
                .iter()
                .position(
                    |e| matches!(e.fact(), Fact::CaseCancelled { case_id, .. } if case_id == cid),
                )
                .unwrap()
        };
        assert!(pos(&child) < pos(&parent));
        assert_eq!(
            w.eng.snapshot(&parent).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(
            w.eng.snapshot(&child).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(
            w.eng.snapshot(&parent).unwrap().data().get("withdrawnBy"),
            Some(&parse_exact_json(&format!("\"{lead}\"")).unwrap())
        );
        assert_eq!(w.eng.pending_actions().len(), 1);
        let action_req = w.eng.pending_actions()[0].request().clone();
        let ok = ActionOutcome::Succeeded {
            output: parse_exact_json("{}").unwrap(),
            evidence: None,
        };
        w.eng
            .record_action_result(&parent, &action_req, ok)
            .unwrap();
        assert_eq!(w.eng.pending_actions().len(), 0);
        w.assert_replay_agrees();
    }

    #[test]
    fn replay_rejects_forged_wait_and_withdraw_facts() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let forged_wait = push_forged(
            w.eng.store(),
            &hash,
            "case-wait-recorded",
            &json!({
                "case_id": c1.as_str(),
                "by_seat": w.lead.as_str(),
                "by_role": "lead",
                "targets": [{"kind": "case", "case_id": c1.as_str()}]
            }),
        );
        assert!(matches!(
            replay_from_store(&forged_wait, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));
        let forged_withdraw = push_forged(
            w.eng.store(),
            &hash,
            "case-withdrawn",
            &json!({
                "case_id": c2.as_str(),
                "by_seat": w.worker.as_str(),
                "by_role": "worker",
                "reason": "forged"
            }),
        );
        assert!(matches!(
            replay_from_store(&forged_withdraw, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWithdraw { .. })
        ));
    }

    #[test]
    fn second_seat_cannot_replace_active_wait_live_or_in_replay() {
        let mut w = World::new();
        let (c1, c2, c3) = (w.open("first"), w.open("second"), w.open("third"));
        let lead2 = w
            .eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let on = |id: CaseId| vec![WaitTarget::Case { case_id: id }];
        w.eng.record_wait(&c2, &w.lead, on(c1), None).unwrap();
        let refused = refusal_of(w.eng.record_wait(&c2, &lead2, on(c3.clone()), None));
        assert_eq!(refused.code(), "INVALID_WAIT");
        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let forged = push_forged_batch(
            w.eng.store(),
            &hash,
            &[
                (
                    "case-wait-cleared",
                    json!({"case_id": c2.as_str(), "cause": "replaced"}),
                ),
                (
                    "case-wait-recorded",
                    json!({
                        "case_id": c2.as_str(),
                        "by_seat": lead2.as_str(),
                        "by_role": "lead",
                        "targets": [{"kind": "case", "case_id": c3.as_str()}]
                    }),
                ),
            ],
        );
        assert!(matches!(
            replay_from_store(&forged, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));
        w.eng.record_wait(&c2, &w.lead, on(c3), None).unwrap();
        w.assert_replay_agrees();
    }

    fn ci_exit_spec() -> Value {
        let mut raw = base_spec();
        raw["protocols"]["work"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "ci-exit",
                "from": "open",
                "to": "done",
                "needs": [{"kind": "check", "check": "ci.green", "args": {"title": {"$field": "title"}}}],
                "then": []
            }));
        raw
    }

    #[test]
    fn answer_shape_without_waiting_debt_is_refused_live_and_in_replay() {
        let mut eng = Engine::new(
            admit(&ci_exit_spec()),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let proto = ProtocolName::new("work").unwrap();
        let c1 = eng
            .open_case(&proto, data(&[("title", json!("a"))]))
            .unwrap()
            .case_id;
        let c2 = eng
            .open_case(&proto, data(&[("title", json!("b"))]))
            .unwrap()
            .case_id;
        let wait = vec![WaitTarget::Case {
            case_id: c1.clone(),
        }];
        assert_eq!(
            refusal_of(eng.record_wait(&c2, &lead, wait, None)).code(),
            "INVALID_WAIT"
        );
        let hash = eng.cases_spec().cases_hash().as_str().to_owned();
        let forged = push_forged(
            eng.store(),
            &hash,
            "case-wait-recorded",
            &json!({
                "case_id": c2.as_str(),
                "by_seat": lead.as_str(),
                "by_role": "lead",
                "targets": [{"kind": "case", "case_id": c1.as_str()}]
            }),
        );
        assert!(matches!(
            replay_from_store(&forged, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));
    }

    #[test]
    fn replay_rejects_case_cancelled_before_withdraw_effects_drain() {
        let mut w = World::new();
        let c1 = w.open("alpha");
        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let forged = push_forged_batch(
            w.eng.store(),
            &hash,
            &[
                (
                    "case-withdrawn",
                    json!({
                        "case_id": c1.as_str(),
                        "by_seat": w.lead.as_str(),
                        "by_role": "lead",
                        "reason": "drop"
                    }),
                ),
                (
                    "case-cancelled",
                    json!({"case_id": c1.as_str(), "reason": "drop"}),
                ),
            ],
        );
        assert!(matches!(
            replay_from_store(&forged, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidCancel { .. })
        ));
    }

    #[test]
    fn bound_limit_hit_clears_active_wait_and_wakes_bound_owner() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        let lead = w.lead.clone();
        w.answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))])
            .unwrap();
        w.eng
            .record_wait(
                &c1,
                &lead,
                vec![WaitTarget::Case { case_id: c2 }],
                Some(nes("paused")),
            )
            .unwrap();
        let hit = w
            .answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))])
            .unwrap_err();
        let EngineError::BoundReached { entries, .. } = hit else {
            panic!("expected BoundReached, got {hit:?}");
        };
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::BoundLimitReached { case_id, .. } if case_id == &c1
        )));
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                case_id,
                cause: WaitClearCause::BoundLimit,
                ..
            } if case_id == &c1
        )));
        assert!(w.eng.active_wait(&c1).is_none());
        assert!(
            w.eng
                .seat_debts(&lead)
                .iter()
                .any(|d| d.case_id() == &c1 && d.is_waiting())
        );
        w.assert_replay_agrees();
    }

    fn renamed_step_spec() -> Value {
        let mut raw = base_spec();
        raw["protocols"]["work"]["steps"][0]["name"] = json!("build-v2");
        raw
    }

    fn dropped_check_spec() -> Value {
        let mut raw = base_spec();
        raw["checks"] = json!({
            "ci.other": {"input": "ci-in"},
            "comp.ok": {"input": "ci-in", "evaluator": "ev.ok"}
        });
        raw
    }

    fn computed_check_spec() -> Value {
        let mut raw = base_spec();
        raw["checks"]["ci.green"] = json!({"input": "ci-in", "evaluator": "ev.ok"});
        raw
    }

    fn insert_into_last_batch(
        store: &MemoryTrailStore,
        hash: &str,
        kind: &str,
        payload: &Value,
    ) -> MemoryTrailStore {
        let mut entries = store.read_all().unwrap();
        let last = entries.last().unwrap().clone();
        let seq = u64::try_from(entries.len()).unwrap().saturating_add(1);
        entries.push(StoredEntry {
            seq: Some(seq),
            batch_id: last.batch_id,
            id: format!("f-{seq:06}"),
            at_ms: last.at_ms,
            spec_version: hash.to_owned(),
            case_id: payload
                .get("case_id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned),
            provenance: StoredProvenance {
                source: "engine".into(),
                r#ref: None,
                method: "wait-clear".into(),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        });
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    #[test]
    fn waits_survive_spec_move_and_still_settle_after_move() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        let ci = CheckId::new("ci.green").unwrap();
        let args = data(&[("title", json!("first"))]);
        let check_wait = vec![WaitTarget::Check {
            check: ci.clone(),
            args: args.clone(),
        }];
        let case_wait = vec![WaitTarget::Case {
            case_id: c1.clone(),
        }];
        w.eng.record_wait(&c1, &w.lead, check_wait, None).unwrap();
        w.eng.record_wait(&c2, &w.lead, case_wait, None).unwrap();
        w.eng.adopt_spec(admit(&renamed_step_spec()), None).unwrap();
        let moved = w
            .eng
            .move_cases(&[CaseMove::plain(c1.clone()), CaseMove::plain(c2.clone())])
            .unwrap();
        assert!(
            !moved
                .iter()
                .any(|e| matches!(e.fact(), Fact::CaseWaitCleared { .. }))
        );
        assert!(w.eng.active_wait(&c1).is_some());
        assert!(w.eng.active_wait(&c2).is_some());
        assert_eq!(w.eng.awaited_checks().len(), 1);
        assert!(w.eng.awaited_cases(&c2).contains(&c1));
        w.assert_replay_agrees();

        let settled = w
            .eng
            .observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert!(settled.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                case_id,
                cause: WaitClearCause::Settled,
            } if case_id == &c1
        )));
        assert!(w.eng.active_wait(&c1).is_none());
        assert!(w.eng.active_wait(&c2).is_some());
        w.assert_replay_agrees();
    }

    #[test]
    fn spec_move_invalidating_check_clears_only_that_wait_with_spec_moved() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        let ci = CheckId::new("ci.green").unwrap();
        let args = data(&[("title", json!("first"))]);
        w.eng
            .record_wait(
                &c1,
                &w.lead,
                vec![WaitTarget::Check { check: ci, args }],
                None,
            )
            .unwrap();
        w.eng
            .record_wait(
                &c2,
                &w.lead,
                vec![WaitTarget::Case {
                    case_id: c1.clone(),
                }],
                None,
            )
            .unwrap();
        w.eng
            .adopt_spec(admit(&dropped_check_spec()), None)
            .unwrap();
        let moved = w
            .eng
            .move_cases(&[CaseMove::plain(c1.clone()), CaseMove::plain(c2.clone())])
            .unwrap();
        assert!(moved.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                case_id,
                cause: WaitClearCause::SpecMoved,
            } if case_id == &c1
        )));
        assert!(w.eng.active_wait(&c1).is_none());
        assert!(w.eng.active_wait(&c2).is_some());
        assert!(
            w.eng
                .seat_debts(&w.lead)
                .iter()
                .any(|d| d.case_id() == &c1 && d.is_waiting())
        );
        w.assert_replay_agrees();
    }

    #[test]
    fn spec_move_turning_waited_check_computed_clears_with_spec_moved() {
        let mut w = World::new();
        let c1 = w.open("first");
        let ci = CheckId::new("ci.green").unwrap();
        let args = data(&[("title", json!("first"))]);
        w.eng
            .record_wait(
                &c1,
                &w.lead,
                vec![WaitTarget::Check { check: ci, args }],
                None,
            )
            .unwrap();
        w.eng
            .adopt_spec(admit(&computed_check_spec()), None)
            .unwrap();
        let moved = w.eng.move_cases(&[CaseMove::plain(c1.clone())]).unwrap();
        assert!(moved.iter().any(|e| matches!(
            e.fact(),
            Fact::CaseWaitCleared {
                case_id,
                cause: WaitClearCause::SpecMoved,
            } if case_id == &c1
        )));
        assert!(w.eng.active_wait(&c1).is_none());
        w.assert_replay_agrees();
    }

    #[test]
    fn legacy_step_taken_wait_clear_in_case_moved_batch_replays_and_stray_is_refused() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        w.eng
            .record_wait(&c2, &w.lead, vec![WaitTarget::Case { case_id: c1 }], None)
            .unwrap();
        w.eng.adopt_spec(admit(&renamed_step_spec()), None).unwrap();
        w.eng.move_cases(&[CaseMove::plain(c2.clone())]).unwrap();
        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let payload = json!({"case_id": c2.as_str(), "cause": "step-taken"});

        let legacy = insert_into_last_batch(w.eng.store(), &hash, "case-wait-cleared", &payload);
        let replayed = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c2).is_none());

        let stray = push_forged(w.eng.store(), &hash, "case-wait-cleared", &payload);
        assert!(matches!(
            replay_from_store(&stray, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));

        let forged_spec_moved = insert_into_last_batch(
            w.eng.store(),
            &hash,
            "case-wait-cleared",
            &json!({"case_id": c2.as_str(), "cause": "spec-moved"}),
        );
        assert!(matches!(
            replay_from_store(&forged_spec_moved, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));
    }

    #[test]
    fn legacy_step_taken_wait_clear_for_invalidated_move_and_bound_limit_replays() {
        let mut w = World::new();
        let (c1, c2) = (w.open("first"), w.open("second"));
        let lead = w.lead.clone();
        w.answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))])
            .unwrap();
        w.eng
            .record_wait(&c1, &lead, vec![WaitTarget::Case { case_id: c2 }], None)
            .unwrap();
        assert!(matches!(
            w.answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))]),
            Err(EngineError::BoundReached { .. })
        ));
        let mut entries = w.eng.store().read_all().unwrap();
        for entry in &mut entries {
            if entry.kind == "case-wait-cleared" {
                entry.payload = parse_exact_json(
                    &json!({"case_id": c1.as_str(), "cause": "step-taken"}).to_string(),
                )
                .unwrap();
            }
        }
        let legacy_bound =
            MemoryTrailStore::from_parts(w.eng.store().read_spec_artifacts().unwrap(), entries);
        let replayed = replay_from_store(&legacy_bound, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c1).is_none());
    }

    #[test]
    fn legacy_step_taken_wait_clear_when_move_invalidates_check_replays() {
        let mut w = World::new();
        let c1 = w.open("first");
        let ci = CheckId::new("ci.green").unwrap();
        let args = data(&[("title", json!("first"))]);
        w.eng
            .record_wait(
                &c1,
                &w.lead,
                vec![WaitTarget::Check { check: ci, args }],
                None,
            )
            .unwrap();
        w.eng
            .adopt_spec(admit(&dropped_check_spec()), None)
            .unwrap();
        w.eng.move_cases(&[CaseMove::plain(c1.clone())]).unwrap();
        let mut entries = w.eng.store().read_all().unwrap();
        for entry in &mut entries {
            if entry.kind == "case-wait-cleared" {
                entry.payload = parse_exact_json(
                    &json!({"case_id": c1.as_str(), "cause": "step-taken"}).to_string(),
                )
                .unwrap();
            }
        }
        let legacy_move =
            MemoryTrailStore::from_parts(w.eng.store().read_spec_artifacts().unwrap(), entries);
        let replayed = replay_from_store(&legacy_move, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c1).is_none());
    }

    fn with_read_ack(mut raw: Value) -> Value {
        raw["messages"]["notice"]["ack"] =
            json!({"kind": "read", "within": 10, "onMiss": [{"kind": "redeliver"}]});
        raw
    }

    fn ack_world() -> World {
        let mut eng = Engine::new(
            admit(&with_read_ack(base_spec())),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        World { eng, lead, worker }
    }

    fn trigger_overdue_ack(w: &mut World, case: &CaseId) {
        w.eng
            .send_message(SendMessageRequest {
                case_id: case.clone(),
                seat_id: w.lead.clone(),
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new("notice").unwrap(),
                payload: data(&[("text", json!("ping"))]),
            })
            .unwrap();
        w.eng.clock_mut().advance_ms(20).unwrap();
    }

    fn rewrite_wait_clear_to_step_taken(
        store: &MemoryTrailStore,
        case_id: &CaseId,
    ) -> MemoryTrailStore {
        let mut entries = store.read_all().unwrap();
        for entry in &mut entries {
            if entry.kind == "case-wait-cleared" {
                entry.payload = parse_exact_json(
                    &json!({"case_id": case_id.as_str(), "cause": "step-taken"}).to_string(),
                )
                .unwrap();
            }
        }
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    #[test]
    fn legacy_bound_limit_wait_clear_replays_when_due_ack_miss_triggers_restage() {
        let mut w = ack_world();
        let (c_ack, c1, c2) = (w.open("ack"), w.open("first"), w.open("second"));
        let lead = w.lead.clone();
        w.answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))])
            .unwrap();
        w.eng
            .record_wait(&c1, &lead, vec![WaitTarget::Case { case_id: c2 }], None)
            .unwrap();
        trigger_overdue_ack(&mut w, &c_ack);
        let Err(EngineError::BoundReached { entries, .. }) =
            w.answer(&lead, &c1, &[("_tag", json!("Plan")), ("after", json!([]))])
        else {
            panic!("expected BoundReached");
        };
        assert!(
            entries
                .iter()
                .any(|e| matches!(e.fact(), Fact::AckMissed { .. }))
        );
        w.assert_replay_agrees();

        let legacy = rewrite_wait_clear_to_step_taken(w.eng.store(), &c1);
        let replayed = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c1).is_none());

        let mut tampered_entries = legacy.read_all().unwrap();
        if let Some(last) = tampered_entries.last_mut() {
            last.provenance.method = String::from("forged");
        }
        let tampered =
            MemoryTrailStore::from_parts(legacy.read_spec_artifacts().unwrap(), tampered_entries);
        assert!(matches!(
            replay_from_store(&tampered, &ValidatorRegistry::new()),
            Err(ReplayError::RestageMismatch { .. })
        ));
    }

    #[test]
    fn legacy_case_moved_valid_wait_clear_replays_when_due_ack_miss_triggers_restage() {
        let mut w = ack_world();
        let (c_ack, c1, c2) = (w.open("ack"), w.open("first"), w.open("second"));
        w.eng
            .record_wait(&c2, &w.lead, vec![WaitTarget::Case { case_id: c1 }], None)
            .unwrap();
        w.eng
            .adopt_spec(admit(&with_read_ack(renamed_step_spec())), None)
            .unwrap();
        trigger_overdue_ack(&mut w, &c_ack);
        let moved = w.eng.move_cases(&[CaseMove::plain(c2.clone())]).unwrap();
        assert!(
            moved
                .iter()
                .any(|e| matches!(e.fact(), Fact::AckMissed { .. }))
        );
        w.assert_replay_agrees();

        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let payload = json!({"case_id": c2.as_str(), "cause": "step-taken"});
        let legacy = insert_into_last_batch(w.eng.store(), &hash, "case-wait-cleared", &payload);
        let replayed = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c2).is_none());

        let mut tampered_entries = legacy.read_all().unwrap();
        if let Some(last) = tampered_entries.last_mut() {
            last.id = String::from("f-999999");
        }
        let tampered =
            MemoryTrailStore::from_parts(legacy.read_spec_artifacts().unwrap(), tampered_entries);
        assert!(matches!(
            replay_from_store(&tampered, &ValidatorRegistry::new()),
            Err(ReplayError::RestageMismatch { .. })
        ));
    }

    #[test]
    fn legacy_case_moved_invalid_check_clear_replays_when_due_ack_miss_triggers_restage() {
        let mut w = ack_world();
        let (c_ack, c1) = (w.open("ack"), w.open("first"));
        let ci = CheckId::new("ci.green").unwrap();
        let args = data(&[("title", json!("first"))]);
        w.eng
            .record_wait(
                &c1,
                &w.lead,
                vec![WaitTarget::Check { check: ci, args }],
                None,
            )
            .unwrap();
        w.eng
            .adopt_spec(admit(&with_read_ack(dropped_check_spec())), None)
            .unwrap();
        trigger_overdue_ack(&mut w, &c_ack);
        let moved = w.eng.move_cases(&[CaseMove::plain(c1.clone())]).unwrap();
        assert!(
            moved
                .iter()
                .any(|e| matches!(e.fact(), Fact::AckMissed { .. }))
        );
        w.assert_replay_agrees();

        let legacy = rewrite_wait_clear_to_step_taken(w.eng.store(), &c1);
        let replayed = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert!(replayed.active_wait(&c1).is_none());
    }

    #[test]
    fn forged_step_taken_clear_after_replaced_wait_in_move_batch_is_refused() {
        let mut w = World::new();
        let (c1, c2, c3) = (w.open("first"), w.open("second"), w.open("third"));
        w.eng
            .record_wait(&c2, &w.lead, vec![WaitTarget::Case { case_id: c1 }], None)
            .unwrap();
        w.eng.adopt_spec(admit(&renamed_step_spec()), None).unwrap();
        w.eng.move_cases(&[CaseMove::plain(c2.clone())]).unwrap();
        let hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let s1 = insert_into_last_batch(
            w.eng.store(),
            &hash,
            "case-wait-cleared",
            &json!({"case_id": c2.as_str(), "cause": "replaced"}),
        );
        let s2 = insert_into_last_batch(
            &s1,
            &hash,
            "case-wait-recorded",
            &json!({
                "case_id": c2.as_str(),
                "by_seat": w.lead.as_str(),
                "by_role": "lead",
                "targets": [{"kind": "case", "case_id": c3.as_str()}]
            }),
        );
        let forged = insert_into_last_batch(
            &s2,
            &hash,
            "case-wait-cleared",
            &json!({"case_id": c2.as_str(), "cause": "step-taken"}),
        );
        assert!(matches!(
            replay_from_store(&forged, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidWait { .. })
        ));
    }
}
