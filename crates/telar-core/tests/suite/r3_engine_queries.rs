#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use telar_core::case::ReadScope;
    use telar_core::case::{AwaitedCheck, CheckOutcome, DebtSubject, Engine, ReceiptKind};
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, ExactJson, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict,
        TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Debug, Clone, Copy)]
    enum Gate {
        Allow,
        Deny,
    }

    impl SendGate for Gate {
        fn decide(
            &mut self,
            _: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            let Self::Deny = self else {
                return Ok(SendVerdict::Allow);
            };
            let reason = NonEmptyString::new("held").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    fn spec() -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let ask = json!({"kind": "emit-message", "messageKind": "ask", "toRole": "owner",
            "payloadMap": {"text": {"$literal": "ready?"}}});
        let ci = json!({"kind": "check", "check": "ci.green",
            "args": {"version": {"$field": "version"}}});
        let cos = json!({"kind": "answer", "roles": ["cos"], "shape": "text"});
        json!({"format": "telar.spec/1", "name": "r3-queries",            "schemas": {"text": {"kind": "struct", "fields": {"text": text}},
                "version": {"kind": "struct", "fields": {"version": text}}},
            "classes": {"ops": {"authorizedRoles": ["cos"], "requires": [], "admitsImpossible": false}},
            "roles": {"cos": {"view": "all"}, "owner": {"view": "all"}},
            "checks": {"ci.green": {"input": "version"}}, "actions": {},
            "messages": {"ask": {"payload": "text", "template": "{{text}}",
                "ack": {"kind": "read", "within": 10, "onMiss": [{"kind": "redeliver"}]}}},
            "hooks": {"send": "r3.send"}, "root": "conv",
            "protocols": {"conv": {"states": ["open", "asked", "done"], "start": "open",
                "final": ["done"], "data": "version", "children": [], "steps": [
                {"name": "ask", "from": "open", "to": "asked", "needs": [], "then": [ask]},
                {"name": "verify", "from": "asked", "to": "done", "needs": [ci], "then": []},
                {"name": "end", "from": "asked", "to": "done", "needs": [cos], "then": []}]}},
            "roster": {"seating": {}, "bindings": {"cos": {"by": "all"}, "owner": {"by": "all"}}, "caps": {}, "grants": {}}})
    }

    fn engine(gate: Gate) -> Eng {
        let stored = StoredInstallationSpec::from_json_str(&spec().to_string()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let gate: Box<dyn SendGate> = Box::new(gate);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), Some(gate));
        let validators = ValidatorRegistry::new();
        let store = MemoryTrailStore::new();
        Engine::new(stored.admit().unwrap(), store, clock, validators, plugins).unwrap()
    }

    fn data(key: &str, value: &str) -> DataMap {
        DataMap::from([(key.to_owned(), ExactJson::String(value.to_owned()))])
    }

    fn seat(eng: &mut Eng, role: &str) -> SeatId {
        let role = RoleName::new(role).unwrap();
        eng.bind_seat(role, SeatKey::All).unwrap().seat_id
    }

    fn open(eng: &mut Eng, version: &str) -> CaseId {
        let conv = ProtocolName::new("conv").unwrap();
        eng.open_case(&conv, data("version", version))
            .unwrap()
            .case_id
    }

    fn awaited(version: &str) -> AwaitedCheck {
        AwaitedCheck::new(
            CheckId::new("ci.green").unwrap(),
            data("version", version),
            None,
        )
    }

    fn same_on_replay(eng: &Eng, gate: Gate) {
        let gate = move |_: Option<&_>| {
            let gate: Box<dyn SendGate> = Box::new(gate);
            Ok(Some(gate))
        };
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), gate);
        let clock = ManualClock::new(TimestampMs::new(100));
        let store = eng.store().clone();
        let replayed = Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins);
        let replayed = replayed.unwrap();
        assert_eq!(replayed.open_receipts(), eng.open_receipts());
        assert_eq!(replayed.next_deadline(), eng.next_deadline());
        for case in eng.snapshots().keys() {
            assert_eq!(
                replayed.case_awaited_checks(case),
                eng.case_awaited_checks(case)
            );
            assert_eq!(replayed.debts(case), eng.debts(case));
        }
    }

    #[test]
    fn a_delivered_receipt_is_open_until_it_is_read() {
        let mut eng = engine(Gate::Allow);
        let owner = seat(&mut eng, "owner");
        let case = open(&mut eng, "1");
        let receipts = eng.open_receipts();
        assert_eq!(receipts.len(), 1);
        let receipt = &receipts[0];
        assert_eq!(receipt.case_id(), &case);
        assert_eq!(receipt.to_role().as_str(), "owner");
        assert_eq!(receipt.kind(), ReceiptKind::Read);
        assert_eq!(receipt.delivered_seats(), &BTreeSet::from([owner.clone()]));
        assert_eq!(receipt.deadline_at(), Some(TimestampMs::new(110)));
        assert_eq!(eng.next_deadline(), Some(TimestampMs::new(110)));
        same_on_replay(&eng, Gate::Allow);
        let message = receipt.message().clone();
        eng.record_read(&case, &owner, &message).unwrap();
        assert_eq!(eng.open_receipts(), Vec::new());
        assert_eq!(eng.next_deadline(), None);
        same_on_replay(&eng, Gate::Allow);
    }

    #[test]
    fn a_receipt_lists_only_the_delivered_seats_still_active() {
        let mut eng = engine(Gate::Allow);
        let (closed, kept) = (seat(&mut eng, "owner"), seat(&mut eng, "owner"));
        let case = open(&mut eng, "1");
        let both = BTreeSet::from([closed.clone(), kept.clone()]);
        assert_eq!(eng.open_receipts()[0].delivered_seats(), &both);
        eng.close_seat(&closed).unwrap();
        let receipts = eng.open_receipts();
        assert_eq!(receipts[0].delivered_seats(), &BTreeSet::from([kept]));
        same_on_replay(&eng, Gate::Allow);
        let message = receipts[0].message().clone();
        for seat in receipts[0].delivered_seats() {
            eng.record_read(&case, seat, &message).unwrap();
        }
        assert_eq!(eng.open_receipts(), Vec::new());
    }

    #[test]
    fn a_withheld_receipt_has_no_seat_and_no_deadline() {
        let mut eng = engine(Gate::Deny);
        seat(&mut eng, "owner");
        let case = open(&mut eng, "1");
        let receipts = eng.open_receipts();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].case_id(), &case);
        assert_eq!(receipts[0].delivered_seats(), &BTreeSet::new());
        assert_eq!(receipts[0].deadline_at(), None);
        assert_eq!(eng.next_deadline(), None);
        same_on_replay(&eng, Gate::Deny);
    }

    #[test]
    fn a_closed_case_keeps_its_receipt_and_awaits_no_check() {
        let mut eng = engine(Gate::Allow);
        let cos = seat(&mut eng, "cos");
        seat(&mut eng, "owner");
        let case = open(&mut eng, "1");
        assert_eq!(eng.case_awaited_checks(&case), vec![awaited("1")]);
        let admitted = eng.admit_answer(&case, &cos, DebtSubject::State, &data("text", "done"));
        eng.submit_answer(&cos, admitted.unwrap()).unwrap();
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "done");
        assert_eq!(eng.case_awaited_checks(&case), Vec::new());
        assert_eq!(eng.debts(&case), Vec::new());
        let receipts = eng.open_receipts();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].case_id(), &case);
        assert_eq!(eng.next_deadline(), Some(TimestampMs::new(110)));
        same_on_replay(&eng, Gate::Allow);
    }

    #[test]
    fn each_case_awaits_its_own_observed_check() {
        let mut eng = engine(Gate::Allow);
        let (first, second) = (open(&mut eng, "1"), open(&mut eng, "2"));
        assert_eq!(eng.case_awaited_checks(&first), vec![awaited("1")]);
        assert_eq!(eng.case_awaited_checks(&second), vec![awaited("2")]);
        assert_eq!(eng.awaited_checks(), vec![awaited("1"), awaited("2")]);
        let check = CheckId::new("ci.green").unwrap();
        let passed = CheckOutcome::Passed;
        eng.observe_check(&check, &data("version", "1"), passed, None)
            .unwrap();
        assert_eq!(eng.case_awaited_checks(&first), Vec::new());
        assert_eq!(eng.case_awaited_checks(&second), vec![awaited("2")]);
        same_on_replay(&eng, Gate::Allow);
    }

    #[test]
    fn a_case_owes_a_role_that_has_no_seat() {
        let mut eng = engine(Gate::Allow);
        let owner = seat(&mut eng, "owner");
        let case = open(&mut eng, "1");
        let roles: Vec<_> = eng.debts(&case).iter().map(|d| d.role().clone()).collect();
        assert_eq!(roles, vec![RoleName::new("cos").unwrap()]);
        let no_cos = eng.seats().values().all(|s| s.role().as_str() != "cos");
        assert!(no_cos);
        assert_eq!(eng.seat_debts(&owner), Vec::new());
        same_on_replay(&eng, Gate::Allow);
    }
}
