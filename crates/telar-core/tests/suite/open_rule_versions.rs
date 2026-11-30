#[cfg(test)]
mod tests {
    use crate::fixture::fixture_store;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{StoredEntry, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::json;
    use telar_core::case::ReadScope;
    use telar_core::case::{Engine, EngineError, OpenCaseRequest, ReplayError, replay_from_store};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, NamespacedName, ProtocolName, StoredInstallationSpec,
        ValidatorRegistry,
    };
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;
    type Opened = (String, Vec<&'static str>);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Hooks {
        Absent,
        Send,
    }

    const MARKERS: [&str; 4] = [
        "links_bounds",
        "tracks_delivery",
        "send_origin",
        "blind_case_bound",
    ];
    const BLIND_CASE_BOUND: &[&str] = &["tracks_delivery", "send_origin", "blind_case_bound"];

    struct AllowAll;

    impl SendGate for AllowAll {
        fn decide(
            &mut self,
            _: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            Ok(SendVerdict::Allow)
        }
    }

    fn allow() -> Box<dyn SendGate> {
        Box::new(AllowAll)
    }

    fn spawning_spec(hooks: Hooks) -> String {
        let mut spec = json!({
            "format": "telar.spec/1", "name": "rule-versions", "governedBy": "ops",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "ans": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
                "d": {"kind": "struct", "fields": {}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "root": "outcome",
            "messages": {"brief": {"payload": "ans", "template": "{{text}}", "ack": {"kind": "none"}}},
            "protocols": {
                "outcome": {
                    "states": ["open", "running", "done"], "start": "open", "final": ["done"],
                    "data": "d", "children": ["reading"],
                    "steps": [
                        {"name": "spawn", "from": "open", "to": "running", "needs": [],
                         "then": [{"kind": "open-child", "protocol": "reading", "forRole": "lead", "dataMap": {}}]},
                        {"name": "end", "from": "running", "to": "done",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": []}
                    ]
                },
                "reading": {
                    "states": ["open", "asked", "done"], "start": "open", "final": ["done"],
                    "data": "d", "children": [], "roleViews": {"lead": {"view": "blind"}},
                    "steps": [
                        {"name": "brief", "from": "open", "to": "asked", "needs": [],
                         "then": [{"kind": "emit-message", "messageKind": "brief",
                                   "payloadMap": {"text": {"$literal": "read"}}, "toRole": "lead"}]},
                        {"name": "judge", "from": "asked", "to": "done",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        });
        if hooks == Hooks::Send {
            spec["hooks"] = json!({"send": "guild.send"});
        }
        spec.to_string()
    }

    fn spawned(hooks: Hooks) -> Eng {
        let spec = StoredInstallationSpec::from_json_str(&spawning_spec(hooks)).unwrap();
        let mut eng = Engine::new(
            spec.admit().unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), (hooks == Hooks::Send).then(allow)),
        )
        .unwrap();
        let opened = append_open(&mut eng, "outcome", DataMap::new());
        let opens = opened_markers(&eng.store().read_all().unwrap());
        assert_eq!(
            opens.len(),
            2,
            "one batch opens the outcome and its reading"
        );
        assert_eq!(opened, CaseId::new("c-000001").unwrap());
        eng
    }

    fn reopen(store: MemoryTrailStore) -> Result<Eng, EngineError> {
        let clock = ManualClock::new(TimestampMs::new(200));
        let gate = |hook: Option<&NamespacedName>| Ok::<_, GateError>(hook.map(|_| allow()));
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), gate);
        Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins)
    }

    fn both_paths_accept(store: &MemoryTrailStore) -> Eng {
        replay_from_store(store, &ValidatorRegistry::new()).unwrap();
        reopen(store.clone()).unwrap()
    }

    fn both_paths_refuse(store: &MemoryTrailStore) -> [ReplayError; 2] {
        let replayed = replay_from_store(store, &ValidatorRegistry::new()).unwrap_err();
        let Err(EngineError::Replay(reopened)) = reopen(store.clone()).map(drop) else {
            panic!("reopening must fail replay");
        };
        [replayed, reopened]
    }

    fn append_open(eng: &mut Eng, protocol: &str, data: DataMap) -> CaseId {
        let req = OpenCaseRequest {
            protocol: ProtocolName::new(protocol).unwrap(),
            parent: None,
            for_role: None,
            scope: None,
            data,
        };
        eng.open_case_with(req).unwrap().case_id
    }

    fn opened_markers(entries: &[StoredEntry]) -> Vec<Opened> {
        let opens = entries.iter().filter(|e| e.kind == "case-opened");
        let marked = |e: &StoredEntry| {
            let ExactJson::Object(payload) = &e.payload else {
                panic!("case-opened payload is an object");
            };
            let on = |m: &&str| payload.get(*m) == Some(&ExactJson::Bool(true));
            (
                e.batch_id.clone(),
                MARKERS.iter().copied().filter(on).collect(),
            )
        };
        opens.map(marked).collect()
    }

    fn without(store: &MemoryTrailStore, nth_open: usize, marker: &str) -> MemoryTrailStore {
        let mut entries = store.read_all().unwrap();
        let open = entries.iter_mut().filter(|e| e.kind == "case-opened");
        let entry = open.into_iter().nth(nth_open).unwrap();
        let ExactJson::Object(payload) = &mut entry.payload else {
            panic!("case-opened payload is an object");
        };
        assert_eq!(payload.remove(marker), Some(ExactJson::Bool(true)));
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    fn head(value: &str) -> DataMap {
        DataMap::from([(String::from("head"), ExactJson::String(value.to_owned()))])
    }

    fn appends_a_current_open(raw: &str, protocol: &str, data: DataMap) {
        let mut eng = both_paths_accept(&fixture_store(raw));
        let before = opened_markers(&eng.store().read_all().unwrap()).len();
        append_open(&mut eng, protocol, data);
        let after = opened_markers(&eng.store().read_all().unwrap());
        let (_, appended) = &after[before];
        let linked = appended.first() == Some(&"links_bounds");
        assert_eq!(&appended[usize::from(linked)..], BLIND_CASE_BOUND);
        both_paths_accept(eng.store());
    }

    fn assert_versions(raw: &str, expected: &[&[&str]]) {
        let store = fixture_store(raw);
        let recorded = opened_markers(store.entries());
        let markers: Vec<&[&str]> = recorded.iter().map(|(_, m)| m.as_slice()).collect();
        assert_eq!(markers, expected);
    }

    #[test]
    fn a_batch_whose_opens_disagree_on_blind_case_bound_fails_both_replay_paths() {
        let eng = spawned(Hooks::Absent);
        let store = eng.store();
        let child = without(store, 1, "blind_case_bound");
        for err in both_paths_refuse(&child) {
            let mixed = matches!(&err, ReplayError::MixedOpenMarkers { batch_id } if batch_id == "b-000001");
            assert!(mixed, "{err:?}");
        }
        both_paths_accept(store);
        let parent = without(store, 0, "blind_case_bound");
        for err in both_paths_refuse(&parent) {
            assert!(
                matches!(err, ReplayError::MixedOpenMarkers { .. }),
                "{err:?}"
            );
        }
    }

    #[test]
    fn a_blind_case_bound_open_without_send_origin_fails_both_replay_paths() {
        let eng = spawned(Hooks::Send);
        let forged = without(eng.store(), 1, "send_origin");
        for err in both_paths_refuse(&forged) {
            let ReplayError::UnwrittenOpenMarkers { case_id, markers } = &err else {
                panic!("{err:?}");
            };
            assert_eq!(case_id, "c-000002");
            assert_eq!(markers, "{tracks_delivery, blind_case_bound}");
        }
        both_paths_accept(eng.store());
    }

    #[test]
    fn unmarked_writer_trail_replays_and_appends_marked_opens() {
        let raw = include_str!("../fixtures/t8a-pre-legacy-bound-trail.json");
        assert_versions(raw, &[&[], &[]]);
        appends_a_current_open(raw, "outcome", head("c"));
    }

    #[test]
    fn linked_bounds_writer_trail_replays_and_appends_marked_opens() {
        let raw = include_str!("../fixtures/t8a-linked-bounds-writer-trail.json");
        assert_versions(raw, &[&["links_bounds"], &[], &[]]);
        appends_a_current_open(raw, "outcome", head("h3"));
    }

    #[test]
    fn tracked_delivery_writer_trail_replays_and_appends_marked_opens() {
        let raw = include_str!("../fixtures/t6a-pre-origin-delivery-trail.json");
        assert_versions(raw, &[&["tracks_delivery"]]);
        appends_a_current_open(raw, "p", DataMap::new());
    }

    #[test]
    fn send_origin_writer_trail_replays_and_appends_marked_opens() {
        let raw = include_str!("../fixtures/pre-blind-rule-trail.json");
        let origin: &[&str] = &["tracks_delivery", "send_origin"];
        assert_versions(raw, &[origin, origin, origin]);
        appends_a_current_open(raw, "outcome", DataMap::new());
    }

    #[test]
    fn blind_case_bound_writer_trail_replays_on_both_paths() {
        let eng = spawned(Hooks::Send);
        let opens = opened_markers(&eng.store().read_all().unwrap());
        let batch = String::from("b-000001");
        assert_eq!(
            opens,
            [
                (batch.clone(), BLIND_CASE_BOUND.to_vec()),
                (batch, BLIND_CASE_BOUND.to_vec())
            ]
        );
        both_paths_accept(eng.store());
    }
}
