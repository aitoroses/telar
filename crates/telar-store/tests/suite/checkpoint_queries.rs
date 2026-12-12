#[cfg(test)]
mod tests {
    use rusqlite::Connection;
    use serde_json::{Map, Value, json};
    use std::collections::BTreeSet;
    use telar_core::case::{Engine, OpenCaseRequest};
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{Seq, TrailStore};
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::{ReadTable, SqliteTrailStore, ViewFilter, select_in_view};

    fn obj(val: &Value) -> DataMap {
        parse_exact_json(&val.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn two_proto_spec() -> InstallationSpec {
        let step = json!({
            "name": "finish", "from": "open", "to": "done",
            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}],
            "then": []
        });
        let raw = json!({
            "format": "telar.spec/1",
            "name": "store-ckpt-test",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "string", "nonEmpty": true}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "blind"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "parent",
            "protocols": {
                "parent": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "data", "children": ["child"], "steps": [step]},
                "child": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "data", "children": [], "steps": [step]}
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "case"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_json_str(&raw.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn seed_parent_and_child(
        engine: &mut Engine<SqliteTrailStore, ManualClock>,
    ) -> (CaseId, CaseId) {
        let r1 = engine
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                obj(&json!({"title": "r1"})),
            )
            .unwrap();
        engine.clock_mut().set(TimestampMs::new(200));
        engine
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("child").unwrap(),
                parent: Some(r1.case_id.clone()),
                for_role: None,
                scope: None,
                data: obj(&json!({"title": "c1"})),
            })
            .unwrap();
        engine.clock_mut().set(TimestampMs::new(300));
        let r2 = engine
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                obj(&json!({"title": "r2"})),
            )
            .unwrap();
        (r1.case_id, r2.case_id)
    }

    #[test]
    fn sqlite_checkpoint_head_meta_fact_digest_at_and_root_openings() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        assert!(!store.has_spec_artifacts().unwrap());
        assert_eq!(store.head_meta().unwrap(), None);
        assert_eq!(store.fact_digest_at(Seq::new(1).unwrap()).unwrap(), None);
        assert_eq!(store.read_root_openings().unwrap().len(), 0);

        let mut engine = Engine::new(
            two_proto_spec(),
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        assert!(engine.store().has_spec_artifacts().unwrap());
        assert_eq!(engine.store().head_meta().unwrap(), None);

        let (first_case, second_case) = seed_parent_and_child(&mut engine);
        let all = engine.store().read_all().unwrap();
        let head = engine.store().head_meta().unwrap().unwrap();
        assert_eq!(head.first_fact_digest, all[0].row_digest());
        assert_eq!(head.last_seq.as_u64(), 3);
        assert_eq!(head.last_fact_digest, all[2].row_digest());
        assert_eq!(head.last_at_ms, TimestampMs::new(300));
        assert_eq!(
            engine.store().fact_digest_at(Seq::new(2).unwrap()).unwrap(),
            Some(all[1].row_digest())
        );
        assert_eq!(
            engine
                .store()
                .fact_digest_at(Seq::new(99).unwrap())
                .unwrap(),
            None
        );
        assert_eq!(
            engine
                .store()
                .read_root_openings()
                .unwrap()
                .into_iter()
                .filter_map(|e| e.case_id)
                .collect::<Vec<_>>(),
            vec![first_case.as_str(), second_case.as_str()]
        );
        assert_checkpoint_query_plans(&engine);
    }

    fn assert_checkpoint_query_plans(engine: &Engine<SqliteTrailStore, ManualClock>) {
        let query_plan = |sql: &str| -> Vec<String> {
            engine
                .store()
                .handle()
                .query_rows(sql, &[], |row| row.get::<_, String>(3))
                .unwrap()
        };
        let roots_plan = query_plan(
            "EXPLAIN QUERY PLAN SELECT seq FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IS NULL ORDER BY seq ASC",
        );
        assert!(
            roots_plan.iter().any(|l| l.contains("idx_facts_kind_seq")),
            "expected idx_facts_kind_seq in query plan, got {roots_plan:?}"
        );
        let pk_plan = query_plan("EXPLAIN QUERY PLAN SELECT seq FROM facts WHERE seq = 2");
        assert!(
            pk_plan.iter().any(|l| l.contains("INTEGER PRIMARY KEY")),
            "expected INTEGER PRIMARY KEY lookup, got {pk_plan:?}"
        );
    }

    fn files_power(dir: &telar_scratch::Scratch) -> FilesPower {
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn open_file_engine(dir: &telar_scratch::Scratch) -> StoreEngine {
        let power = files_power(dir);
        let store =
            SqliteTrailStore::open_granted(power.open_sqlite("trail.sqlite").unwrap()).unwrap();
        Engine::new(
            two_proto_spec(),
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn seed_closed_seats(tag: &str, unrelated: usize) -> (telar_scratch::Scratch, Vec<String>) {
        let dir = scratch(tag).unwrap();
        let mut eng = open_file_engine(&dir);
        let (proto, role) = (
            ProtocolName::new("parent").unwrap(),
            RoleName::new("worker").unwrap(),
        );
        let target_case = eng
            .open_case(&proto, obj(&json!({"title": "target"})))
            .unwrap()
            .case_id;
        let mut targets = Vec::new();
        for _ in 0..2 {
            let key = SeatKey::Case {
                case_id: target_case.clone(),
            };
            let sid = eng.bind_seat(role.clone(), key).unwrap().seat_id;
            eng.close_seat(&sid).unwrap();
            targets.push(sid.as_str().to_owned());
        }
        for idx in 0..unrelated {
            let cid = eng
                .open_case(&proto, obj(&json!({"title": format!("u-{idx}")})))
                .unwrap()
                .case_id;
            let sid = eng
                .bind_seat(role.clone(), SeatKey::Case { case_id: cid })
                .unwrap()
                .seat_id;
            eng.close_seat(&sid).unwrap();
        }
        let reversed = vec![targets[1].clone(), targets[0].clone()];
        let rows = eng.store().read_seat_closed_for_seats(&reversed).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].seq < rows[1].seq);
        (dir, targets)
    }

    fn measure_prod_seat_closed(store: &SqliteTrailStore, seats: &[String]) -> (i64, i64) {
        let reversed = vec![seats[1].clone(), seats[0].clone()];
        let before = store.handle().query_stats();
        let rows = store.read_seat_closed_for_seats(&reversed).unwrap();
        let after = store.handle().query_stats();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].seq < rows[1].seq);
        (
            after.0.saturating_sub(before.0),
            after.1.saturating_sub(before.1),
        )
    }

    fn has_seat_closed_index(dir: &telar_scratch::Scratch) -> bool {
        let conn = Connection::open(dir.join("trail.sqlite")).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_facts_seat_closed_seat_seq'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        count == 1
    }

    fn open_ro_store(dir: &telar_scratch::Scratch) -> SqliteTrailStore {
        let db = files_power(dir)
            .open_existing_sqlite("trail.sqlite")
            .unwrap();
        SqliteTrailStore::open_existing_granted(db).unwrap()
    }

    fn open_rw_store(dir: &telar_scratch::Scratch) -> SqliteTrailStore {
        let db = files_power(dir)
            .open_existing_sqlite_rw("trail.sqlite")
            .unwrap();
        SqliteTrailStore::open_existing_granted(db).unwrap()
    }

    #[test]
    fn seat_closed_lookup_uses_partial_index_on_fresh_and_upgraded_trails() {
        let (small_dir, small_seats) = seed_closed_seats("store-seat-closed-small", 10);
        let (large_dir, large_seats) = seed_closed_seats("store-seat-closed-large", 300);
        assert!(has_seat_closed_index(&small_dir) && has_seat_closed_index(&large_dir));

        let check_const = |small: (i64, i64), large: (i64, i64), label: &str| {
            assert_eq!((small.1, large.1), (0, 0), "{label} fullscan");
            assert!(
                large.0 <= small.0.saturating_add(30),
                "{label} VM steps grew: small={}, large={}",
                small.0,
                large.0
            );
        };
        check_const(
            measure_prod_seat_closed(&open_ro_store(&small_dir), &small_seats),
            measure_prod_seat_closed(&open_ro_store(&large_dir), &large_seats),
            "fresh",
        );
        for dir in [&small_dir, &large_dir] {
            let conn = Connection::open(dir.join("trail.sqlite")).unwrap();
            conn.execute_batch("DROP INDEX idx_facts_seat_closed_seat_seq;")
                .unwrap();
            assert!(!has_seat_closed_index(dir));
        }
        let unmigrated_small = measure_prod_seat_closed(&open_ro_store(&small_dir), &small_seats);
        let unmigrated_large = measure_prod_seat_closed(&open_ro_store(&large_dir), &large_seats);
        assert_eq!(
            (unmigrated_small.1, unmigrated_large.1),
            (0, 0),
            "unmigrated read-only seat-closed fallback must use idx_facts_kind_seq without fullscan"
        );
        assert!(!has_seat_closed_index(&small_dir) && !has_seat_closed_index(&large_dir));
        check_const(
            measure_prod_seat_closed(&open_rw_store(&small_dir), &small_seats),
            measure_prod_seat_closed(&open_rw_store(&large_dir), &large_seats),
            "upgraded-rw",
        );
        assert!(has_seat_closed_index(&small_dir) && has_seat_closed_index(&large_dir));
        check_const(
            measure_prod_seat_closed(&open_ro_store(&small_dir), &small_seats),
            measure_prod_seat_closed(&open_ro_store(&large_dir), &large_seats),
            "upgraded-ro",
        );
    }

    type StoreEngine = Engine<SqliteTrailStore, ManualClock>;
    type ViewRows = (Vec<Map<String, Value>>, i64, i64);

    fn seed_view_store(cases: usize) -> (StoreEngine, BTreeSet<String>, u64) {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let mut eng = Engine::new(
            two_proto_spec(),
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let proto = ProtocolName::new("parent").unwrap();
        let mut ids = BTreeSet::new();
        for idx in 0..cases {
            let cid = eng
                .open_case(&proto, obj(&json!({"title": format!("c-{idx}")})))
                .unwrap()
                .case_id;
            ids.insert(cid.as_str().to_owned());
        }
        let upto = eng.last_seq();
        (eng, ids, upto)
    }

    fn run_view_sql(
        store: &SqliteTrailStore,
        filter: &ViewFilter<'_>,
        sql: &str,
        case_id: Option<&str>,
    ) -> ViewRows {
        let mut params = Map::new();
        if let Some(cid) = case_id {
            params.insert(String::from("c"), json!(cid));
        }
        let before = store.handle().query_stats();
        let rows =
            select_in_view(store, filter, (sql, &params), &[], &mut |_| Ok(Vec::new())).unwrap();
        let after = store.handle().query_stats();
        (
            rows,
            after.0.saturating_sub(before.0),
            after.1.saturating_sub(before.1),
        )
    }

    #[test]
    fn select_in_view_seeks_target_case_at_constant_steps_and_blocks_direct_main_reads() {
        let (small_eng, small_cases, small_upto) = seed_view_store(5);
        let (large_eng, large_cases, large_upto) = seed_view_store(150);
        let seats = BTreeSet::from([String::from("s-000001")]);
        let small_filter = ViewFilter {
            cases: &small_cases,
            seats: &seats,
            seat: Some("s-000001"),
            upto: small_upto,
        };
        let large_filter = ViewFilter {
            cases: &large_cases,
            seats: &seats,
            seat: Some("s-000001"),
            upto: large_upto,
        };
        for sql in [
            "SELECT seq, kind FROM facts WHERE case_id = :c ORDER BY seq ASC",
            "SELECT rowid, kind FROM facts WHERE case_id = :c ORDER BY rowid ASC",
            "SELECT f.rowid AS r, f._rowid_ AS r2, f.oid AS r3, f.kind FROM facts f WHERE f.case_id = :c ORDER BY f.rowid ASC",
        ] {
            let (sr, small_vm, small_scan) =
                run_view_sql(small_eng.store(), &small_filter, sql, Some("c-000001"));
            let (lr, large_vm, large_scan) =
                run_view_sql(large_eng.store(), &large_filter, sql, Some("c-000001"));
            assert_eq!((sr.len(), lr.len(), small_scan, large_scan), (1, 1, 0, 0));
            assert_eq!(sr, lr);
            assert!(
                large_vm <= small_vm.saturating_add(30),
                "select_in_view VM steps grew for `{sql}`: small={small_vm}, large={large_vm}"
            );
        }
        let only_first = BTreeSet::from([String::from("c-000001")]);
        let narrow = ViewFilter {
            cases: &only_first,
            seats: &seats,
            seat: Some("s-000001"),
            upto: small_upto,
        };
        assert_eq!(
            run_view_sql(
                small_eng.store(),
                &narrow,
                "SELECT rowid, kind FROM facts WHERE case_id = :c",
                Some("c-000002")
            )
            .0
            .len(),
            0
        );
        assert_bypasses_blocked(small_eng.store(), &narrow);
    }

    fn assert_bypasses_blocked(store: &SqliteTrailStore, filter: &ViewFilter<'_>) {
        for bypass in [
            "SELECT seq FROM main.facts",
            "SELECT rowid FROM main.facts",
            "SELECT id FROM _telar_cases",
            "SELECT name FROM main.sqlite_master",
        ] {
            assert!(
                select_in_view(store, filter, (bypass, &Map::new()), &[], &mut |_| Ok(
                    Vec::new()
                ))
                .is_err(),
                "expected authorizer to block bypass SQL: {bypass}"
            );
        }
    }

    #[test]
    fn select_in_view_preserves_rowid_star_and_artifact_table_parity_with_host() {
        let (eng, cases, upto) = seed_view_store(20);
        let seats = BTreeSet::from([String::from("s-000001")]);
        let filter = ViewFilter {
            cases: &cases,
            seats: &seats,
            seat: Some("s-000001"),
            upto,
        };
        let mut params = Map::new();
        params.insert(String::from("c"), json!("c-000001"));
        let rm_tables = [ReadTable {
            name: "cases",
            columns: &["id"],
        }];
        let fill = &mut |_: &BTreeSet<String>| Ok(vec![vec![vec![json!("c-000001")]]]);
        for sql in [
            "SELECT rowid, kind FROM facts WHERE case_id = :c ORDER BY rowid",
            "SELECT rowid AS rowid, kind FROM facts WHERE case_id = :c ORDER BY rowid",
            "SELECT * FROM facts WHERE case_id = :c AND rowid > 0",
            "SELECT * FROM facts WHERE case_id = :c UNION ALL SELECT 0, 'b', 'i', 0, 'sentinel', 'x', 'v', 's', NULL, 'm', '{}'",
            "SELECT rowid AS rid, * FROM facts WHERE case_id = :c",
            "SELECT _rowid_ AS a, oid AS b, rowid AS c, seq FROM facts WHERE case_id = :c",
            "SELECT f.rowid, c.rowid FROM facts f JOIN cases c ON c.id = f.case_id WHERE f.case_id = :c",
            "WITH rows AS (SELECT seq, kind, payload FROM facts WHERE case_id = :c) SELECT r.seq, e.key AS k, e.value AS v FROM rows r, json_each(r.payload) e ORDER BY r.seq, e.key",
            "SELECT c.id, e.key AS k, e.value AS v FROM cases c, json_each('[\"a\",\"b\"]') e ORDER BY e.key",
            "SELECT c.id, t.key AS k FROM cases c, json_tree('{\"x\":1}') t WHERE t.key IS NOT NULL ORDER BY t.key",
            "SELECT rowid, cases_hash FROM spec_artifacts ORDER BY rowid",
            "SELECT rowid, rules_hash FROM rules_artifacts ORDER BY rowid",
        ] {
            let p = if sql.contains(":c") {
                params.clone()
            } else {
                Map::new()
            };
            let host = eng.store().select_rows(sql, &p, &rm_tables, fill).unwrap();
            let scoped = select_in_view(eng.store(), &filter, (sql, &p), &rm_tables, fill).unwrap();
            assert_eq!(scoped, host, "host vs scoped parity failed for `{sql}`");
        }
    }
}
