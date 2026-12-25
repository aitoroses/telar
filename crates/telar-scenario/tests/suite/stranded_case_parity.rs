#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::case::{
        AwaitedCheck, CaseGateContext, CaseSnapshot, DebtSubject, Engine, MessageMove,
        OpenCaseRequest, OpenDebt, OpenReceipt,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, ProtocolName, RoleName, StepName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{MemoryTrailStore, WaitTarget};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};
    use telar_scenario::explore::{StrandedSource, stranded_case, stranded_cases};

    type MemEngine = Engine<MemoryTrailStore, ManualClock>;

    const SPEC_JSON: &str = r#"{
        "format": "telar.spec/1",
        "name": "stranded-case-parity",
        "root": "work",
        "schemas": {
            "empty": {"kind": "struct", "fields": {}},
            "choice": {
                "kind": "union", "tag": "_tag",
                "variants": {
                    "Loop": {"kind": "struct", "fields": {}},
                    "Done": {"kind": "struct", "fields": {}}
                }
            }
        },
        "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
        "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
        "checks": {"gate.broken": {"input": "empty"}, "gate.live": {"input": "empty"}},
        "actions": {},
        "messages": {},
        "protocols": {
            "work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": ["sub-live", "sub-broken"],
                "steps": [
                    {"name": "loop", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"},
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Loop"]}], "then": []},
                    {"name": "finish", "from": "open", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}], "then": []}
                ]
            },
            "gate-only": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "pass", "from": "open", "to": "done",
                     "needs": [{"kind": "check", "check": "gate.broken", "args": {}, "expect": true}], "then": []}
                ]
            },
            "spent-only": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "spin", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"},
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Loop"]}], "then": []},
                    {"name": "finish", "from": "open", "to": "done",
                     "needs": [{"kind": "check", "check": "gate.broken", "args": {}, "expect": true}], "then": []}
                ]
            },
            "waiter": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "finish", "from": "open", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Done"]}], "then": []}
                ]
            },
            "wait-parent": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": ["sub-live", "sub-broken"],
                "steps": [
                    {"name": "close", "from": "open", "to": "done",
                     "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}], "then": []}
                ]
            },
            "sub-live": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "go", "from": "open", "to": "done",
                     "needs": [{"kind": "check", "check": "gate.live", "args": {}, "expect": true}], "then": []}
                ]
            },
            "sub-broken": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "go", "from": "open", "to": "done",
                     "needs": [{"kind": "check", "check": "gate.broken", "args": {}, "expect": true}], "then": []}
                ]
            }
        },
        "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
    }"#;

    fn dm(val: &Value) -> DataMap {
        parse_exact_json(&val.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(SPEC_JSON)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn open(eng: &mut MemEngine, proto: &str, parent: Option<CaseId>) -> CaseId {
        eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new(proto).unwrap(),
            parent,
            for_role: None,
            scope: None,
            data: dm(&json!({})),
        })
        .unwrap()
        .case_id
    }

    fn answer(eng: &mut MemEngine, cid: &CaseId, seat: &SeatId, tag: &str) {
        let adm = eng
            .admit_answer(cid, seat, DebtSubject::State, &dm(&json!({"_tag": tag})))
            .unwrap();
        eng.submit_answer(seat, adm).unwrap();
    }

    struct Fixture {
        engine: MemEngine,
        waiter_on_broken: CaseId,
        broken_target: CaseId,
        parent_live: CaseId,
        child_live: CaseId,
        parent_broken: CaseId,
        child_broken: CaseId,
        unrelated: Vec<CaseId>,
    }

    fn seed_engine() -> (MemEngine, SeatId, SeatId) {
        let mut engine = Engine::new(
            spec(),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = engine
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (engine, lead, worker)
    }

    fn build_fixture() -> Fixture {
        let (mut engine, lead, worker) = seed_engine();
        let closed = open(&mut engine, "work", None);
        answer(&mut engine, &closed, &worker, "Done");
        let spent = open(&mut engine, "spent-only", None);
        answer(&mut engine, &spent, &lead, "Loop");
        let adm = engine
            .admit_answer(
                &spent,
                &lead,
                DebtSubject::State,
                &dm(&json!({"_tag": "Loop"})),
            )
            .unwrap();
        assert!(engine.submit_answer(&lead, adm).is_err());
        let broken_target = open(&mut engine, "gate-only", None);
        let waiter_on_broken = open(&mut engine, "waiter", None);
        engine
            .record_wait(
                &waiter_on_broken,
                &lead,
                vec![WaitTarget::Case {
                    case_id: broken_target.clone(),
                }],
                None,
            )
            .unwrap();
        let parent_live = open(&mut engine, "wait-parent", None);
        let child_live = open(&mut engine, "sub-live", Some(parent_live.clone()));
        let parent_broken = open(&mut engine, "wait-parent", None);
        let child_broken = open(&mut engine, "sub-broken", Some(parent_broken.clone()));
        let unrelated = vec![
            open(&mut engine, "work", None),
            open(&mut engine, "gate-only", None),
            closed,
        ];
        Fixture {
            engine,
            waiter_on_broken,
            broken_target,
            parent_live,
            child_live,
            parent_broken,
            child_broken,
            unrelated,
        }
    }

    struct SpySource<'a> {
        inner: &'a MemEngine,
        touched: RefCell<BTreeSet<CaseId>>,
    }

    impl<'a> SpySource<'a> {
        fn new(inner: &'a MemEngine) -> Self {
            Self {
                inner,
                touched: RefCell::new(BTreeSet::new()),
            }
        }
        fn note(&self, cid: &CaseId) {
            self.touched.borrow_mut().insert(cid.clone());
        }
    }

    impl StrandedSource for SpySource<'_> {
        fn shown_debts(&self) -> Vec<(SeatId, OpenDebt)> {
            panic!("stranded_case must not call whole-installation shown_debts")
        }
        fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
            panic!("stranded_case must not call whole-installation snapshots")
        }
        fn open_receipts(&self) -> Vec<OpenReceipt> {
            panic!("stranded_case must not call whole-installation open_receipts")
        }
        fn snapshot(&self, cid: &CaseId) -> Option<CaseSnapshot> {
            self.note(cid);
            self.inner.snapshot(cid).cloned()
        }
        fn case_stranded_parts(
            &self,
            cid: &CaseId,
        ) -> (BTreeSet<CaseId>, Vec<(SeatId, OpenDebt)>, Vec<OpenReceipt>) {
            self.note(cid);
            StrandedSource::case_stranded_parts(self.inner, cid)
        }
        fn case_seatable_debts(&self, cid: &CaseId) -> Vec<OpenDebt> {
            self.note(cid);
            StrandedSource::case_seatable_debts(self.inner, cid)
        }
        fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>> {
            self.note(debt.case_id());
            self.inner.debt_spent_steps(debt)
        }
        fn message_moves(&self, cid: &CaseId) -> Vec<MessageMove> {
            self.note(cid);
            self.inner.message_moves(cid)
        }
        fn case_awaited_checks(&self, cid: &CaseId) -> Vec<AwaitedCheck> {
            self.note(cid);
            self.inner.case_awaited_checks(cid)
        }
        fn awaited_cases(&self, cid: &CaseId) -> BTreeSet<CaseId> {
            self.note(cid);
            self.inner.awaited_cases(cid)
        }
        fn case_check_outcome(
            &self,
            cid: &CaseId,
            check: &CheckId,
            args: &DataMap,
        ) -> Option<bool> {
            self.note(cid);
            self.inner.case_check_outcome(cid, check, args)
        }
        fn case_gate_context(&self, cid: &CaseId) -> CaseGateContext<'_> {
            self.note(cid);
            StrandedSource::case_gate_context(self.inner, cid)
        }
    }

    fn assert_parity(eng: &MemEngine, ids: &[CaseId], unobs: impl Fn(&AwaitedCheck) -> bool) {
        let bulk: BTreeMap<CaseId, _> = stranded_cases(eng, &unobs)
            .into_iter()
            .map(|(s, spent)| (s.id().clone(), spent))
            .collect();
        for cid in ids {
            assert_eq!(
                stranded_case(eng, cid, &unobs),
                bulk.get(cid).cloned(),
                "parity mismatch for {cid}"
            );
        }
    }

    #[test]
    fn stranded_case_matches_stranded_cases_across_all_topologies_and_touches_only_subgraph() {
        let fix = build_fixture();
        let all_ids: Vec<CaseId> = fix.engine.snapshots().into_keys().collect();
        let fault = |c: &AwaitedCheck| c.check().as_str() == "gate.broken";
        assert_parity(&fix.engine, &all_ids, |_| false);
        assert_parity(&fix.engine, &all_ids, fault);

        let spy = SpySource::new(&fix.engine);
        assert!(stranded_case(&spy, &fix.parent_live, fault).is_none());
        let touched_live = spy.touched.borrow().clone();
        assert_eq!(
            touched_live,
            BTreeSet::from([fix.parent_live.clone(), fix.child_live.clone()])
        );
        assert!(fix.unrelated.iter().all(|u| !touched_live.contains(u)));

        let spy_broken = SpySource::new(&fix.engine);
        assert!(stranded_case(&spy_broken, &fix.child_broken, fault).is_some());
        assert_eq!(
            spy_broken.touched.borrow().clone(),
            BTreeSet::from([fix.child_broken.clone()])
        );

        let spy_pb = SpySource::new(&fix.engine);
        assert!(stranded_case(&spy_pb, &fix.parent_broken, fault).is_none());
        let touched_broken = spy_pb.touched.borrow().clone();
        assert_eq!(
            touched_broken,
            BTreeSet::from([fix.parent_broken.clone(), fix.child_broken.clone()])
        );
        assert!(fix.unrelated.iter().all(|u| !touched_broken.contains(u)));

        let spy_wait = SpySource::new(&fix.engine);
        assert!(stranded_case(&spy_wait, &fix.waiter_on_broken, fault).is_none());
        let touched_wait = spy_wait.touched.borrow().clone();
        assert_eq!(
            touched_wait,
            BTreeSet::from([fix.waiter_on_broken.clone(), fix.broken_target.clone()])
        );
        assert!(fix.unrelated.iter().all(|u| !touched_wait.contains(u)));
    }

    fn slot_stranded_spec() -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "slot-stranded-parity",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {"gate.broken": {"input": "empty"}},
            "actions": {},
            "messages": {},
            "root": "plain",
            "protocols": {
                "work": {
                    "states": ["queued", "building", "done"],
                    "start": "queued", "final": ["done"], "data": "empty", "children": [],
                    "slots": {"build": ["building"]},
                    "steps": [
                        {"name": "enter", "from": "queued", "to": "building",
                         "needs": [{"kind": "slot", "slot": "build"}], "then": []},
                        {"name": "finish", "from": "building", "to": "done",
                         "needs": [{"kind": "check", "check": "gate.broken", "args": {}, "expect": true}], "then": []}
                    ]
                },
                "other": {
                    "states": ["queued", "running", "done"],
                    "start": "queued", "final": ["done"], "data": "empty", "children": [],
                    "slots": {"other": ["running"]},
                    "steps": [
                        {"name": "enter", "from": "queued", "to": "running",
                         "needs": [{"kind": "slot", "slot": "other"}], "then": []},
                        {"name": "finish", "from": "running", "to": "done",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}
                    ]
                },
                "plain": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "steps": [
                        {"name": "finish", "from": "open", "to": "done",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}, "slots": {"build": 1, "other": 1}}
        });
        StoredInstallationSpec::from_json_str(&raw.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    #[test]
    fn stranded_case_slot_blocked_parity_and_never_visits_unrelated_cases() {
        let mut eng = Engine::new(
            slot_stranded_spec(),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        let occupant = open(&mut eng, "work", None);
        let waiter = open(&mut eng, "work", None);
        let mut unrelated = Vec::new();
        for _ in 0..25 {
            unrelated.push(open(&mut eng, "other", None));
            unrelated.push(open(&mut eng, "plain", None));
        }
        let fault = |c: &AwaitedCheck| c.check().as_str() == "gate.broken";
        let all_ids: Vec<CaseId> = eng.snapshots().into_keys().collect();
        assert_parity(&eng, &all_ids, fault);

        let spy = SpySource::new(&eng);
        assert!(stranded_case(&spy, &waiter, fault).is_some());
        let touched = spy.touched.borrow().clone();
        assert_eq!(touched, BTreeSet::from([waiter, occupant]));
        assert!(unrelated.iter().all(|u| !touched.contains(u)));
    }
}
