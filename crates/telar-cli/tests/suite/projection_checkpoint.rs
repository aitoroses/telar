#[cfg(test)]
mod tests {
    use core::slice;
    use rusqlite::{Connection, params};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, OpenCaseRequest, PROJECTION_CHECKPOINT_VERSION,
        ProjectionCheckpoint, ProjectionScope, ReplayedWorld, SeatProjection, SendMessageRequest,
        replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CasesSpec, CheckId, DataMap, FactId, FieldName, InstallationSpec, MessageKindName,
        NonEmptyString, ProtocolName, RoleName, Sha256Hex, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::WaitTarget;
    use telar_core::world::{EvaluatorRegistry, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_std::{register_evaluators, register_validators};
    use telar_store::sqlite::{
        DeltaPlan, PROJECTION_CACHE_FILE, ProjectionCheckpointStore, SqliteTrailStore,
        load_or_update_projection, load_or_update_projection_between,
    };
    use telar_view::build::{ShowInputs, ShowMode, show};

    type TestEngine = Engine<SqliteTrailStore, ManualClock>;

    const SPEC: &str = r#"{
        "format":"telar.spec/1","name":"cp-test","root":"parent",
        "schemas":{
            "empty":{"kind":"struct","fields":{}},
            "note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},
            "parent-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"string"}},"after":{"schema":{"kind":"array","item":{"kind":"string","brand":"CaseRef"}},"optional":true}}},
            "choice":{"kind":"union","tag":"_tag","variants":{"Loop":{"kind":"struct","fields":{"text":{"schema":{"kind":"string"}}}},"Advance":{"kind":"struct","fields":{}},"Finish":{"kind":"struct","fields":{}}}},
            "child-data":{"kind":"struct","fields":{"label":{"schema":{"kind":"string"}}}}
        },
        "classes":{"ops":{"authorizedRoles":["lead","owner"],"requires":[],"admitsImpossible":false}},
        "roles":{"lead":{"view":"all","guide":"Lead guide"},"owner":{"view":"lineage","guide":"Owner guide"},"worker":{"view":"blind","guide":"Worker guide"}},
        "checks":{"ci.green":{"input":"empty"}},
        "actions":{},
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
                    {"name":"finish","from":"waiting","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"choice","variants":["Finish"]},{"kind":"check","check":"ci.green","args":{}},{"kind":"cases-ended","field":"after"}],"then":[]},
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

    fn validators() -> ValidatorRegistry {
        let mut reg = ValidatorRegistry::new();
        register_validators(&mut reg);
        reg
    }

    fn evaluators() -> EvaluatorRegistry {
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

    fn show_json(world: &ReplayedWorld, seat_id: &SeatId, now: TimestampMs) -> String {
        let doc = show(&ShowInputs {
            instance: String::from("cp"),
            world,
            seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        });
        serde_json::to_string(&doc).unwrap()
    }

    fn parse_spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(SPEC)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn open_engine(dir: &Path) -> (TestEngine, CasesSpec) {
        let spec = parse_spec();
        let cases = spec.cases().clone();
        let store =
            SqliteTrailStore::open_granted(files_power(dir).open_sqlite("trail.sqlite").unwrap())
                .unwrap();
        let engine = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            validators(),
            (Box::new(evaluators()), None),
        )
        .unwrap();
        (engine, cases)
    }

    fn answer(engine: &mut TestEngine, cid: &CaseId, sid: &SeatId, payload: &DataMap) {
        let admitted = engine
            .admit_answer(cid, sid, DebtSubject::State, payload)
            .unwrap();
        engine.submit_answer(sid, admitted).unwrap();
    }

    fn open_case(
        engine: &mut TestEngine,
        proto: &str,
        parent: Option<CaseId>,
        data: DataMap,
    ) -> CaseId {
        engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new(proto).unwrap(),
                parent,
                for_role: None,
                scope: None,
                data,
            })
            .unwrap()
            .case_id
    }

