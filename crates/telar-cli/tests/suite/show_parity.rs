#[cfg(test)]
mod tests {
    use core::slice;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::env;
    use std::io::{self, Write};
    use std::num::NonZeroUsize;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use telar_core::case::{
        ActionOutcome, ActiveProjectionHead, ActiveProjectionInputs, AwaitedCheck, CaseMove,
        DebtSubject, Engine, EngineError, OpenCaseRequest, ReadScope, ReplayedWorld, SeatFilter,
        SeatProjection, SendMessageRequest, replay_from_store_with, replay_view_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CasesSpec, DataMap, ExactJson, FactId, FieldName, InstallationSpec,
        MessageKindName, NonEmptyString, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{Principal, SeatId, SeatKey, SeatPhase, ViewKind};
    use telar_core::trail::{StoredSpecArtifact, TrailStore, WaitTarget};
    use telar_core::world::{
        EvaluatorRegistry, GateError, GrantIssuer, ManualClock, PowerKind, SendGate, SendInput,
        SendVerdict, TimestampMs,
    };
    use telar_powers::files::FilesPower;
    use telar_scenario::explore::{ProjectedStranded, stranded_cases};
    use telar_scenario::runner::{build_view_store, select_on_view_store};
    use telar_scratch::scratch;
    use telar_std::{register_evaluators, register_validators};
    use telar_store::sqlite::SqliteTrailStore;
    use telar_view::build::{ShowInputs, ShowMode, show};
    use telar_view::layout::{Layout, Toggle};
    use telar_view::render;

    type TestEngine = Engine<SqliteTrailStore, ManualClock>;

    fn default_validators() -> ValidatorRegistry {
        let mut reg = ValidatorRegistry::new();
        register_validators(&mut reg);
        reg
    }

    fn default_evaluators() -> EvaluatorRegistry {
        let mut reg = EvaluatorRegistry::new();
        register_evaluators(&mut reg);
        reg
    }

    fn files_power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn dm(entries: &[(&str, Value)]) -> DataMap {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn show_json_and_text(
        world: &ReplayedWorld,
        seat_id: &SeatId,
        now: TimestampMs,
    ) -> (String, String) {
        let doc = show(&ShowInputs {
            instance: String::from("parity"),
            world,
            seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        });
        let json_out = serde_json::to_string(&doc).unwrap();
        let lay = Layout {
            width: Some(100),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let text_out = doc.as_ref().map_or_else(String::new, |d| {
            render::plain(&render::show(d, &lay, ShowMode::Compact))
        });
        (json_out, text_out)
    }

    fn show_json(world: &ReplayedWorld, seat_id: &SeatId, now: TimestampMs) -> String {
        show_json_and_text(world, seat_id, now).0
    }

    fn answer(
        engine: &mut Engine<SqliteTrailStore, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
        payload: &DataMap,
    ) {
        let admitted = engine
            .admit_answer(case_id, seat_id, DebtSubject::State, payload)
            .unwrap();
        engine.submit_answer(seat_id, admitted).unwrap();
    }

    const SPEC_V1: &str = r#"{
        "format":"telar.spec/1","name":"parity-test","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "parent-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"string"}},"after":{"schema":{"kind":"array","item":{"kind":"string","brand":"CaseRef"}},"optional":true}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Loop":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},"Advance":{"kind":"struct","fields":{}},"Finish":{"kind":"struct","fields":{}}}},
            "child-data":{"kind":"struct","fields":{"label":{"schema":{"kind":"string"}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead","owner"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all","guide":"Lead guide v1"},"owner":{"view":"lineage","guide":"Owner guide v1"},"worker":{"view":"blind","guide":"Worker guide v1"}},
        "checks":{},"actions":{},
        "messages":{
            "ping":{"payload":"note","template":"{{text}}","ack":{"kind":"read","within":60000,"onMiss":[{"kind":"redeliver"}]}},
            "ask":{"payload":"note","template":"{{text}}","ack":{"kind":"answer","shape":"note","within":60000,"onMiss":[{"kind":"redeliver"}]}}
        },
        "protocols":{
            "parent":{
                "states":["open","waiting","done"],"start":"open","final":["done"],
                "data":"parent-data","children":["child"],
                "steps":[
                    {"name":"loop","from":"open","to":"open","bound":{"max":3,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Loop"]}],"then":[]},
                    {"name":"advance","from":"open","to":"waiting","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Advance"]}],"then":[]},
                    {"name":"finish","from":"waiting","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Finish"]},{"kind":"cases-ended","field":"after"}],"then":[]},
                    {"name":"owner-finish","from":"waiting","to":"done","needs":[{"kind":"answer","roles":["owner"],"shape":"choice","variants":["Finish"]}],"then":[]}
                ]
            },
            "child":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"child-data","children":[],
                "steps":[{"name":"complete","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"owner":{"by":"field","field":"area"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    const SPEC_V2: &str = r#"{
        "format":"telar.spec/1","name":"parity-test","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "parent-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"string"}},"after":{"schema":{"kind":"array","item":{"kind":"string","brand":"CaseRef"}},"optional":true}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Loop":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},"Advance":{"kind":"struct","fields":{}},"Finish":{"kind":"struct","fields":{}}}},
            "child-data":{"kind":"struct","fields":{"label":{"schema":{"kind":"string"}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead","owner"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all","guide":"Lead guide v2 extended"},"owner":{"view":"lineage","guide":"Owner guide v2 extended"},"worker":{"view":"blind","guide":"Worker guide v2 extended"}},
        "checks":{},"actions":{},
        "messages":{
            "ping":{"payload":"note","template":"{{text}}","ack":{"kind":"read","within":60000,"onMiss":[{"kind":"redeliver"}]}},
            "ask":{"payload":"note","template":"{{text}}","ack":{"kind":"answer","shape":"note","within":60000,"onMiss":[{"kind":"redeliver"}]}}
        },
        "protocols":{
            "parent":{
                "states":["open","waiting","done"],"start":"open","final":["done"],
                "data":"parent-data","children":["child"],
                "steps":[
                    {"name":"loop","from":"open","to":"open","bound":{"max":3,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Loop"]}],"then":[]},
                    {"name":"advance","from":"open","to":"waiting","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Advance"]}],"then":[]},
                    {"name":"finish","from":"waiting","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Finish"]},{"kind":"cases-ended","field":"after"}],"then":[]},
                    {"name":"owner-finish","from":"waiting","to":"done","needs":[{"kind":"answer","roles":["owner"],"shape":"choice","variants":["Finish"]}],"then":[]}
                ]
            },
            "child":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"child-data","children":[],
                "steps":[{"name":"complete","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"owner":{"by":"field","field":"area"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    fn spec(raw: &str) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(raw)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn new_engine(dir: &Path, raw_spec: &str) -> Engine<SqliteTrailStore, ManualClock> {
        let power = files_power(dir);
        let store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        Engine::new(
            spec(raw_spec),
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            default_validators(),
            (Box::new(default_evaluators()), None),
        )
        .unwrap()
    }

    fn assert_all_seats_parity(store: &SqliteTrailStore, now: TimestampMs) -> usize {
        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let full = replay_from_store_with(store, &validators, &mut evaluators).unwrap();
        for seat_id in full.seats().keys() {
            let inputs = store
                .read_active_projection(Some(seat_id.as_str()))
                .unwrap();
            let proj =
                SeatProjection::from_active_inputs(inputs, &[], (&validators, &mut evaluators))
                    .unwrap();
            assert!(proj.state().0.batch_state_is_clear());
            let projected = proj
                .build_world_for_seats(slice::from_ref(seat_id), (&validators, &mut evaluators));
            assert_eq!(projected.pending_actions(), full.pending_actions());
            assert_eq!(
                show_json_and_text(&projected, seat_id, now),
                show_json_and_text(&full, seat_id, now),
                "ShowDoc mismatch for seat {seat_id}"
            );
        }
        full.seats().len()
    }

    fn open_parent(engine: &mut Engine<SqliteTrailStore, ManualClock>, data: DataMap) -> CaseId {
        engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("parent").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data,
            })
            .unwrap()
            .case_id
    }

    fn open_child(
        engine: &mut Engine<SqliteTrailStore, ManualClock>,
        parent: &CaseId,
        label: &str,
    ) -> (CaseId, SeatId) {
        let child = engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("child").unwrap(),
                parent: Some(parent.clone()),
                for_role: None,
                scope: None,
                data: dm(&[("label", json!(label))]),
            })
            .unwrap()
            .case_id;
        let seat = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: child.clone(),
                },
            )
            .unwrap()
            .seat_id;
        (child, seat)
    }

    fn build_active_blind_fixture(dir: &Path) -> (TestEngine, Vec<SeatId>) {
        let mut engine = new_engine(dir, SPEC_V1);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let owner = engine
            .bind_seat(
                RoleName::new("owner").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("area").unwrap(),
                    value: NonEmptyString::new("alpha").unwrap(),
                },
            )
            .unwrap()
            .seat_id;
        let dep = open_parent(&mut engine, dm(&[("area", json!("alpha"))]));
        answer(&mut engine, &dep, &lead, &dm(&[("_tag", json!("Advance"))]));
        answer(&mut engine, &dep, &owner, &dm(&[("_tag", json!("Finish"))]));

        let parent = open_parent(
            &mut engine,
            dm(&[("area", json!("alpha")), ("after", json!([dep.as_str()]))]),
        );
        engine.clock_mut().set(TimestampMs::new(2_000));
        answer(
            &mut engine,
            &parent,
            &lead,
            &dm(&[("_tag", json!("Loop")), ("text", json!("self"))]),
        );
        engine.clock_mut().set(TimestampMs::new(3_000));
        answer(
            &mut engine,
            &parent,
            &lead,
            &dm(&[("_tag", json!("Advance"))]),
        );
        let (open_worker, closed_worker) = add_fixture_children(&mut engine, &parent, &lead);
        (engine, vec![lead, owner, open_worker, closed_worker])
    }

    fn add_fixture_children(
        engine: &mut TestEngine,
        parent: &CaseId,
        lead: &SeatId,
    ) -> (SeatId, SeatId) {
        let (closed_kid, closed_worker) = open_child(engine, parent, "done-kid");
        send_msg(engine, &closed_kid, lead, "ask", "open-ack-on-closed");
        answer(engine, &closed_kid, &closed_worker, &dm(&[]));
        let (cancel_kid, _) = open_child(engine, parent, "cancel-kid");
        engine
            .cancel_case(&cancel_kid, String::from("cancelled"))
            .unwrap();
        let (open_kid, open_worker) = open_child(engine, parent, "open-kid");
        let waiting_case = open_parent(engine, dm(&[("area", json!("alpha"))]));
        engine
            .record_wait(
                &waiting_case,
                lead,
                vec![WaitTarget::Case {
                    case_id: open_kid.clone(),
                }],
                None,
            )
            .unwrap();
        send_msg(engine, &open_kid, lead, "ping", "unread-msg");
        (open_worker, closed_worker)
    }

    fn send_msg(
        engine: &mut Engine<SqliteTrailStore, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
        kind: &str,
        text: &str,
    ) -> FactId {
        let entries = engine
            .send_message(SendMessageRequest {
                case_id: case_id.clone(),
                seat_id: seat_id.clone(),
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new(kind).unwrap(),
                payload: dm(&[("text", json!(text))]),
            })
            .unwrap();
        entries[0].id().clone()
    }

    #[test]
    fn show_parity_fixture_active_and_blind_seats() {
        let dir = scratch("show-parity-active-blind").unwrap();
        let (engine, active_seats) = build_active_blind_fixture(&dir);
        let store = engine.store();
        let now = TimestampMs::new(9_000);
        assert!(assert_all_seats_parity(store, now) >= 5);

        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let proj = SeatProjection::from_active_inputs(
            store.read_active_projection(None).unwrap(),
            &[],
            (&validators, &mut evaluators),
        )
        .unwrap();
        let active_world =
            proj.build_world_for_seats(&active_seats, (&validators, &mut evaluators));
        let full = replay_from_store_with(store, &validators, &mut evaluators).unwrap();
        for sid in &active_seats {
            assert_eq!(
                show_json(&active_world, sid, now),
                show_json(&full, sid, now)
            );
        }

        let bad = ActiveProjectionInputs {
            head: ActiveProjectionHead {
                first_fact_id: None,
                last_seq: 0,
                last_fact_id: None,
            },
            entries: Vec::new(),
            spec_artifacts: vec![StoredSpecArtifact {
                cases_hash: String::from("not-a-hash"),
                canonical_json: String::from("{}"),
                stored_at_ms: 0,
            }],
            rules_artifacts: Vec::new(),
        };
        assert!(
            SeatProjection::from_active_inputs(bad, &[], (&validators, &mut evaluators)).is_err()
        );
    }

    #[test]
    fn show_parity_fixture_closed_seats_and_upcasts() {
        let dir = scratch("show-parity-closed-upcasts").unwrap();
        let mut engine = new_engine(&dir, SPEC_V1);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let closed_owner = engine
            .bind_seat(
                RoleName::new("owner").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("area").unwrap(),
                    value: NonEmptyString::new("alpha").unwrap(),
                },
            )
            .unwrap()
            .seat_id;
        let c1 = open_parent(&mut engine, dm(&[("area", json!("alpha"))]));
        let (kid, closed_worker) = open_child(&mut engine, &c1, "k1");
        answer(&mut engine, &kid, &closed_worker, &dm(&[]));
        engine.close_seat(&closed_worker).unwrap();
        answer(&mut engine, &c1, &lead, &dm(&[("_tag", json!("Advance"))]));
        answer(
            &mut engine,
            &c1,
            &closed_owner,
            &dm(&[("_tag", json!("Finish"))]),
        );
        engine.close_seat(&closed_owner).unwrap();

        engine.adopt_spec(spec(SPEC_V2), None).unwrap();
        let c2 = open_parent(&mut engine, dm(&[("area", json!("beta"))]));
        answer(&mut engine, &c2, &lead, &dm(&[("_tag", json!("Advance"))]));
        assert_eq!(
            assert_all_seats_parity(engine.store(), TimestampMs::new(5_000)),
            3
        );
    }

    const BOUND_ACTION_SPEC: &str = r#"{
        "format":"telar.spec/1","name":"bound-action","root":"work",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "choice":{"kind":"union","tag":"_tag","variants":{
                "Reopen":{"kind":"struct","fields":{}},
                "Escalate":{"kind":"struct","fields":{}},
                "Ping":{"kind":"struct","fields":{}},
                "Run":{"kind":"struct","fields":{}},
                "Done":{"kind":"struct","fields":{}}
            }}
        },
        "classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all"}},
        "checks":{},"actions":{"act.run":{"input":"empty","output":"empty"}},"messages":{},
        "protocols":{"work":{
            "states":["open","escalated","done"],"start":"open","final":["escalated","done"],
            "data":"empty","children":[],
            "steps":[
                {"name":"reopen","from":"open","to":"open","bound":{"max":2,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Reopen"]}],"then":[]},
                {"name":"escalate","from":"open","to":"escalated","needs":[{"kind":"bound-reached","step":"reopen"},{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Escalate"]}],"then":[]},
                {"name":"ping","from":"open","to":"open","bound":{"max":1,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Ping"]}],"then":[]},
                {"name":"run","from":"open","to":"open","bound":{"max":2,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Run"]}],"then":[{"kind":"call-action","action":"act.run","args":{}}]},
                {"name":"done","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Done"]}],"then":[]}
            ]
        }},
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}
    }"#;

    const EVOLVE_V1: &str = r#"{
        "format":"telar.spec/1","name":"evolve","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "pdata":{"kind":"struct","fields":{"area":{"schema":{"kind":"string"}}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Legacy":{"kind":"struct","fields":{}},"Finish":{"kind":"struct","fields":{}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead","owner"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all"},"owner":{"view":"lineage"},"watcher":{"view":"lineage"},"worker":{"view":"blind"}},
        "checks":{},"actions":{},
        "messages":{"old-ask":{"payload":"note","template":"{{text}}","ack":{"kind":"answer","shape":"note","within":60000,"onMiss":[{"kind":"redeliver"}]}}},
        "protocols":{
            "parent":{
                "states":["open","mid","done"],"start":"open","final":["done"],
                "data":"pdata","children":["child"],
                "steps":[
                    {"name":"v1-only","from":"open","to":"mid","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Legacy"]}],"then":[]},
                    {"name":"finish","from":"mid","to":"done","needs":[{"kind":"answer","roles":["owner"],"shape":"choice","variants":["Finish"]}],"then":[]}
                ]
            },
            "child":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"empty","children":[],
                "steps":[{"name":"done","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"owner":{"by":"field","field":"area"},"watcher":{"by":"ancestor","protocol":"parent"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    const EVOLVE_V2: &str = r#"{
        "format":"telar.spec/1","name":"evolve","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "pdata":{"kind":"struct","fields":{"area":{"schema":{"kind":"string"}}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Modern":{"kind":"struct","fields":{}},"Finish":{"kind":"struct","fields":{}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead","owner"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all"},"owner":{"view":"lineage"},"watcher":{"view":"lineage"},"worker":{"view":"blind"}},
        "checks":{},"actions":{},
        "messages":{"old-ask":{"payload":"note","template":"{{text}}","ack":{"kind":"none"}}},
        "protocols":{
            "parent":{
                "states":["open","mid","done"],"start":"open","final":["done"],
                "data":"pdata","children":["child"],
                "steps":[
                    {"name":"v2-only","from":"open","to":"mid","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Modern"]}],"then":[]},
                    {"name":"finish","from":"mid","to":"done","needs":[{"kind":"answer","roles":["owner"],"shape":"choice","variants":["Finish"]}],"then":[]}
                ]
            },
            "child":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"empty","children":[],
                "steps":[{"name":"done","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"owner":{"by":"field","field":"area"},"watcher":{"by":"ancestor","protocol":"parent"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    fn assert_active_parity(
        store: &SqliteTrailStore,
        seats: &[SeatId],
        now: TimestampMs,
    ) -> ReplayedWorld {
        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let full = replay_from_store_with(store, &validators, &mut evaluators).unwrap();
        let inputs = store.read_active_projection(None).unwrap();
        let proj = SeatProjection::from_active_inputs(inputs, &[], (&validators, &mut evaluators))
            .unwrap();
        assert!(proj.state().0.batch_state_is_clear());
        let world = proj.build_world_for_seats(seats, (&validators, &mut evaluators));
        assert_eq!(world.pending_actions(), full.pending_actions());
        for sid in seats {
            assert_eq!(
                show_json(&world, sid, now),
                show_json(&full, sid, now),
                "ActiveSeats ShowDoc mismatch for seat {sid}"
            );
        }
        world
    }

    fn hit_bound(engine: &mut TestEngine, case_id: &CaseId, seat_id: &SeatId, payload: &DataMap) {
        let admitted = engine
            .admit_answer(case_id, seat_id, DebtSubject::State, payload)
            .unwrap();
        assert!(matches!(
            engine.submit_answer(seat_id, admitted),
            Err(EngineError::BoundReached { .. })
        ));
    }

    #[test]
    fn show_parity_fixture_bounds_actions_and_tampered_cache() {
        let dir = scratch("show-parity-bounds-actions").unwrap();
        let mut engine = new_engine(&dir, BOUND_ACTION_SPEC);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let cid = open_work(&mut engine);
        let now = TimestampMs::new(5_000);
        answer(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Reopen"))]));
        answer(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Reopen"))]));
        hit_bound(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Reopen"))]));
        let linked = assert_active_parity(engine.store(), slice::from_ref(&lead), now);
        assert!(!show_json(&linked, &lead, now).contains("\"Hold\""));
        assert!(show_json(&linked, &lead, now).contains("Escalate"));

        answer(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Ping"))]));
        hit_bound(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Ping"))]));
        let unlinked = assert_active_parity(engine.store(), slice::from_ref(&lead), now);
        assert!(show_json(&unlinked, &lead, now).contains("\"Hold\""));
        answer(
            &mut engine,
            &cid,
            &lead,
            &dm(&[("_tag", json!("Hold")), ("rationale", json!("keep"))]),
        );
        assert_all_seats_parity(engine.store(), now);

        answer(&mut engine, &cid, &lead, &dm(&[("_tag", json!("Run"))]));
        let req = assert_active_parity(engine.store(), slice::from_ref(&lead), now)
            .pending_actions()[0]
            .request()
            .clone();
        let ok = ActionOutcome::Succeeded {
            output: ExactJson::Object(DataMap::new()),
            evidence: None,
        };
        engine.record_action_result(&cid, &req, ok).unwrap();
        assert_active_parity(engine.store(), slice::from_ref(&lead), now);
        let cid2 = open_work(&mut engine);
        answer(&mut engine, &cid2, &lead, &dm(&[("_tag", json!("Ping"))]));
        hit_bound(&mut engine, &cid2, &lead, &dm(&[("_tag", json!("Ping"))]));
        answer(
            &mut engine,
            &cid2,
            &lead,
            &dm(&[("_tag", json!("Abort")), ("reason", json!("stop"))]),
        );
        assert_active_parity(engine.store(), slice::from_ref(&lead), now);
        assert_tampered_spec_rejected(engine.store());
    }

    fn open_work(engine: &mut TestEngine) -> CaseId {
        engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("work").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: dm(&[]),
            })
            .unwrap()
            .case_id
    }

    const FINAL_ACTION_SPEC: &str = r#"{
        "format":"telar.spec/1","name":"final-action","root":"work",
        "schemas":{"empty":{"kind":"struct","fields":{}}},
        "classes":{},
        "roles":{"worker":{"view":"blind"}},
        "checks":{},"actions":{"act.run":{"input":"empty","output":"empty"}},"messages":{},
        "protocols":{"work":{
            "states":["open","done"],"start":"open","final":["done"],
            "data":"empty","children":[],
            "steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[{"kind":"call-action","action":"act.run","args":{}}]}]
        }},
        "roster":{"seating":{},"bindings":{"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    #[test]
    fn show_parity_fixture_final_action() {
        let dir = scratch("show-parity-final-action").unwrap();
        let mut engine = new_engine(&dir, FINAL_ACTION_SPEC);
        let c1 = open_work(&mut engine);
        let w1 = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: c1.clone(),
                },
            )
            .unwrap()
            .seat_id;
        let c2 = open_work(&mut engine);
        let w2 = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case { case_id: c2 },
            )
            .unwrap()
            .seat_id;
        answer(&mut engine, &c1, &w1, &dm(&[]));
        engine.close_seat(&w1).unwrap();
        let now = TimestampMs::new(6_000);
        assert_all_seats_parity(engine.store(), now);
        let active = assert_active_parity(engine.store(), slice::from_ref(&w2), now);
        assert_eq!(active.pending_actions().len(), 1);
        assert_eq!(active.pending_actions()[0].action().as_str(), "act.run");
        let req = active.pending_actions()[0].request().clone();
        let ok = ActionOutcome::Succeeded {
            output: ExactJson::Object(DataMap::new()),
            evidence: None,
        };
        engine.record_action_result(&c1, &req, ok).unwrap();
        assert_all_seats_parity(engine.store(), now);
        assert_eq!(
            assert_active_parity(engine.store(), slice::from_ref(&w2), now).pending_actions(),
            &[]
        );
    }

    #[test]
    fn show_parity_fixture_no_case_after_adoption() {
        let now = TimestampMs::new(7_000);
        for (idx, (first, second)) in [(SPEC_V1, SPEC_V2), (SPEC_V2, SPEC_V1)]
            .into_iter()
            .enumerate()
        {
            let dir = scratch(&format!("show-parity-no-case-adopt-{idx}")).unwrap();
            let mut engine = new_engine(&dir, first);
            engine.adopt_spec(spec(second), None).unwrap();
            let lead = engine
                .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            assert_eq!(assert_all_seats_parity(engine.store(), now), 1);
            assert_active_parity(engine.store(), slice::from_ref(&lead), now);
        }
    }

    fn assert_tampered_spec_rejected(store: &SqliteTrailStore) {
        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let full = replay_from_store_with(store, &validators, &mut evaluators).unwrap();
        let known: Vec<CasesSpec> = full.specs().values().cloned().collect();
        let mut tampered = store.read_active_projection(None).unwrap();
        tampered.spec_artifacts[0].canonical_json = String::from("{\"tampered\":true}");
        assert!(
            SeatProjection::from_active_inputs(tampered, &known, (&validators, &mut evaluators))
                .is_err()
        );
    }

    #[test]
    fn show_parity_fixture_older_specs_ancestor_and_all_closed() {
        let dir = scratch("show-parity-older-specs-ancestor").unwrap();
        let mut engine = new_engine(&dir, EVOLVE_V1);
        let (lead, owner) = bind_lead_and_owner(&mut engine, "a1");
        let p = open_parent(&mut engine, dm(&[("area", json!("a1"))]));
        let watcher = engine
            .bind_seat(
                RoleName::new("watcher").unwrap(),
                SeatKey::Ancestor {
                    protocol: ProtocolName::new("parent").unwrap(),
                    case_id: p.clone(),
                },
            )
            .unwrap()
            .seat_id;
        let (kid, worker) = open_child_empty(&mut engine, &p);
        let msg_id = send_msg(&mut engine, &kid, &lead, "old-ask", "still-owed-on-v1");
        answer(&mut engine, &kid, &worker, &dm(&[]));
        engine.record_read(&kid, &worker, &msg_id).unwrap();
        answer(&mut engine, &p, &lead, &dm(&[("_tag", json!("Legacy"))]));

        engine.adopt_spec(spec(EVOLVE_V2), None).unwrap();
        engine.move_cases(&[CaseMove::plain(p.clone())]).unwrap();
        let now = TimestampMs::new(8_000);
        assert_all_seats_parity(engine.store(), now);
        let world = assert_active_parity(
            engine.store(),
            &[lead.clone(), owner.clone(), watcher.clone(), worker.clone()],
            now,
        );
        assert!(
            world
                .seat_debts(&worker)
                .iter()
                .any(|d| d.case_id() == &kid)
        );
        assert!(show_json(&world, &worker, now).contains("\"unread\":[]"));

        answer(&mut engine, &p, &owner, &dm(&[("_tag", json!("Finish"))]));
        engine.close_seat(&watcher).unwrap();
        engine.close_seat(&worker).unwrap();
        assert_all_seats_parity(engine.store(), now);
        assert_active_parity(engine.store(), &[lead, owner], now);
    }

    fn bind_lead_and_owner(engine: &mut TestEngine, area: &str) -> (SeatId, SeatId) {
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let owner = engine
            .bind_seat(
                RoleName::new("owner").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("area").unwrap(),
                    value: NonEmptyString::new(area).unwrap(),
                },
            )
            .unwrap()
            .seat_id;
        (lead, owner)
    }

    fn open_child_empty(engine: &mut TestEngine, parent: &CaseId) -> (CaseId, SeatId) {
        let kid = engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("child").unwrap(),
                parent: Some(parent.clone()),
                for_role: None,
                scope: None,
                data: dm(&[]),
            })
            .unwrap()
            .case_id;
        let seat = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: kid.clone(),
                },
            )
            .unwrap()
            .seat_id;
        (kid, seat)
    }

    #[test]
    fn show_parity_fixture_head_and_snapshot_isolation() {
        let dir = scratch("show-parity-head-isolation").unwrap();
        let mut engine = new_engine(&dir, SPEC_V1);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = open_parent(&mut engine, dm(&[("area", json!("a1"))]));
        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let all = engine.store().read_all().unwrap();
        let inputs = engine.store().read_active_projection(None).unwrap();
        let proj =
            SeatProjection::from_active_inputs(inputs.clone(), &[], (&validators, &mut evaluators))
                .unwrap();
        let (reducer, head) = proj.state();
        assert!(reducer.batch_state_is_clear());
        assert_eq!(
            head.first_fact_id.as_ref().map(FactId::as_str),
            Some(all[0].id.as_str())
        );
        assert_eq!(head.last_seq, all.last().unwrap().seq.unwrap());
        assert_eq!(
            head.last_fact_id.as_ref().map(FactId::as_str),
            Some(all.last().unwrap().id.as_str())
        );

        let mut bad_id = inputs.clone();
        bad_id.head.first_fact_id = Some(String::new());
        assert!(
            SeatProjection::from_active_inputs(bad_id, &[], (&validators, &mut evaluators))
                .is_err()
        );
        let mut bad_seq = inputs;
        bad_seq.head.last_seq = bad_seq.head.last_seq.saturating_sub(1);
        assert!(
            SeatProjection::from_active_inputs(bad_seq, &[], (&validators, &mut evaluators))
                .is_err()
        );

        verify_projection_snapshot_isolation(&dir, &mut engine, &c1, &lead);
        verify_concurrent_appends(&dir, engine, &lead);
    }

    fn verify_projection_snapshot_isolation(
        dir: &Path,
        engine: &mut TestEngine,
        c1: &CaseId,
        lead: &SeatId,
    ) {
        let (k1, _) = open_child(engine, c1, "old-kid");
        let old_all = engine.store().read_all().unwrap();
        let old_seq = old_all.last().unwrap().seq.unwrap();
        let old_last = old_all.last().unwrap().id.clone();
        let reader = SqliteTrailStore::open_existing_granted(
            files_power(dir)
                .open_existing_sqlite("trail.sqlite")
                .unwrap(),
        )
        .unwrap();
        let (mut k2, mut k3) = (None, None);
        let inputs = reader
            .read_active_projection_between(None, |stage| {
                if stage == 0 {
                    k2 = Some(open_child(engine, c1, "during-discover").0);
                } else {
                    let kid = open_child(engine, c1, "during-load").0;
                    let target = vec![WaitTarget::Case {
                        case_id: kid.clone(),
                    }];
                    engine.record_wait(c1, lead, target, None).unwrap();
                    k3 = Some(kid);
                }
            })
            .unwrap();
        let (k2, k3) = (k2.unwrap(), k3.unwrap());
        let (vals, mut evals) = (default_validators(), default_evaluators());
        let proj = SeatProjection::from_active_inputs(inputs, &[], (&vals, &mut evals)).unwrap();
        let (reducer, head) = proj.state();
        assert!(reducer.batch_state_is_clear() && head.last_seq == old_seq);
        assert_eq!(
            head.last_fact_id.as_ref().map(FactId::as_str),
            Some(old_last.as_str())
        );
        let w = proj.build_world_for_seats(slice::from_ref(lead), (&vals, &mut evals));
        assert!(
            w.cases().contains_key(&k1)
                && !w.cases().contains_key(&k2)
                && !w.cases().contains_key(&k3)
                && w.active_wait(c1).is_none()
        );

        let after = reader.read_active_projection(None).unwrap();
        let after_p = SeatProjection::from_active_inputs(after, &[], (&vals, &mut evals)).unwrap();
        let aw = after_p.build_world_for_seats(slice::from_ref(lead), (&vals, &mut evals));
        assert!(
            after_p.state().1.last_seq > old_seq
                && aw.cases().contains_key(&k2)
                && aw.cases().contains_key(&k3)
                && aw.active_wait(c1).is_some()
        );
    }

    fn verify_concurrent_appends(dir: &Path, mut engine: TestEngine, lead: &SeatId) {
        let done = Arc::new(AtomicBool::new(false));
        let done_r = Arc::clone(&done);
        let dir_path = dir.to_path_buf();
        let reader = thread::spawn(move || {
            let store = SqliteTrailStore::open_existing_granted(
                files_power(&dir_path)
                    .open_existing_sqlite("trail.sqlite")
                    .unwrap(),
            )
            .unwrap();
            let vals = default_validators();
            let mut evals = default_evaluators();
            let mut reads = 0usize;
            while !done_r.load(Ordering::Acquire) || reads < 5 {
                let inp = store.read_active_projection(None).unwrap();
                let proj =
                    SeatProjection::from_active_inputs(inp, &[], (&vals, &mut evals)).unwrap();
                drop(proj.build_world_for_seats(&[], (&vals, &mut evals)));
                reads = reads.saturating_add(1);
            }
            reads
        });
        for i in 0..15 {
            let p = open_parent(&mut engine, dm(&[("area", json!(format!("a{i}")))]));
            let (kid, w) = open_child(&mut engine, &p, "k");
            send_msg(&mut engine, &kid, lead, "ping", "msg");
            answer(&mut engine, &kid, &w, &dm(&[]));
        }
        done.store(true, Ordering::Release);
        assert!(reader.join().unwrap() >= 5);
        assert_all_seats_parity(engine.store(), TimestampMs::new(9_000));
    }

    fn verify_live_worker(
        (dir, name): (&Path, &str),
        (full, known, validators): (&ReplayedWorld, &[CasesSpec], &ValidatorRegistry),
        seat_ids: &[&SeatId],
        (wi, workers, now): (usize, usize, TimestampMs),
    ) {
        let store = SqliteTrailStore::open_existing_granted(
            files_power(dir).open_existing_sqlite(name).unwrap(),
        )
        .unwrap();
        let mut evals = default_evaluators();
        for &seat_id in seat_ids.iter().skip(wi).step_by(workers) {
            let inputs = store
                .read_active_projection(Some(seat_id.as_str()))
                .unwrap();
            let projected =
                SeatProjection::from_active_inputs(inputs, known, (validators, &mut evals))
                    .unwrap()
                    .build_world_for_seats(slice::from_ref(seat_id), (validators, &mut evals));
            assert_eq!(
                show_json_and_text(&projected, seat_id, now),
                show_json_and_text(full, seat_id, now),
                "ShowDoc mismatch on live trail copy for seat {seat_id}"
            );
        }
    }

    fn seat_counts(full: &ReplayedWorld) -> (usize, usize, usize) {
        let active = full
            .seats()
            .values()
            .filter(|s| s.phase() == SeatPhase::Active)
            .count();
        let closed = full.seats().len().saturating_sub(active);
        let blind = full
            .seats()
            .values()
            .filter(|s| is_blind_seat(full, s.role()))
            .count();
        (active, closed, blind)
    }

    #[test]
    fn show_parity_live_trail_copy() {
        let Some(trail_path) = env::var_os("TELAR_PARITY_TRAIL") else {
            return;
        };
        let path = Path::new(&trail_path);
        let dir = path.parent().unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        let store = SqliteTrailStore::open_existing_granted(
            files_power(dir).open_existing_sqlite(name).unwrap(),
        )
        .unwrap();
        let validators = default_validators();
        let mut evaluators = default_evaluators();
        let full = replay_from_store_with(&store, &validators, &mut evaluators).unwrap();
        let now = TimestampMs::new(1_700_000_000_000);
        let seat_ids: Vec<&SeatId> = full.seats().keys().collect();
        let (active, closed, blind) = seat_counts(&full);
        let workers = thread::available_parallelism()
            .map_or(4, NonZeroUsize::get)
            .clamp(1, 16);
        let known: Vec<CasesSpec> = full.specs().values().cloned().collect();
        let run = |wi| {
            verify_live_worker(
                (dir, name),
                (&full, &known, &validators),
                &seat_ids,
                (wi, workers, now),
            );
        };
        thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|wi| scope.spawn(move || run(wi)))
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });
        let total = seat_ids.len();
        verify_live_stranded((dir, name), &store, &known, now);
        writeln!(
            io::stdout().lock(),
            "compared {total} seats ({active} active, {closed} closed, {blind} blind) + stranded: 0 mismatches"
        )
        .unwrap();
    }

    struct InspectGate;

    impl SendGate for InspectGate {
        fn decide(&mut self, _: &SendInput, _: &ReadScope<'_>) -> Result<SendVerdict, GateError> {
            Ok(SendVerdict::Allow)
        }
    }

    fn verify_live_stranded(
        (dir, name): (&Path, &str),
        store: &SqliteTrailStore,
        known: &[CasesSpec],
        now: TimestampMs,
    ) {
        let eng_store = SqliteTrailStore::open_existing_granted(
            files_power(dir).open_existing_sqlite(name).unwrap(),
        )
        .unwrap();
        let gate = |hook: Option<&_>| {
            Ok(hook.map(|_| {
                let g: Box<dyn SendGate> = Box::new(InspectGate);
                g
            }))
        };
        let engine = Engine::open_existing_with_specs(
            eng_store,
            ManualClock::new(now),
            default_validators(),
            known,
            (Box::new(default_evaluators()), gate),
        )
        .unwrap();
        let (vals, mut evals) = (default_validators(), default_evaluators());
        let proj = SeatProjection::from_active_inputs(
            store.read_active_projection(None).unwrap(),
            known,
            (&vals, &mut evals),
        )
        .unwrap();
        let src = ProjectedStranded::new(&proj, &vals, &mut evals);
        assert_eq!(
            stranded_cases(&src, |_| false),
            stranded_cases(&engine, |_| false),
            "stranded_cases mismatch on live trail copy"
        );
    }

    const STRANDED_SPEC: &str = r#"{
        "format":"telar.spec/1","name":"stranded-parity","root":"work",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Loop":{"kind":"struct","fields":{}},"Go":{"kind":"struct","fields":{}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all"},"worker":{"view":"blind"}},
        "checks":{"check.ready":{"input":"empty"}},
        "actions":{},"messages":{},
        "protocols":{
            "work":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"empty","children":["gate"],
                "steps":[
                    {"name":"loop","from":"open","to":"open","bound":{"max":1,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Loop"]}],"then":[]},
                    {"name":"finish","from":"open","to":"done","needs":[{"kind":"check","check":"check.ready","args":{},"expect":true}],"then":[]}
                ]
            },
            "gate":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"empty","children":[],
                "steps":[{"name":"done","from":"open","to":"done","needs":[{"kind":"check","check":"check.ready","args":{},"expect":true}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    fn seed_stranded_fixture(dir: &Path) -> (TestEngine, SeatId, SeatId, CaseId, CaseId) {
        let mut engine = new_engine(dir, STRANDED_SPEC);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = open_work(&mut engine);
        let gate = engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("gate").unwrap(),
                parent: Some(c1.clone()),
                for_role: None,
                scope: None,
                data: dm(&[]),
            })
            .unwrap()
            .case_id;
        let worker = engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case {
                    case_id: gate.clone(),
                },
            )
            .unwrap()
            .seat_id;
        answer(&mut engine, &c1, &lead, &dm(&[("_tag", json!("Loop"))]));
        hit_bound(&mut engine, &c1, &lead, &dm(&[("_tag", json!("Loop"))]));
        engine
            .record_wait(
                &c1,
                &lead,
                vec![WaitTarget::Case {
                    case_id: gate.clone(),
                }],
                None,
            )
            .unwrap();
        (engine, lead, worker, c1, gate)
    }

    #[test]
    fn show_parity_stranded_broken_gate_spent_loop_and_read_snapshot() {
        let dir = scratch("show-parity-stranded-read-snapshot").unwrap();
        let (engine, lead, worker, c1, gate) = seed_stranded_fixture(&dir);
        let (vals, mut evals) = (default_validators(), default_evaluators());
        let proj = SeatProjection::from_active_inputs(
            engine.store().read_active_projection(None).unwrap(),
            &[],
            (&vals, &mut evals),
        )
        .unwrap();
        let src = ProjectedStranded::new(&proj, &vals, &mut evals);
        assert_eq!(
            stranded_cases(&src, |_| false),
            stranded_cases(&engine, |_| false)
        );
        let fault = |c: &AwaitedCheck| c.check().as_str() == "check.ready";
        let broken_proj = stranded_cases(&src, fault);
        assert_eq!(broken_proj, stranded_cases(&engine, fault));
        assert!(broken_proj.iter().any(|(s, _)| s.id() == &gate));
        for seat in [&lead, &worker] {
            let principal = Principal::Seat(seat.clone());
            let (_, full_snap) =
                replay_view_from_store_with(engine.store(), &vals, &mut evals, &principal).unwrap();
            let proj_snap = proj.read_snapshot(&principal, (&vals, &mut evals));
            assert_eq!(proj_snap.upto(), full_snap.upto());
            assert_eq!(
                proj_snap.scope().seats(&SeatFilter::default()),
                full_snap.scope().seats(&SeatFilter::default())
            );
            for cid in [&c1, &gate] {
                assert_eq!(proj_snap.scope().case(cid), full_snap.scope().case(cid));
                assert_eq!(proj_snap.debts(cid), full_snap.debts(cid));
            }
        }
    }

    #[test]
    fn show_parity_copy_view_only_copies_referenced_spec_artifacts() {
        let dir = scratch("show-parity-copy-view-specs").unwrap();
        let mut engine = new_engine(&dir, SPEC_V1);
        let c1 = open_parent(&mut engine, dm(&[("area", json!("a1"))]));
        let (k1, w1) = open_child(&mut engine, &c1, "old");
        answer(&mut engine, &k1, &w1, &dm(&[]));
        engine.close_seat(&w1).unwrap();

        engine.adopt_spec(spec(SPEC_V2), None).unwrap();
        let c2 = open_parent(&mut engine, dm(&[("area", json!("a2"))]));
        let (k2, w2) = open_child(&mut engine, &c2, "new");
        let (vals, mut evals) = (default_validators(), default_evaluators());
        let proj = SeatProjection::from_active_inputs(
            engine
                .store()
                .read_active_projection(Some(w2.as_str()))
                .unwrap(),
            &[],
            (&vals, &mut evals),
        )
        .unwrap();
        let principal = Principal::Seat(w2);
        let snap = proj.read_snapshot(&principal, (&vals, &mut evals));
        let view_store = build_view_store(engine.store(), &snap, &principal).unwrap();
        assert_eq!(engine.store().read_spec_artifacts().unwrap().len(), 2);
        assert_eq!(view_store.read_spec_artifacts().unwrap().len(), 1);
        let rows = select_on_view_store(
            &view_store,
            "SELECT id FROM cases ORDER BY id",
            &serde_json::Map::new(),
            &snap,
            10_000,
        )
        .unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![c2.as_str(), k2.as_str()]);
    }

    fn is_blind_seat(world: &ReplayedWorld, role: &RoleName) -> bool {
        world.specs().values().any(|spec| {
            spec.protocols().keys().any(|proto| {
                spec.effective_role_view(proto, role)
                    .is_some_and(|v| v.kind() == ViewKind::Blind)
            })
        })
    }
}
