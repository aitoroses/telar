#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::{
        HostPassRecord, HostPassStore, QueryCacheEntry, QueryCacheStore, ReadTable,
        SqliteTrailStore,
    };

    const ITEMS: [ReadTable; 1] = [ReadTable {
        name: "items",
        columns: &["id", "label"],
    }];

    fn granted_files(tag: &str) -> (telar_scratch::Scratch, FilesPower) {
        let dir = scratch(tag).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        (dir, files)
    }

    fn item_rows(count: usize) -> Vec<Vec<Value>> {
        (0..count)
            .map(|i| vec![json!(i64::try_from(i).unwrap()), json!(format!("item-{i}"))])
            .collect()
    }

    #[test]
    fn insert_rows_batched_handles_multi_chunks_and_readonly_store() {
        let (_dir, files) = granted_files("store-insert-batched");
        let rw = files.open_sqlite("trail.sqlite").unwrap();
        drop(SqliteTrailStore::open_granted(rw).unwrap());
        let ro = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(ro).unwrap();

        let rows = store
            .select_rows(
                "SELECT COUNT(*) AS n, MIN(id) AS first_id, MAX(id) AS last_id FROM items",
                &Map::new(),
                &ITEMS,
                &mut |read| {
                    assert!(read.contains("items"));
                    Ok(vec![item_rows(137)])
                },
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["n"], json!(137));
        assert_eq!(rows[0]["first_id"], json!(0));
        assert_eq!(rows[0]["last_id"], json!(136));

        let bad = store.select_rows(
            "SELECT COUNT(*) AS n FROM items",
            &Map::new(),
            &ITEMS,
            &mut |_| Ok(vec![vec![vec![json!(1), json!("ok")], vec![json!(2)]]]),
        );
        assert!(bad.is_err());

        let after_err = store
            .select_rows(
                "SELECT COUNT(*) AS n FROM items",
                &Map::new(),
                &ITEMS,
                &mut |_| Ok(vec![item_rows(51)]),
            )
            .unwrap();
        assert_eq!(after_err[0]["n"], json!(51));
    }

    #[test]
    fn host_pass_store_enforces_retention() {
        let (_dir, files) = granted_files("store-host-passes");
        let db = files.open_sqlite("host-passes.sqlite").unwrap();
        let mut store = HostPassStore::open(db).unwrap();
        for i in 1..=25_i64 {
            store
                .record(
                    &HostPassRecord {
                        at_ms: i * 1_000,
                        duration_ms: i,
                        facts_replayed: i % 3,
                        runner_spawns: i % 2,
                        trail_head_seq: i,
                    },
                    10,
                )
                .unwrap();
        }
        let rows = store.read_all().unwrap();
        assert_eq!(rows.len(), 10);
        assert_eq!(rows.first().unwrap().seq, 16);
        assert_eq!(rows.last().unwrap().seq, 25);
    }

    #[test]
    fn query_cache_store_prunes_stale_head_and_caps_rows() {
        let (_dir, files) = granted_files("store-query-cache");
        let db = files.open_sqlite("query-cache.sqlite").unwrap();
        let mut store = QueryCacheStore::open(db).unwrap();
        store
            .put(
                &QueryCacheEntry {
                    cache_key: "k-old",
                    trail_head_seq: 1,
                    created_at_ms: 100,
                    rows_json: "[]",
                },
                3,
            )
            .unwrap();
        for i in 1..=5_i64 {
            store
                .put(
                    &QueryCacheEntry {
                        cache_key: &format!("k-{i}"),
                        trail_head_seq: 2,
                        created_at_ms: 200 + i,
                        rows_json: &format!("[{{\"n\":{i}}}]"),
                    },
                    3,
                )
                .unwrap();
        }
        assert_eq!(store.get("k-old").unwrap(), None);
        assert_eq!(store.get("k-1").unwrap(), None);
        assert_eq!(store.get("k-2").unwrap(), None);
        assert_eq!(store.get("k-3").unwrap().as_deref(), Some("[{\"n\":3}]"));
        assert_eq!(store.get("k-5").unwrap().as_deref(), Some("[{\"n\":5}]"));
    }
}
