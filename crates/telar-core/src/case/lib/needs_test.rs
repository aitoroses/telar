use core::cell::Cell;

thread_local! {
    static SLOT_VISITS: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn note_slot_visit() {
    SLOT_VISITS.with(|c| c.set(c.get().saturating_add(1)));
}

#[cfg(test)]
mod tests {
    use super::SLOT_VISITS;
    use crate::case::Engine;
    use crate::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry,
    };
    use crate::seat::SeatKey;
    use crate::trail::MemoryTrailStore;
    use crate::world::{ManualClock, NoEvaluators, TimestampMs};
    use core::cell::Cell;

    const SLOT_SPEC: &str = r#"{
        "format": "telar.spec/1",
        "name": "slot-visit-proof",
        "schemas": {"empty": {"kind": "struct", "fields": {}}},
        "classes": {},
        "roles": {"worker": {"view": "all"}},
        "checks": {}, "actions": {}, "messages": {},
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
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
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
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
                ]
            },
            "plain": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "finish", "from": "open", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
                ]
            }
        },
        "roster": {"seating": {}, "bindings": {"worker": {"by": "all"}}, "caps": {}, "grants": {}, "slots": {"build": 1, "other": 1}}
    }"#;

    fn spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(SLOT_SPEC)
            .unwrap()
            .admit()
            .unwrap()
    }

    type MemEngine = Engine<MemoryTrailStore, ManualClock>;

    fn seed(unrelated_pairs: usize) -> (MemEngine, CaseId, CaseId) {
        let mut eng = Engine::new(
            spec(),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap();
        let work = ProtocolName::new("work").unwrap();
        let occupant = eng.open_case(&work, DataMap::new()).unwrap().case_id;
        let waiter = eng.open_case(&work, DataMap::new()).unwrap().case_id;
        let other = ProtocolName::new("other").unwrap();
        let plain = ProtocolName::new("plain").unwrap();
        for _ in 0..unrelated_pairs {
            eng.open_case(&other, DataMap::new()).unwrap();
            eng.open_case(&plain, DataMap::new()).unwrap();
        }
        (eng, occupant, waiter)
    }

    fn count_visits(work: impl FnOnce()) -> u64 {
        SLOT_VISITS.with(|c| c.set(0));
        work();
        SLOT_VISITS.with(Cell::get)
    }

    #[test]
    fn slot_occupancy_and_awaited_peer_candidate_visits_do_not_grow_with_unrelated_cases() {
        let (eng_small, occ_s, wait_s) = seed(0);
        let (mut eng_large, occ_l, wait_l) = seed(50);

        let small_progress = count_visits(|| {
            assert!(eng_small.case_progress(&wait_s).is_some());
        });
        let large_progress = count_visits(|| {
            assert!(eng_large.case_progress(&wait_l).is_some());
        });
        assert!(small_progress > 0);
        assert_eq!(large_progress, small_progress);

        let small_awaited = count_visits(|| {
            let aw = eng_small.awaited_cases(&wait_s);
            assert!(aw.contains(&occ_s));
        });
        let large_awaited = count_visits(|| {
            let aw = eng_large.awaited_cases(&wait_l);
            assert!(aw.contains(&occ_l));
        });
        assert!(small_awaited > 0);
        assert_eq!(large_awaited, small_awaited);

        let work = ProtocolName::new("work").unwrap();
        let third_waiter = eng_large.open_case(&work, DataMap::new()).unwrap().case_id;
        let after_third = count_visits(|| {
            let aw = eng_large.awaited_cases(&third_waiter);
            assert!(aw.contains(&occ_l));
        });
        assert!(after_third > large_awaited);
    }
}
