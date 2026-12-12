use super::map_files_err;
use rusqlite::params;
use telar_core::trail::StoreError;
use telar_powers::files::GrantedSqlite;

const INIT_CACHE: &str = "CREATE TABLE IF NOT EXISTS query_cache (cache_key TEXT PRIMARY KEY NOT NULL, trail_head_seq INTEGER NOT NULL, created_at_ms INTEGER NOT NULL, rows_json TEXT NOT NULL) STRICT";
const PUT_CACHE: &str = "INSERT OR REPLACE INTO query_cache (cache_key, trail_head_seq, created_at_ms, rows_json) VALUES (?1, ?2, ?3, ?4)";
const PRUNE_CACHE: &str = "DELETE FROM query_cache WHERE trail_head_seq != ?1";
const CAP_CACHE: &str = "DELETE FROM query_cache WHERE cache_key NOT IN (SELECT cache_key FROM query_cache ORDER BY created_at_ms DESC, cache_key DESC LIMIT ?1)";
const INIT_PASSES: &str = "CREATE TABLE IF NOT EXISTS host_passes (seq INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL, facts_replayed INTEGER NOT NULL, runner_spawns INTEGER NOT NULL, trail_head_seq INTEGER NOT NULL) STRICT";
const PUT_PASS: &str = "INSERT INTO host_passes (at_ms, duration_ms, facts_replayed, runner_spawns, trail_head_seq) VALUES (?1, ?2, ?3, ?4, ?5)";
const PRUNE_PASSES: &str = "DELETE FROM host_passes WHERE seq <= (SELECT seq FROM host_passes ORDER BY seq DESC LIMIT 1 OFFSET ?1)";
const ALL_PASSES: &str = "SELECT seq, at_ms, duration_ms, facts_replayed, runner_spawns, trail_head_seq FROM host_passes ORDER BY seq ASC";

fn has_table(db: &GrantedSqlite, name: &str) -> Result<bool, StoreError> {
    let rows = db
        .query_rows(
            "SELECT name FROM sqlite_master WHERE type='table' AND name = ?1",
            &[&name],
            |row| row.get::<_, String>(0),
        )
        .map_err(|err| map_files_err(&err))?;
    Ok(!rows.is_empty())
}

fn init_table(mut db: GrantedSqlite, ddl: &str) -> Result<GrantedSqlite, StoreError> {
    db.with_transaction(|tx| tx.execute(ddl, &[]).map(drop))
        .map_err(|err| map_files_err(&err))?;
    Ok(db)
}

#[derive(Debug, Clone, Copy)]
pub struct QueryCacheEntry<'a> {
    pub cache_key: &'a str,
    pub trail_head_seq: i64,
    pub created_at_ms: i64,
    pub rows_json: &'a str,
}

#[derive(Debug)]
pub struct QueryCacheStore(GrantedSqlite, bool);

impl QueryCacheStore {
    pub fn open(db: GrantedSqlite) -> Result<Self, StoreError> {
        Ok(Self(init_table(db, INIT_CACHE)?, true))
    }

    pub fn open_existing(db: GrantedSqlite) -> Result<Self, StoreError> {
        let ready = has_table(&db, "query_cache")?;
        Ok(Self(db, ready))
    }

    pub fn get(&self, cache_key: &str) -> Result<Option<String>, StoreError> {
        if !self.1 {
            return Ok(None);
        }
        Ok(self
            .0
            .query_rows(
                "SELECT rows_json FROM query_cache WHERE cache_key = ?1",
                &[&cache_key],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| map_files_err(&err))?
            .pop())
    }

    pub fn put(&mut self, e: &QueryCacheEntry<'_>, max_entries: i64) -> Result<(), StoreError> {
        self.0
            .with_transaction(|tx| {
                tx.execute(
                    PUT_CACHE,
                    params![e.cache_key, e.trail_head_seq, e.created_at_ms, e.rows_json],
                )?;
                tx.execute(PRUNE_CACHE, params![e.trail_head_seq])?;
                tx.execute(CAP_CACHE, params![max_entries]).map(drop)
            })
            .map_err(|err| map_files_err(&err))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPassRecord {
    pub at_ms: i64,
    pub duration_ms: i64,
    pub facts_replayed: i64,
    pub runner_spawns: i64,
    pub trail_head_seq: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPassRow {
    pub seq: i64,
    pub record: HostPassRecord,
}

#[derive(Debug)]
pub struct HostPassStore(GrantedSqlite, bool);

impl HostPassStore {
    pub fn open(db: GrantedSqlite) -> Result<Self, StoreError> {
        Ok(Self(init_table(db, INIT_PASSES)?, true))
    }

    pub fn open_existing(db: GrantedSqlite) -> Result<Self, StoreError> {
        let ready = has_table(&db, "host_passes")?;
        Ok(Self(db, ready))
    }

    pub fn record(&mut self, r: &HostPassRecord, max_rows: i64) -> Result<(), StoreError> {
        let args = params![
            r.at_ms,
            r.duration_ms,
            r.facts_replayed,
            r.runner_spawns,
            r.trail_head_seq
        ];
        self.0
            .with_transaction(|tx| {
                tx.execute(PUT_PASS, args)?;
                tx.execute(PRUNE_PASSES, params![max_rows]).map(drop)
            })
            .map_err(|err| map_files_err(&err))
    }

    pub fn read_all(&self) -> Result<Vec<HostPassRow>, StoreError> {
        if !self.1 {
            return Ok(Vec::new());
        }
        self.0
            .query_rows(ALL_PASSES, &[], |r| {
                Ok(HostPassRow {
                    seq: r.get(0)?,
                    record: HostPassRecord {
                        at_ms: r.get(1)?,
                        duration_ms: r.get(2)?,
                        facts_replayed: r.get(3)?,
                        runner_spawns: r.get(4)?,
                        trail_head_seq: r.get(5)?,
                    },
                })
            })
            .map_err(|err| map_files_err(&err))
    }
}
