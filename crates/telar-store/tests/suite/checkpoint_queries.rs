#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{Engine, OpenCaseRequest};
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, ProtocolName, StoredInstallationSpec, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::trail::{Seq, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};
    use telar_store::sqlite::SqliteTrailStore;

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
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "parent",
            "protocols": {
                "parent": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "data", "children": ["child"], "steps": [step]},
                "child": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "data", "children": [], "steps": [step]}
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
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
}
