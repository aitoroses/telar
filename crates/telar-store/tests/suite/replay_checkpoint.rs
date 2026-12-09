#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::path::Path;
    use telar_core::case::{
        CheckpointDeltaInputs, DebtSubject, Engine, OpenCaseRequest, SeatReplayOutput, SeatTarget,
        SeatViewScope, SendMessageRequest, WorldCheckpoint, project_seat_from_active_subset_with,
        replay_from_store, replay_seat_from_checkpoint_with, replay_seat_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, MessageKindName, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Seq, TrailStore};
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::{ReplayCheckpointStore, SqliteTrailStore};

    fn files_power_for(root: &Path) -> FilesPower {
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

    const SPEC_JSON: &str = r#"{
        "format":"telar.spec/1","name":"checkpoint-test","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Loop":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},"Finish":{"kind":"struct","fields":{}}}},
            "child-data":{"kind":"struct","fields":{"label":{"schema":{"kind":"string"}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all"},"worker":{"view":"blind"}},
        "checks":{},"actions":{},
        "messages":{"ping":{"payload":"note","template":"{{text}}","ack":{"kind":"read","within":60000,"onMiss":[{"kind":"redeliver"}]}}},
        "protocols":{
            "parent":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"empty","children":["child"],
                "steps":[
                    {"name":"loop","from":"open","to":"open","bound":{"max":3,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Loop"]}],"then":[]},
                    {"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Finish"]}],"then":[]}
                ]
            },
            "child":{
                "states":["open","done"],"start":"open","final":["done"],
                "data":"child-data","children":[],
                "steps":[{"name":"complete","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]
            }
        },
        "roster":{"seating":{},"bindings":{"lead":{"by":"all"},"worker":{"by":"case"}},"caps":{},"grants":{}}
    }"#;

    fn test_spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(SPEC_JSON)
            .unwrap()
            .admit()
            .unwrap()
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

    fn build_populated_trail(dir: &Path) -> (SqliteTrailStore, SeatId, SeatId, CaseId) {
        let power = files_power_for(dir);
        let store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        let mut engine = Engine::new(
            test_spec(),
            store,
            ManualClock::new(TimestampMs::new(1000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let parent = engine
            .open_case(&ProtocolName::new("parent").unwrap(), dm(&[]))
            .unwrap()
            .case_id;
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let (closed_child, closed_worker) = open_child(&mut engine, &parent, "closed-kid");
        answer(&mut engine, &closed_child, &closed_worker, &dm(&[]));
        engine.close_seat(&closed_worker).unwrap();
        let (open_child, active_worker) = open_child(&mut engine, &parent, "open-kid");
        engine
            .send_message(SendMessageRequest {
                case_id: open_child,
                seat_id: lead.clone(),
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new("ping").unwrap(),
                payload: dm(&[("text", json!("hello"))]),
            })
            .unwrap();
        let reopened = SqliteTrailStore::open_existing_granted(
            power.open_existing_sqlite("trail.sqlite").unwrap(),
        )
        .unwrap();
        (reopened, lead, active_worker, parent)
    }

    fn append_parent_loop(power: &FilesPower, parent: &CaseId, lead: &SeatId) {
        let mut engine = Engine::open_existing(
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap(),
            ManualClock::new(TimestampMs::new(5000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        answer(
            &mut engine,
            parent,
            lead,
            &dm(&[("_tag", json!("Loop")), ("text", json!("self-loop"))]),
        );
    }

    fn replay_delta(
        store: &SqliteTrailStore,
        cache: &ReplayCheckpointStore,
        base_seq: u64,
        lead: &SeatId,
        validators: &ValidatorRegistry,
    ) -> SeatReplayOutput {
        let delta_entries = store.read_since(Seq::new(base_seq).unwrap()).unwrap();
        let loaded = WorldCheckpoint::check(&cache.read_all().unwrap().unwrap()).unwrap();
        let hashes = loaded.required_spec_hashes(
            &delta_entries,
            SeatViewScope::Full,
            SeatTarget::Single(lead),
        );
        let spec_artifacts = store.read_spec_artifacts_by_hashes(&hashes).unwrap();
        let mut evaluators = NoEvaluators;
        replay_seat_from_checkpoint_with(
            loaded,
            CheckpointDeltaInputs {
                delta_entries,
                spec_artifacts,
                rules_artifacts: Vec::new(),
            },
            |batch| store.has_batch_up_to(batch, base_seq),
            (SeatTarget::Single(lead), SeatViewScope::Full),
            (validators, &mut evaluators),
        )
        .unwrap()
    }

    #[test]
    fn checkpoint_roundtrip_and_delta_updates_only_dirty_rows() {
        let dir = scratch("checkpoint-roundtrip-delta").unwrap();
        let (store, lead, worker, parent) = build_populated_trail(&dir);
        let power = files_power_for(&dir);
        let mut cache =
            ReplayCheckpointStore::open(power.open_sqlite("replay-cache.sqlite").unwrap()).unwrap();
        let validators = ValidatorRegistry::new();
        let mut evaluators = NoEvaluators;
        let initial = replay_seat_from_store_with(
            &store,
            SeatTarget::Single(&lead),
            SeatViewScope::Full,
            (&validators, &mut evaluators),
        )
        .unwrap();
        cache.replace_all(&initial.checkpoint.to_stored()).unwrap();
        let base_seq = initial.checkpoint.last_seq();
        append_parent_loop(&power, &parent, &lead);
        let updated = replay_delta(&store, &cache, base_seq, &lead, &validators);
        assert_eq!(
            updated.delta.dirty_cases(),
            &BTreeSet::from([parent.clone()])
        );
        assert_eq!(updated.delta.dirty_seats().len(), 0);
        let mut write = updated.checkpoint.to_delta_write(&updated.delta);
        assert_eq!(write.cases.len(), 1);
        assert_eq!(write.cases[0].id, parent.as_str());
        assert_eq!(write.seats.len(), 0);
        cache.apply_delta(&write).unwrap();
        assert_eq!(
            cache.read_meta().unwrap().unwrap().last_seq,
            updated.checkpoint.last_seq()
        );
        write.base_last_seq = 0;
        cache.apply_delta(&write).unwrap();
        let full = replay_from_store(&store, &validators).unwrap();
        assert_eq!(
            updated.world.case_state_since(&parent),
            full.case_state_since(&parent)
        );
        assert_eq!(updated.world.seat_debts(&lead), full.seat_debts(&lead));
        assert_eq!(updated.world.seat_view(&lead), full.seat_view(&lead));
        assert!(updated.world.seat_view(&worker).is_none());
    }

    #[test]
    fn active_projection_matches_full_replay_on_open_closed_and_messages() {
        let dir = scratch("active-projection-parity").unwrap();
        let (store, lead, worker, parent) = build_populated_trail(&dir);
        let validators = ValidatorRegistry::new();
        let full = replay_from_store(&store, &validators).unwrap();
        let mut evaluators = NoEvaluators;
        for seat in [&lead, &worker] {
            let inputs = store.read_active_projection(Some(seat.as_str())).unwrap();
            let projected = project_seat_from_active_subset_with(
                inputs,
                (SeatTarget::Single(seat), SeatViewScope::Compact),
                (&validators, &mut evaluators),
            )
            .unwrap();
            assert_eq!(projected.world.seat_debts(seat), full.seat_debts(seat));
            assert_eq!(
                projected.world.seat_messages(seat),
                full.seat_messages(seat)
            );
            assert_eq!(
                projected.world.case_state_since(&parent),
                full.case_state_since(&parent)
            );
            assert_eq!(
                projected.world.stranded_cases(|_| false),
                full.stranded_cases(|_| false)
            );
        }
    }
}
