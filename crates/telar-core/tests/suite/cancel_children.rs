#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, DebtSubject::State, Engine, EngineError, OpenDebt, ReplayError,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblem, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        ChildEndOutcome, Entry, Fact, MemoryTrailStore, StoredEntry, TrailStore,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn schemas_json() -> Value {
        let str_req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let str_opt = json!({"schema": {"kind": "string", "nonEmpty": true}, "optional": true});
        let str_raw = json!({"schema": {"kind": "string"}});
        let enum_req = json!({"schema": {"kind": "enum", "values": ["a", "b"]}});
        let num_req = json!({"schema": {"kind": "number", "integer": true}});
        let refs = json!({"schema": {"kind": "array", "item": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"}}, "optional": true});
        let empty = json!({"kind": "struct", "fields": {}});
        let with_reason = json!({"kind": "struct", "fields": {"reason": str_req, "opt": str_opt, "raw": str_raw}});
        json!({
            "out-data": {"kind": "struct", "fields": {"title": str_req, "opt": str_opt, "raw": str_raw, "kind": enum_req, "n": num_req, "after": refs}},
            "sub-data": {"kind": "struct", "fields": {"note": str_req}},
            "act": {"kind": "union", "tag": "_tag", "variants": {
                "Consult": empty, "Escalate": empty, "Close": empty, "Finish": empty,
                "Withdraw": with_reason, "Follow": {"kind": "struct", "fields": {"ref": str_req}}
            }}
        })
    }

    fn base_spec(withdraw_step: &Value) -> Value {
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "act", "variants": [tag]});
        let open_c = json!({"kind": "open-child", "protocol": "consult", "forRole": "lead", "dataMap": {"note": {"$literal": "q"}}});
        let open_e = json!({"kind": "open-child", "protocol": "escalation", "forRole": "lead", "dataMap": {"note": {"$literal": "e"}}});
        json!({
            "format": "telar.spec/1", "name": "cancel-children",
            "schemas": schemas_json(), "classes": {}, "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "outcome",
            "protocols": {
                "outcome": {
                    "states": ["open", "waiting", "closed", "withdrawn"],
                    "start": "open", "final": ["closed", "withdrawn"],
                    "data": "out-data", "children": ["consult", "escalation"],
                    "steps": [
                        {"name": "open-consult", "from": "open", "to": "open", "bound": {"max": 5, "onLimit": "lead"}, "needs": [lead("Consult")], "then": [open_c]},
                        {"name": "open-esc", "from": "open", "to": "open", "bound": {"max": 5, "onLimit": "lead"}, "needs": [lead("Escalate")], "then": [open_e]},
                        {"name": "follow", "from": "open", "to": "waiting", "needs": [lead("Follow")], "then": [{"kind": "record-data", "mode": "append", "targetField": "after", "fromAnswerField": "ref"}]},
                        {"name": "release", "from": "waiting", "to": "closed", "needs": [{"kind": "cases-ended", "field": "after"}], "then": []},
                        {"name": "close", "from": "open", "to": "closed", "needs": [lead("Close")], "then": []},
                        withdraw_step
                    ]
                },
                "consult": {
                    "states": ["open", "closed"], "start": "open", "final": ["closed"],
                    "data": "sub-data", "children": ["escalation"],
                    "steps": [
                        {"name": "escalate", "from": "open", "to": "open", "bound": {"max": 5, "onLimit": "lead"}, "needs": [lead("Escalate")], "then": [open_e]},
                        {"name": "finish", "from": "open", "to": "closed", "needs": [lead("Finish")], "then": []}
                    ]
                },
                "escalation": {
                    "states": ["open", "closed"], "start": "open", "final": ["closed"],
                    "data": "sub-data", "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "closed", "needs": [lead("Finish")], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    #[derive(Clone, Copy)]
    enum StepKind {
        Required,
        Optional,
    }

    fn withdraw_with(to: &str, then: &Value, kind: StepKind) -> Value {
        let optional = matches!(kind, StepKind::Optional);
        json!({
            "name": "withdraw", "from": "open", "to": to, "optional": optional,
            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "act", "variants": ["Withdraw"]}],
            "then": then
        })
    }

    fn admit(spec: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&spec.to_string())?.admit()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn withdraw_payload(reason: &str) -> DataMap {
        data(&[
            ("_tag", json!("Withdraw")),
            ("reason", json!(reason)),
            ("raw", json!("")),
        ])
    }

    struct World {
        eng: Eng,
        lead: SeatId,
    }

    impl World {
        fn from_spec(spec: &Value) -> Self {
            let mut eng = Engine::new(
                admit(spec).unwrap(),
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
            Self { eng, lead }
        }

        fn new(withdraw: &Value) -> Self {
            Self::from_spec(&base_spec(withdraw))
        }

        fn open_outcome(&mut self, title: &str) -> CaseId {
            let name = ProtocolName::new("outcome").unwrap();
            let d = data(&[
                ("title", json!(title)),
                ("raw", json!("")),
                ("kind", json!("a")),
                ("n", json!(1)),
            ]);
            self.eng.open_case(&name, d).unwrap().case_id
        }

        fn answer(&mut self, case: &CaseId, payload: &DataMap) -> Vec<Entry> {
            let seat = self.lead.clone();
            let admitted = self.eng.admit_answer(case, &seat, State, payload).unwrap();
            self.eng.submit_answer(&seat, admitted).unwrap()
        }

        fn try_answer(
            &mut self,
            case: &CaseId,
            payload: &DataMap,
        ) -> Result<Vec<Entry>, EngineError> {
            let seat = self.lead.clone();
            let admitted = self.eng.admit_answer(case, &seat, State, payload)?;
            self.eng.submit_answer(&seat, admitted)
        }

        fn replays(&self) {
            let world = replay_from_store(self.eng.store(), self.eng.validators()).unwrap();
            assert_eq!(world.cases(), &self.eng.snapshots());
            for case in self.eng.snapshots().keys() {
                assert_eq!(world.debts(case), self.eng.debts(case).as_slice());
            }
            assert_eq!(
                world.seat_debts(&self.lead),
                self.eng.seat_debts(&self.lead)
            );
        }
    }

    fn opened_id(entries: &[Entry]) -> CaseId {
        entries
            .iter()
            .find_map(|e| {
                let Fact::CaseOpened { case_id, .. } = e.fact() else {
                    return None;
                };
                Some(case_id.clone())
            })
            .unwrap()
    }

    fn cancelled_entries(entries: &[Entry], expected_reason: &str) -> Vec<CaseId> {
        entries
            .iter()
            .filter_map(|e| {
                let Fact::CaseCancelled { case_id, reason } = e.fact() else {
                    return None;
                };
                assert_eq!(reason.as_str(), expected_reason);
                assert_eq!(e.provenance().method(), "effect:cancel-children");
                Some(case_id.clone())
            })
            .collect()
    }

    fn assert_schema_refused(step: &Value, expected_path: &str) {
        let errs = admit(&base_spec(step)).unwrap_err();
        assert!(
            errs.iter()
                .any(|p| p.kind == SpecProblemKind::SchemaViolation && p.path == expected_path),
            "expected SchemaViolation at {expected_path}, got {errs:?}"
        );
    }

    #[test]
    fn admission_accepts_valid_non_empty_reason_sources() {
        let reasons = [
            json!({"$literal": "parent-withdrawn"}),
            json!({"$field": "title"}),
            json!({"$field": "kind"}),
            json!({"$answer": "reason"}),
            json!({"$seat": "id"}),
            json!({"$seat": "role"}),
            json!({"$cause": "fact"}),
            json!({"$case": "id"}),
        ];
        for reason in reasons {
            let then = json!([{"kind": "cancel-children", "reason": reason}]);
            let step = withdraw_with("withdrawn", &then, StepKind::Required);
            assert!(
                admit(&base_spec(&step)).is_ok(),
                "reason {reason} should admit"
            );
        }
    }

    #[test]
    fn admission_refuses_non_final_duplicate_open_child_and_weak_reasons() {
        let eff = json!({"kind": "cancel-children", "reason": {"$literal": "x"}});
        let non_final = withdraw_with("waiting", &json!([eff]), StepKind::Required);
        assert_schema_refused(&non_final, "protocols.outcome.steps[5].then[0]");
        let dup = withdraw_with("withdrawn", &json!([eff, eff]), StepKind::Required);
        assert_schema_refused(&dup, "protocols.outcome.steps[5].then[1]");
        let open = json!({"kind": "open-child", "protocol": "consult", "forRole": "lead", "dataMap": {"note": {"$literal": "q"}}});
        let paired = withdraw_with("withdrawn", &json!([eff, open]), StepKind::Required);
        assert_schema_refused(&paired, "protocols.outcome.steps[5].then[0]");
        let bad_reasons = [
            json!({"$literal": ""}),
            json!({"$literal": 42}),
            json!({"$literal": true}),
            json!({"$field": "opt"}),
            json!({"$field": "raw"}),
            json!({"$field": "n"}),
            json!({"$answer": "opt"}),
            json!({"$answer": "raw"}),
        ];
        for reason in bad_reasons {
            let then = json!([{"kind": "cancel-children", "reason": reason}]);
            let step = withdraw_with("withdrawn", &then, StepKind::Required);
            assert_schema_refused(&step, "protocols.outcome.steps[5].then[0].reason");
        }
    }

    #[test]
    fn admission_refuses_answer_seat_cause_reason_without_answer_need() {
        for reason in [
            json!({"$answer": "reason"}),
            json!({"$seat": "id"}),
            json!({"$cause": "fact"}),
        ] {
            let step = json!({
                "name": "withdraw", "from": "open", "to": "withdrawn", "needs": [],
                "then": [{"kind": "cancel-children", "reason": reason}]
            });
            assert_schema_refused(&step, "protocols.outcome.steps[5].then[0].reason");
        }
        let auto_case_id = json!({
            "name": "withdraw", "from": "open", "to": "withdrawn", "needs": [],
            "then": [{"kind": "cancel-children", "reason": {"$case": "id"}}]
        });
        assert!(admit(&base_spec(&auto_case_id)).is_ok());
    }

    #[test]
    fn withdraw_cancels_nested_subtree_deepest_first_and_clears_child_debts() {
        let then = json!([{"kind": "cancel-children", "reason": {"$answer": "reason"}}]);
        let mut w = World::new(&withdraw_with("withdrawn", &then, StepKind::Required));
        let root = w.open_outcome("main");
        let consult = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        let nested_esc = opened_id(&w.answer(&consult, &data(&[("_tag", json!("Escalate"))])));
        let direct_esc = opened_id(&w.answer(&root, &data(&[("_tag", json!("Escalate"))])));
        let entries = w.answer(&root, &withdraw_payload("stopped"));
        assert_eq!(
            cancelled_entries(&entries, "stopped"),
            vec![nested_esc.clone(), consult.clone(), direct_esc.clone()]
        );
        let close_pos = entries
            .iter()
            .position(|e| matches!(e.fact(), Fact::CaseClosed { case_id, .. } if case_id == &root))
            .unwrap();
        let last_cancel = entries
            .iter()
            .rposition(|e| matches!(e.fact(), Fact::CaseCancelled { .. }))
            .unwrap();
        assert!(last_cancel < close_pos);
        assert_eq!(w.eng.snapshot(&root).unwrap().phase(), CasePhase::Closed);
        assert_eq!(
            w.eng.snapshot(&nested_esc).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(
            w.eng.snapshot(&consult).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(
            w.eng.snapshot(&direct_esc).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(w.eng.seat_debts(&w.lead), Vec::<OpenDebt>::new());
        w.replays();
    }

    #[test]
    fn withdraw_with_zero_or_mixed_closed_and_open_children() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "done"}}]);
        let mut w = World::new(&withdraw_with("withdrawn", &then, StepKind::Required));
        let solo = w.open_outcome("solo");
        w.answer(&solo, &withdraw_payload("r"));
        assert_eq!(w.eng.snapshot(&solo).unwrap().phase(), CasePhase::Closed);
        let root = w.open_outcome("mixed");
        let closed_child = opened_id(&w.answer(&root, &data(&[("_tag", json!("Escalate"))])));
        w.answer(&closed_child, &data(&[("_tag", json!("Finish"))]));
        let open_child = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        w.answer(&root, &withdraw_payload("r"));
        assert_eq!(w.eng.snapshot(&root).unwrap().phase(), CasePhase::Closed);
        assert_eq!(
            w.eng.snapshot(&closed_child).unwrap().phase(),
            CasePhase::Closed
        );
        assert_eq!(
            w.eng.snapshot(&open_child).unwrap().phase(),
            CasePhase::Cancelled
        );
        w.replays();
    }

    #[test]
    fn cases_ended_wakes_in_same_batch_when_descendant_is_cancelled() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "dropped"}}]);
        let mut w = World::new(&withdraw_with("withdrawn", &then, StepKind::Required));
        let root = w.open_outcome("root");
        let child = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        let watcher = w.open_outcome("watcher");
        w.answer(
            &watcher,
            &data(&[("_tag", json!("Follow")), ("ref", json!(child.as_str()))]),
        );
        assert_eq!(w.eng.snapshot(&watcher).unwrap().phase(), CasePhase::Open);
        w.answer(&root, &withdraw_payload("r"));
        assert_eq!(
            w.eng.snapshot(&child).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(w.eng.snapshot(&watcher).unwrap().phase(), CasePhase::Closed);
        w.replays();
    }

    #[test]
    fn optional_cancel_children_keeps_waiting_true_while_plain_final_still_refuses() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "dropped"}}]);
        let step = withdraw_with("withdrawn", &then, StepKind::Optional);
        let mut w = World::new(&step);
        let root = w.open_outcome("root");
        let _child = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        let plain_close = w.try_answer(&root, &data(&[("_tag", json!("Close"))]));
        assert!(matches!(
            plain_close,
            Err(EngineError::OpenChildrenRemain { .. })
        ));
        let mut spec = base_spec(&step);
        spec["protocols"]["outcome"]["steps"]
            .as_array_mut()
            .unwrap()
            .retain(|s| s["name"] != "close");
        let mut w2 = World::from_spec(&spec);
        let cid = w2.open_outcome("t");
        w2.answer(&cid, &data(&[("_tag", json!("Consult"))]));
        let debts = w2.eng.debts(&cid);
        assert_ne!(debts, Vec::<OpenDebt>::new());
        assert!(
            debts.iter().all(OpenDebt::is_waiting),
            "expected waiting: true, got {debts:?}"
        );
    }

    #[test]
    fn cross_version_child_is_cancelled_with_its_pinned_spec_version() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "v1-stop"}}]);
        let step = withdraw_with("withdrawn", &then, StepKind::Required);
        let mut w = World::new(&step);
        let root = w.open_outcome("v1-root");
        let mut v2 = base_spec(&step);
        v2["protocols"]["consult"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "finish-v2", "from": "open", "to": "closed", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "act", "variants": ["Close"]}], "then": []}));
        let v2_spec = admit(&v2).unwrap();
        let v2_hash = v2_spec.cases().cases_hash().clone();
        w.eng.adopt_spec(v2_spec, None).unwrap();
        let child = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        assert_eq!(w.eng.snapshot(&child).unwrap().spec_version(), &v2_hash);
        assert_ne!(w.eng.snapshot(&root).unwrap().spec_version(), &v2_hash);
        let entries = w.answer(&root, &withdraw_payload("r"));
        let cancel_entry = entries
            .iter()
            .find(|e| matches!(e.fact(), Fact::CaseCancelled { case_id, .. } if case_id == &child))
            .unwrap();
        assert_eq!(cancel_entry.spec_version(), &v2_hash);
        assert_eq!(w.eng.snapshot(&root).unwrap().phase(), CasePhase::Closed);
        assert_eq!(
            w.eng.snapshot(&child).unwrap().phase(),
            CasePhase::Cancelled
        );
        w.replays();
    }

    fn replay_forged(w: &World, mutate: impl FnOnce(&mut Vec<StoredEntry>)) -> ReplayError {
        let mut raw = w.eng.store().read_all().unwrap();
        mutate(&mut raw);
        for (i, entry) in raw.iter_mut().enumerate() {
            entry.seq = Some(u64::try_from(i).unwrap().saturating_add(1));
        }
        let store = MemoryTrailStore::from_parts(w.eng.store().read_spec_artifacts().unwrap(), raw);
        replay_from_store(&store, w.eng.validators()).unwrap_err()
    }

    fn forge_cancel_reason(entries: &mut [StoredEntry], target: &CaseId, reason: &str) {
        for e in entries {
            let Ok(checked) = e.clone().check() else {
                continue;
            };
            if matches!(checked.fact(), Fact::CaseCancelled { case_id, .. } if case_id == target) {
                let mut val: Value = serde_json::from_str(&e.payload.to_json_string()).unwrap();
                val["reason"] = json!(reason);
                e.payload = parse_exact_json(&val.to_string()).unwrap();
            }
        }
    }

    fn find_cancel(entries: &[StoredEntry], target: &CaseId) -> usize {
        entries
            .iter()
            .position(|e| {
                matches!(
                    e.clone().check().unwrap().fact(),
                    Fact::CaseCancelled { case_id, .. } if case_id == target
                )
            })
            .unwrap()
    }

    fn find_child_ended(entries: &[StoredEntry], target_child: &CaseId) -> usize {
        entries
            .iter()
            .position(|e| {
                matches!(
                    e.clone().check().unwrap().fact(),
                    Fact::ChildEnded { child_case_id, .. } if child_case_id == target_child
                )
            })
            .unwrap()
    }

    fn find_closed(entries: &[StoredEntry], target: &CaseId) -> usize {
        entries
            .iter()
            .position(|e| {
                matches!(
                    e.clone().check().unwrap().fact(),
                    Fact::CaseClosed { case_id, .. } if case_id == target
                )
            })
            .unwrap()
    }

    #[test]
    fn replay_rejects_missing_reordered_or_altered_cancel_children_forgeries() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "expected"}}]);
        let mut w = World::new(&withdraw_with("withdrawn", &then, StepKind::Required));
        let root = w.open_outcome("root");
        let consult = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        let esc = opened_id(&w.answer(&consult, &data(&[("_tag", json!("Escalate"))])));
        w.answer(&root, &withdraw_payload("r"));
        let err_missing = replay_forged(&w, |entries| {
            entries.retain(|e| {
                !matches!(
                    e.clone().check().unwrap().fact(),
                    Fact::CaseCancelled { .. }
                        | Fact::ChildEnded {
                            outcome: ChildEndOutcome::Cancelled,
                            ..
                        }
                )
            });
        });
        assert!(
            matches!(err_missing, ReplayError::InvalidClose { .. }),
            "{err_missing:?}"
        );
        let err_reason = replay_forged(&w, |entries| forge_cancel_reason(entries, &esc, "forged"));
        assert!(
            matches!(err_reason, ReplayError::InvalidCancel { .. }),
            "{err_reason:?}"
        );
        let err_order = replay_forged(&w, |entries| {
            let p_esc = find_cancel(entries, &esc);
            let p_con = find_cancel(entries, &consult);
            entries.swap(p_esc, p_con);
        });
        assert!(
            matches!(err_order, ReplayError::InvalidCancel { .. }),
            "{err_order:?}"
        );
    }

    #[test]
    fn replay_rejects_child_ended_moved_after_parent_close_or_cancel() {
        let then = json!([{"kind": "cancel-children", "reason": {"$literal": "expected"}}]);
        let mut w = World::new(&withdraw_with("withdrawn", &then, StepKind::Required));
        let root = w.open_outcome("root");
        let consult = opened_id(&w.answer(&root, &data(&[("_tag", json!("Consult"))])));
        let esc = opened_id(&w.answer(&consult, &data(&[("_tag", json!("Escalate"))])));
        w.answer(&root, &withdraw_payload("r"));
        let err_after_close = replay_forged(&w, |entries| {
            let p_end = find_child_ended(entries, &consult);
            let ended = entries.remove(p_end);
            let p_close = find_closed(entries, &root);
            entries.insert(p_close.saturating_add(1), ended);
        });
        assert!(
            matches!(err_after_close, ReplayError::InvalidClose { .. }),
            "{err_after_close:?}"
        );
        let err_after_cancel = replay_forged(&w, |entries| {
            let p_end = find_child_ended(entries, &esc);
            let ended = entries.remove(p_end);
            let p_con = find_cancel(entries, &consult);
            entries.insert(p_con.saturating_add(1), ended);
        });
        assert!(
            matches!(err_after_cancel, ReplayError::InvalidCancel { .. }),
            "{err_after_cancel:?}"
        );
    }
}