    fn bind_worker(engine: &mut TestEngine, case_id: CaseId) -> SeatId {
        engine
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::Case { case_id })
            .unwrap()
            .seat_id
    }

    struct Fixture {
        lead: SeatId,
        owner: SeatId,
        worker: SeatId,
        closed_worker: SeatId,
        parent: CaseId,
        child: CaseId,
    }

    fn build_base_fixture(engine: &mut TestEngine) -> Fixture {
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
        let hist_case = open_case(engine, "parent", None, dm(&[("area", json!("hist"))]));
        let hist_child = open_case(
            engine,
            "child",
            Some(hist_case.clone()),
            dm(&[("label", json!("old"))]),
        );
        let closed_worker = bind_worker(engine, hist_child.clone());
        answer(engine, &hist_child, &closed_worker, &dm(&[]));
        engine.close_seat(&closed_worker).unwrap();
        engine
            .cancel_case(&hist_case, String::from("done"))
            .unwrap();
        let parent = open_case(engine, "parent", None, dm(&[("area", json!("alpha"))]));
        let child = open_case(
            engine,
            "child",
            Some(parent.clone()),
            dm(&[("label", json!("w1"))]),
        );
        let worker = bind_worker(engine, child.clone());
        Fixture {
            lead,
            owner,
            worker,
            closed_worker,
            parent,
            child,
        }
    }

    fn seed_rich_state(engine: &mut TestEngine, fx: &Fixture) {
        engine.clock_mut().set(TimestampMs::new(2_000));
        answer(
            engine,
            &fx.parent,
            &fx.lead,
            &dm(&[("_tag", json!("Loop")), ("text", json!("step1"))]),
        );
        engine.clock_mut().set(TimestampMs::new(3_000));
        answer(
            engine,
            &fx.parent,
            &fx.lead,
            &dm(&[("_tag", json!("Advance"))]),
        );
        engine
            .observe_check(
                &CheckId::new("ci.green").unwrap(),
                &dm(&[]),
                CheckOutcome::Passed,
                None,
            )
            .unwrap();
        engine
            .send_message(SendMessageRequest {
                case_id: fx.parent.clone(),
                seat_id: fx.lead.clone(),
                to_role: RoleName::new("owner").unwrap(),
                message_kind: MessageKindName::new("ping").unwrap(),
                payload: dm(&[("text", json!("heads up"))]),
            })
            .unwrap();
        let waiting_case = open_case(engine, "parent", None, dm(&[("area", json!("alpha"))]));
        engine
            .record_wait(
                &waiting_case,
                &fx.lead,
                vec![WaitTarget::Case {
                    case_id: fx.child.clone(),
                }],
                Some(NonEmptyString::new("waiting child").unwrap()),
            )
            .unwrap();
    }

    fn assert_seat_parity(
        trail: &SqliteTrailStore,
        state_files: &FilesPower,
        spec: &CasesSpec,
        seat: &SeatId,
        now: TimestampMs,
    ) {
        let (vals, mut evals) = (validators(), evaluators());
        let cached = load_or_update_projection(
            trail,
            state_files,
            Some(seat.as_str()),
            slice::from_ref(spec),
            (&vals, &mut evals),
        )
        .unwrap();
        let fresh = SeatProjection::from_active_inputs(
            trail.read_active_projection(Some(seat.as_str())).unwrap(),
            slice::from_ref(spec),
            (&vals, &mut evals),
        )
        .unwrap();
        let full = replay_from_store_with(trail, &vals, &mut evals).unwrap();
        let cached_world = cached.build_world((&vals, &mut evals));
        let fresh_world = fresh.build_world((&vals, &mut evals));
        assert_eq!(
            show_json(&cached_world, seat, now),
            show_json(&fresh_world, seat, now),
            "cached vs fresh mismatch for {seat}"
        );
        assert_eq!(
            show_json(&cached_world, seat, now),
            show_json(&full, seat, now),
            "cached vs full replay mismatch for {seat}"
        );
    }

    fn read_active_cp(state_files: &FilesPower) -> ProjectionCheckpoint {
        let store = ProjectionCheckpointStore::open_existing(
            state_files
                .open_existing_sqlite(PROJECTION_CACHE_FILE)
                .unwrap(),
        );
        let raw = store.read(&ProjectionScope::Active).unwrap().unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn checkpoint_serde_round_trip_equals_original() {
        let dir = scratch("cp-roundtrip").unwrap();
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        seed_rich_state(&mut engine, &fx);
        let trail = engine.store();
        let (vals, mut evals) = (validators(), evaluators());
        let orig = SeatProjection::from_active_inputs(
            trail.read_active_projection(None).unwrap(),
            slice::from_ref(&spec),
            (&vals, &mut evals),
        )
        .unwrap();
        let cp = orig.to_checkpoint(ProjectionScope::Active);
        let encoded = serde_json::to_string(&cp).unwrap();
        let decoded: ProjectionCheckpoint = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, cp);
        let spec_hashes = decoded.referenced_spec_hashes();
        let rules_hashes = decoded.referenced_rules_hashes();
        let restored = SeatProjection::from_checkpoint(
            decoded,
            trail.read_spec_artifacts_by_hashes(&spec_hashes).unwrap(),
            trail.read_rules_artifacts_by_hashes(&rules_hashes).unwrap(),
            slice::from_ref(&spec),
        )
        .unwrap();
        assert_eq!(restored.to_checkpoint(ProjectionScope::Active), cp);
        assert_eq!(
            restored.build_world((&vals, &mut evals)),
            orig.build_world((&vals, &mut evals))
        );
        let mut bad_anchor: Value = serde_json::from_str(&encoded).unwrap();
        bad_anchor["head"]["anchor_hash"] = json!("not-hex");
        assert!(serde_json::from_value::<ProjectionCheckpoint>(bad_anchor).is_err());
        let mut with_extra: Value = serde_json::from_str(&encoded).unwrap();
        with_extra
            .as_object_mut()
            .unwrap()
            .insert(String::from("extra"), json!(1));
        assert!(serde_json::from_value::<ProjectionCheckpoint>(with_extra).is_err());
    }

    fn active_delta(
        store: &SqliteTrailStore,
        cp: &ProjectionCheckpoint,
        seat: &SeatId,
    ) -> DeltaPlan {
        let (all, open) = (cp.case_ids(), cp.open_case_ids());
        store
            .load_projection_delta(
                cp.head(),
                &ProjectionScope::Active,
                (&all, &open),
                Some(seat.as_str()),
            )
            .unwrap()
    }

    fn assert_trail_has_no_checkpoint_table(dir: &Path) {
        let conn = Connection::open(dir.join("trail.sqlite")).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name LIKE '%checkpoint%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }

    fn clear_cache(state_files: &FilesPower) {
        for s in ["", "-wal", "-shm", "-journal"] {
            drop(state_files.remove_file(&format!("{PROJECTION_CACHE_FILE}{s}")));
        }
    }

    #[test]
    fn checkpoint_incremental_catch_up_equals_fresh_and_full_replay() {
        let dir = scratch("cp-incremental").unwrap();
        let state_files = files_power(&dir.join("state"));
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        seed_rich_state(&mut engine, &fx);
        for seat in [&fx.lead, &fx.owner, &fx.worker, &fx.closed_worker] {
            assert_seat_parity(
                engine.store(),
                &state_files,
                &spec,
                seat,
                TimestampMs::new(5_000),
            );
        }
        let cp_before = read_active_cp(&state_files);
        assert!(matches!(
            active_delta(engine.store(), &cp_before, &fx.lead),
            DeltaPlan::UpToDate
        ));
        engine.clock_mut().set(TimestampMs::new(6_000));
        let child2 = open_case(
            &mut engine,
            "child",
            Some(fx.parent.clone()),
            dm(&[("label", json!("w2"))]),
        );
        let worker2 = bind_worker(&mut engine, child2);
        answer(&mut engine, &fx.child, &fx.worker, &dm(&[]));
        engine.close_seat(&fx.worker).unwrap();
        assert!(matches!(
            active_delta(engine.store(), &cp_before, &fx.lead),
            DeltaPlan::Apply(delta) if !delta.entries.is_empty()
        ));
        let t7 = TimestampMs::new(7_000);
        for seat in [&fx.lead, &fx.owner, &fx.worker, &worker2, &fx.closed_worker] {
            assert_seat_parity(engine.store(), &state_files, &spec, seat, t7);
        }
        clear_cache(&state_files);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, t7);
        assert_trail_has_no_checkpoint_table(&dir);
    }

    #[test]
    fn checkpoint_missing_falls_back_to_fresh_and_populates_cache() {
        let dir = scratch("cp-missing").unwrap();
        let state_dir = dir.join("state");
        let state_files = files_power(&state_dir);
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        assert!(!state_dir.join(PROJECTION_CACHE_FILE).exists());
        assert_seat_parity(
            engine.store(),
            &state_files,
            &spec,
            &fx.lead,
            TimestampMs::new(2_000),
        );
        assert!(state_dir.join(PROJECTION_CACHE_FILE).exists());
        let ro_dir = dir.join("readonly-state");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::set_permissions(&ro_dir, Permissions::from_mode(0o555)).unwrap();
        let ro_files = files_power(&ro_dir);
        assert_seat_parity(
            engine.store(),
            &ro_files,
            &spec,
            &fx.lead,
            TimestampMs::new(2_000),
        );
        fs::set_permissions(&ro_dir, Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn checkpoint_stale_trail_or_unseen_case_falls_back_to_fresh() {
        let dir1 = scratch("cp-stale-1").unwrap();
        let dir2 = scratch("cp-stale-2").unwrap();
        let state_files = files_power(&dir1.join("state"));
        let (mut engine1, spec) = open_engine(&dir1);
        let fx1 = build_base_fixture(&mut engine1);
        seed_rich_state(&mut engine1, &fx1);
        let now = TimestampMs::new(4_000);
        assert_seat_parity(engine1.store(), &state_files, &spec, &fx1.lead, now);
        let (mut engine2, _) = open_engine(&dir2);
        let fx2 = build_base_fixture(&mut engine2);
        assert_seat_parity(engine2.store(), &state_files, &spec, &fx2.lead, now);
        let unseen = open_case(&mut engine1, "parent", None, dm(&[("area", json!("old2"))]));
        engine1
            .cancel_case(&unseen, String::from("archived"))
            .unwrap();
        let state2 = files_power(&dir2.join("state2"));
        assert_seat_parity(engine1.store(), &state2, &spec, &fx1.lead, now);
        let cp = read_active_cp(&state2);
        assert!(!cp.case_ids().contains(&unseen));
        open_case(
            &mut engine1,
            "parent",
            None,
            dm(&[("area", json!("beta")), ("after", json!([unseen.as_str()]))]),
        );
        assert!(matches!(
            active_delta(engine1.store(), &cp, &fx1.lead),
            DeltaPlan::Rebuild
        ));
        assert_seat_parity(
            engine1.store(),
            &state2,
            &spec,
            &fx1.lead,
            TimestampMs::new(8_000),
        );
    }

    fn seed_same_length_probe(dir: &Path, area: &str) -> (TestEngine, CasesSpec, SeatId) {
        let (mut eng, spec) = open_engine(dir);
        let seat_id = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        open_case(&mut eng, "parent", None, dm(&[("area", json!(area))]));
        open_case(
            &mut eng,
            "parent",
            None,
            dm(&[("area", json!("shared-tail"))]),
        );
        (eng, spec, seat_id)
    }

    fn open_ro_trail(dir: &Path) -> SqliteTrailStore {
        let db = files_power(dir)
            .open_existing_sqlite("trail.sqlite")
            .unwrap();
        SqliteTrailStore::open_existing_granted(db).unwrap()
    }

    #[test]
    fn checkpoint_stale_same_length_replacement_trail_rebuilds() {
        let (dir_a, dir_b) = (scratch("cp-same-a").unwrap(), scratch("cp-same-b").unwrap());
        let state = files_power(&dir_a.join("state"));
        let (eng_a, spec, seat_a) = seed_same_length_probe(&dir_a, "alpha-one");
        let (eng_b, _, seat_b) = seed_same_length_probe(&dir_b, "beta-two");
        assert_eq!(seat_a, seat_b);
        let now = TimestampMs::new(3_000);
        assert_seat_parity(eng_a.store(), &state, &spec, &seat_a, now);
        let cp_a = read_active_cp(&state);
        let head_b = eng_b.store().read_active_projection(None).unwrap().head;
        assert_eq!(cp_a.head().last_seq, head_b.last_seq);
        assert_eq!(
            cp_a.head().first_fact_id.as_ref().map(FactId::as_str),
            head_b.first_fact_id.as_deref()
        );
        assert_eq!(
            cp_a.head().last_fact_id.as_ref().map(FactId::as_str),
            head_b.last_fact_id.as_deref()
        );
        assert_ne!(
            cp_a.head().anchor_hash.as_ref().map(Sha256Hex::as_str),
            head_b.anchor_hash.as_deref()
        );
        assert!(matches!(
            active_delta(eng_b.store(), &cp_a, &seat_b),
            DeltaPlan::Rebuild
        ));
        assert_seat_parity(eng_b.store(), &state, &spec, &seat_b, now);
        drop((eng_a, eng_b));
        let in_place = files_power(&dir_a.join("state-inplace"));
        assert_seat_parity(&open_ro_trail(&dir_a), &in_place, &spec, &seat_a, now);
        fs::copy(dir_b.join("trail.sqlite"), dir_a.join("trail.sqlite")).unwrap();
        assert_seat_parity(&open_ro_trail(&dir_a), &in_place, &spec, &seat_a, now);
    }

    #[test]
    fn checkpoint_delta_rebuilds_on_summary_child_promotion() {
        let dir = scratch("cp-summary-promo").unwrap();
        let state_files = files_power(&dir.join("state"));
        let (mut engine, spec) = open_engine(&dir);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let parent = open_case(&mut engine, "parent", None, dm(&[("area", json!("alpha"))]));
        let child = open_case(
            &mut engine,
            "child",
            Some(parent),
            dm(&[("label", json!("c1"))]),
        );
        engine
            .send_message(SendMessageRequest {
                case_id: child.clone(),
                seat_id: lead.clone(),
                to_role: RoleName::new("worker").unwrap(),
                message_kind: MessageKindName::new("ping").unwrap(),
                payload: dm(&[("text", json!("deliver-on-bind"))]),
            })
            .unwrap();
        engine.cancel_case(&child, String::from("done")).unwrap();
        let now = TimestampMs::new(4_000);
        assert_seat_parity(engine.store(), &state_files, &spec, &lead, now);
        let cp = read_active_cp(&state_files);
        assert!(cp.case_ids().contains(&child) && !cp.open_case_ids().contains(&child));
        let worker = bind_worker(&mut engine, child);
        assert!(matches!(
            active_delta(engine.store(), &cp, &worker),
            DeltaPlan::Rebuild
        ));
        assert_seat_parity(engine.store(), &state_files, &spec, &worker, now);
        let (vals, mut evals) = (validators(), evaluators());
        let proj = load_or_update_projection(
            engine.store(),
            &state_files,
            Some(worker.as_str()),
            slice::from_ref(&spec),
            (&vals, &mut evals),
        )
        .unwrap();
        assert!(
            show_json(&proj.build_world((&vals, &mut evals)), &worker, now)
                .contains("deliver-on-bind")
        );
    }

    #[test]
    fn checkpoint_delta_rebuilds_on_closed_seat_parent_step() {
        let dir = scratch("cp-closed-ancestor").unwrap();
        let state_files = files_power(&dir.join("state"));
        let (mut engine, spec) = open_engine(&dir);
        let lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let parent = open_case(&mut engine, "parent", None, dm(&[("area", json!("alpha"))]));
        let child = open_case(
            &mut engine,
            "child",
            Some(parent.clone()),
            dm(&[("label", json!("c2"))]),
        );
        let closed_w = bind_worker(&mut engine, child.clone());
        engine.cancel_case(&child, String::from("done")).unwrap();
        engine.close_seat(&closed_w).unwrap();
        assert_seat_parity(
            engine.store(),
            &state_files,
            &spec,
            &closed_w,
            TimestampMs::new(4_000),
        );
        answer(
            &mut engine,
            &parent,
            &lead,
            &dm(&[("_tag", json!("Advance"))]),
        );
        assert_seat_parity(
            engine.store(),
            &state_files,
            &spec,
            &closed_w,
            TimestampMs::new(5_000),
        );
    }

    #[test]
    fn checkpoint_corrupt_sqlite_and_json_falls_back_self_heals_and_handles_readonly() {
        let dir = scratch("cp-corrupt").unwrap();
        let state_dir = dir.join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let state_files = files_power(&state_dir);
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        let now = TimestampMs::new(3_000);
        fs::write(state_dir.join(PROJECTION_CACHE_FILE), b"not sqlite bytes").unwrap();
        fs::write(
            state_dir.join(format!("{PROJECTION_CACHE_FILE}-wal")),
            b"bad wal",
        )
        .unwrap();
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let healed = read_active_cp(&state_files);
        assert_eq!(
            serde_json::to_value(&healed).unwrap()["version"],
            json!(PROJECTION_CHECKPOINT_VERSION)
        );
        set_active_payload(&state_dir, "{truncated");
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let repaired = read_active_cp(&state_files);
        assert_eq!(
            serde_json::to_value(&repaired).unwrap()["version"],
            json!(PROJECTION_CHECKPOINT_VERSION)
        );
        let ro_dir = dir.join("ro-corrupt");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::write(ro_dir.join(PROJECTION_CACHE_FILE), b"corrupt bytes").unwrap();
        fs::set_permissions(&ro_dir, Permissions::from_mode(0o555)).unwrap();
        assert_seat_parity(engine.store(), &files_power(&ro_dir), &spec, &fx.lead, now);
        fs::set_permissions(&ro_dir, Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn checkpoint_corrupt_schema_heals_but_readonly_or_unreadable_file_is_not_purged() {
        let dir = scratch("cp-nonpurge").unwrap();
        let state_dir = dir.join("state");
        let state_files = files_power(&state_dir);
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        let now = TimestampMs::new(3_000);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let cache_path = state_dir.join(PROJECTION_CACHE_FILE);
        let ino = fs::metadata(&cache_path).unwrap().ino();
        fs::set_permissions(&cache_path, Permissions::from_mode(0o444)).unwrap();
        open_case(
            &mut engine,
            "parent",
            None,
            dm(&[("area", json!("after-ro"))]),
        );
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        assert_eq!(fs::metadata(&cache_path).unwrap().ino(), ino);
        fs::set_permissions(&cache_path, Permissions::from_mode(0o000)).unwrap();
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        assert_eq!(fs::metadata(&cache_path).unwrap().ino(), ino);
        for suf in ["", "-wal", "-shm"] {
            let p = state_dir.join(format!("{PROJECTION_CACHE_FILE}{suf}"));
            if p.exists() {
                fs::set_permissions(&p, Permissions::from_mode(0o644)).unwrap();
            }
        }
        let conn = Connection::open(&cache_path).unwrap();
        conn.execute_batch(
            "DROP TABLE projection_checkpoints; CREATE TABLE projection_checkpoints (bad INT);",
        )
        .unwrap();
        drop(conn);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        assert_eq!(fs::metadata(&cache_path).unwrap().ino(), ino);
        let repaired = read_active_cp(&state_files);
        assert_eq!(
            serde_json::to_value(&repaired).unwrap()["version"],
            json!(PROJECTION_CHECKPOINT_VERSION)
        );
    }

    fn set_active_payload(state_dir: &Path, payload: &str) {
        let conn = Connection::open(state_dir.join(PROJECTION_CACHE_FILE)).unwrap();
        conn.execute(
            "UPDATE projection_checkpoints SET payload_json = ?1 WHERE scope_key = 'active'",
            params![payload],
        )
        .unwrap();
    }

    #[test]
    fn checkpoint_concurrent_seat_close_never_poisons_active_scope() {
        let dir = scratch("cp-close-race").unwrap();
        let state_files = files_power(&dir.join("state"));
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        let now = TimestampMs::new(4_000);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        set_active_payload(&dir.join("state"), "{bad");
        let ro_db = files_power(&dir)
            .open_existing_sqlite("trail.sqlite")
            .unwrap();
        let trail = SqliteTrailStore::open_existing_granted(ro_db).unwrap();
        let (vals, mut evals) = (validators(), evaluators());
        let (wid, cid) = (fx.worker.clone(), fx.child.clone());
        let raced = load_or_update_projection_between(
            (&trail, &state_files),
            Some(wid.as_str()),
            slice::from_ref(&spec),
            (&vals, &mut evals),
            || {
                engine.cancel_case(&cid, String::from("done")).unwrap();
                engine.close_seat(&wid).unwrap();
            },
        )
        .unwrap();
        let fresh_in = trail.read_active_projection(Some(wid.as_str())).unwrap();
        let fresh = SeatProjection::from_active_inputs(
            fresh_in,
            slice::from_ref(&spec),
            (&vals, &mut evals),
        )
        .unwrap();
        assert_eq!(
            show_json(&raced.build_world((&vals, &mut evals)), &wid, now),
            show_json(&fresh.build_world((&vals, &mut evals)), &wid, now)
        );
        let db = state_files
            .open_existing_sqlite(PROJECTION_CACHE_FILE)
            .unwrap();
        let store = ProjectionCheckpointStore::open_existing(db);
        assert!(
            store
                .read(&ProjectionScope::ClosedSeat(wid))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store.read(&ProjectionScope::Active).unwrap().unwrap(),
            "{bad"
        );
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
    }

    #[test]
    fn checkpoint_version_mismatch_falls_back_to_fresh() {
        let dir = scratch("cp-version").unwrap();
        let state_dir = dir.join("state");
        let state_files = files_power(&state_dir);
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        let now = TimestampMs::new(3_000);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let conn = Connection::open(state_dir.join(PROJECTION_CACHE_FILE)).unwrap();
        conn.execute(
            "UPDATE projection_checkpoints SET version = 99 WHERE scope_key = 'active'",
            [],
        )
        .unwrap();
        drop(conn);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let cp = read_active_cp(&state_files);
        let mut val = serde_json::to_value(&cp).unwrap();
        val["version"] = json!(99);
        set_active_payload(&state_dir, &val.to_string());
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let rewritten = read_active_cp(&state_files);
        assert_eq!(
            serde_json::to_value(&rewritten).unwrap()["version"],
            json!(PROJECTION_CHECKPOINT_VERSION)
        );
    }

    fn seed_mem_probe(area: &str) -> (TestEngine, CasesSpec, SeatId) {
        let spec = parse_spec();
        let cases = spec.cases().clone();
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut eng = Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            validators(),
            (Box::new(evaluators()), None),
        )
        .unwrap();
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        open_case(&mut eng, "parent", None, dm(&[("area", json!(area))]));
        open_case(
            &mut eng,
            "parent",
            None,
            dm(&[("area", json!("shared-tail"))]),
        );
        (eng, cases, seat)
    }

    fn first_case_area(store: &SqliteTrailStore, state: &FilesPower, spec: &CasesSpec) -> String {
        let (vals, mut evals) = (validators(), evaluators());
        let proj = load_or_update_projection(
            store,
            state,
            None,
            slice::from_ref(spec),
            (&vals, &mut evals),
        )
        .unwrap();
        let world = proj.build_world((&vals, &mut evals));
        let cid = CaseId::new("c-000001").unwrap();
        world
            .cases()
            .get(&cid)
            .unwrap()
            .data()
            .get("area")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn checkpoint_stale_in_place_overwrite_plus_append_and_in_memory_rebuild() {
        let (dir_a, dir_b) = (
            scratch("cp-ovr-app-a").unwrap(),
            scratch("cp-ovr-app-b").unwrap(),
        );
        let state = files_power(&dir_a.join("state"));
        let (eng_a, spec, seat_a) = seed_same_length_probe(&dir_a, "alpha-one");
        let (mut eng_b, _, seat_b) = seed_same_length_probe(&dir_b, "beta-two");
        open_case(&mut eng_b, "parent", None, dm(&[("area", json!("extra"))]));
        drop((eng_a, eng_b));
        let now = TimestampMs::new(3_000);
        assert_eq!(
            first_case_area(&open_ro_trail(&dir_a), &state, &spec),
            "alpha-one"
        );
        let cp_a = read_active_cp(&state);
        fs::copy(dir_b.join("trail.sqlite"), dir_a.join("trail.sqlite")).unwrap();
        let ro_a = open_ro_trail(&dir_a);
        assert!(matches!(
            active_delta(&ro_a, &cp_a, &seat_a),
            DeltaPlan::Rebuild
        ));
        assert_eq!(first_case_area(&ro_a, &state, &spec), "beta-two");
        assert_seat_parity(&ro_a, &state, &spec, &seat_b, now);
        let mem_state = files_power(&dir_a.join("state-mem"));
        let (mem_a, _, first_mem_seat) = seed_mem_probe("alpha-one");
        let (mem_b, _, second_mem_seat) = seed_mem_probe("beta-two");
        assert_eq!(
            first_case_area(mem_a.store(), &mem_state, &spec),
            "alpha-one"
        );
        let mem_cp = read_active_cp(&mem_state);
        assert!(matches!(
            active_delta(mem_b.store(), &mem_cp, &second_mem_seat),
            DeltaPlan::Rebuild
        ));
        assert_eq!(
            first_case_area(mem_b.store(), &mem_state, &spec),
            "beta-two"
        );
        assert_seat_parity(mem_b.store(), &mem_state, &spec, &first_mem_seat, now);
    }

    #[test]
    fn checkpoint_warm_hit_survives_wal_checkpoint() {
        let dir = scratch("cp-wal-ckpt").unwrap();
        let state = files_power(&dir.join("state"));
        let (eng, spec, seat) = seed_same_length_probe(&dir, "alpha-one");
        let now = TimestampMs::new(3_000);
        assert_seat_parity(eng.store(), &state, &spec, &seat, now);
        let cp_before = read_active_cp(&state);
        assert!(dir.join("trail.sqlite-wal").exists());
        drop(eng);
        let ro = open_ro_trail(&dir);
        assert!(matches!(
            active_delta(&ro, &cp_before, &seat),
            DeltaPlan::UpToDate
        ));
        assert_seat_parity(&ro, &state, &spec, &seat, now);
        let cp_after = read_active_cp(&state);
        assert_ne!(cp_after.head().trail_stamp, cp_before.head().trail_stamp);
        assert_eq!(cp_after.head().anchor_hash, cp_before.head().anchor_hash);
        assert!(matches!(
            active_delta(&ro, &cp_after, &seat),
            DeltaPlan::UpToDate
        ));
    }

    #[test]
    fn checkpoint_constraint_and_trigger_with_corrupt_text_do_not_unlink_open_cache() {
        let dir = scratch("cp-check-trigger").unwrap();
        let state_dir = dir.join("state");
        let state_files = files_power(&state_dir);
        let (mut engine, spec) = open_engine(&dir);
        let fx = build_base_fixture(&mut engine);
        let now = TimestampMs::new(3_000);
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        let cache_path = state_dir.join(PROJECTION_CACHE_FILE);
        let ino = fs::metadata(&cache_path).unwrap().ino();
        let conn = Connection::open(&cache_path).unwrap();
        conn.execute_batch(
            "DROP TABLE projection_checkpoints;
             CREATE TABLE projection_checkpoints (
                 scope_key TEXT PRIMARY KEY NOT NULL,
                 version INTEGER NOT NULL,
                 last_seq INTEGER NOT NULL,
                 payload_json TEXT NOT NULL CONSTRAINT corrupt_payload CHECK (length(payload_json) < 10)
             ) STRICT;",
        )
        .unwrap();
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        assert_eq!(fs::metadata(&cache_path).unwrap().ino(), ino);
        assert_eq!(
            serde_json::to_value(read_active_cp(&state_files)).unwrap()["version"],
            json!(PROJECTION_CHECKPOINT_VERSION)
        );
        conn.execute_batch(
            "CREATE TRIGGER corrupt_trig BEFORE INSERT ON projection_checkpoints
             BEGIN SELECT RAISE(ABORT, 'corrupt malformed not a database'); END;",
        )
        .unwrap();
        open_case(&mut engine, "parent", None, dm(&[("area", json!("trig"))]));
        assert_seat_parity(engine.store(), &state_files, &spec, &fx.lead, now);
        assert_eq!(fs::metadata(&cache_path).unwrap().ino(), ino);
        drop(conn);
    }
}
