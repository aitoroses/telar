use super::map_files_err;
use rusqlite::{ToSql, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{
    CHECKPOINT_VERSION, CheckpointCoverage, CheckpointWrite, StoredCaseRecord,
    StoredCheckpointMeta, StoredSeatRecord, StoredWorldCheckpoint,
};
use telar_core::trail::StoreError;
use telar_powers::files::{FilesError, GrantedSqlite, GrantedTx};

const INIT_CHECKPOINT_SQL: &str = "
CREATE TABLE IF NOT EXISTS checkpoint_meta (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    meta_json TEXT    NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS checkpoint_cases (
    case_id     TEXT    PRIMARY KEY NOT NULL,
    phase       TEXT    NOT NULL,
    has_pending INTEGER NOT NULL,
    record_json TEXT    NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_checkpoint_cases_phase ON checkpoint_cases(phase);
CREATE INDEX IF NOT EXISTS idx_checkpoint_cases_pending ON checkpoint_cases(has_pending);

CREATE TABLE IF NOT EXISTS checkpoint_seats (
    seat_id     TEXT PRIMARY KEY NOT NULL,
    phase       TEXT NOT NULL,
    record_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_checkpoint_seats_phase ON checkpoint_seats(phase);
";

const HAS_TABLES_SQL: &str = "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('checkpoint_meta', 'checkpoint_cases', 'checkpoint_seats')";
const SELECT_META_SQL: &str = "SELECT meta_json FROM checkpoint_meta WHERE id = 1";
const UPSERT_META_SQL: &str =
    "INSERT OR REPLACE INTO checkpoint_meta (id, meta_json) VALUES (1, ?1)";
const SELECT_ALL_CASES_SQL: &str = "SELECT record_json FROM checkpoint_cases ORDER BY case_id ASC";
const SELECT_ALL_SEATS_SQL: &str = "SELECT record_json FROM checkpoint_seats ORDER BY seat_id ASC";
const SELECT_OPEN_CASES_SQL: &str = "SELECT record_json FROM checkpoint_cases WHERE phase NOT IN ('closed', 'cancelled') OR has_pending != 0 ORDER BY case_id ASC";
const SELECT_FIRST_CASE_SQL: &str =
    "SELECT record_json FROM checkpoint_cases ORDER BY case_id ASC LIMIT 1";
const SELECT_ACTIVE_SEATS_SQL: &str =
    "SELECT record_json FROM checkpoint_seats WHERE phase = 'active' ORDER BY seat_id ASC";
const SELECT_ACTIVE_OR_SEAT_SQL: &str = "SELECT record_json FROM checkpoint_seats WHERE phase = 'active' OR seat_id = ?1 ORDER BY seat_id ASC";
const UPSERT_CASE_SQL: &str = "INSERT OR REPLACE INTO checkpoint_cases (case_id, phase, has_pending, record_json) VALUES (?1, ?2, ?3, ?4)";
const UPSERT_SEAT_SQL: &str =
    "INSERT OR REPLACE INTO checkpoint_seats (seat_id, phase, record_json) VALUES (?1, ?2, ?3)";

#[derive(Debug)]
pub struct ReplayCheckpointStore {
    db: GrantedSqlite,
    has_tables: bool,
}

impl ReplayCheckpointStore {
    pub fn open(db: GrantedSqlite) -> Result<Self, StoreError> {
        db.execute_batch(INIT_CHECKPOINT_SQL)
            .map_err(|err| map_files_err(&err))?;
        Ok(Self {
            db,
            has_tables: true,
        })
    }

    pub fn open_existing(db: GrantedSqlite) -> Result<Self, StoreError> {
        let tables = db
            .query_rows(HAS_TABLES_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        let has_tables = tables.len() == 3;
        Ok(Self { db, has_tables })
    }

    pub fn read_meta(&self) -> Result<Option<StoredCheckpointMeta>, StoreError> {
        if !self.has_tables {
            return Ok(None);
        }
        let rows = self
            .db
            .query_rows(SELECT_META_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        let Some(raw) = rows.first() else {
            return Ok(None);
        };
        serde_json::from_str(raw)
            .map(Some)
            .map_err(|err| StoreError::Backend {
                message: format!("corrupt checkpoint_meta: {err}"),
            })
    }

    pub fn read_all(&self) -> Result<Option<StoredWorldCheckpoint>, StoreError> {
        let Some(meta) = self.read_meta()? else {
            return Ok(None);
        };
        let case_rows = self
            .db
            .query_rows(SELECT_ALL_CASES_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        let seat_rows = self
            .db
            .query_rows(SELECT_ALL_SEATS_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        let cases = parse_case_rows(&case_rows)?;
        let seats = parse_seat_rows(&seat_rows)?;
        Ok(Some(StoredWorldCheckpoint { meta, cases, seats }))
    }

    pub fn read_compact_subset(
        &self,
        seat_id: Option<&str>,
    ) -> Result<Option<StoredWorldCheckpoint>, StoreError> {
        let Some(meta) = self.read_meta()? else {
            return Ok(None);
        };
        let seats = self.read_compact_seats(seat_id)?;
        let mut by_id = self.read_initial_compact_cases()?;
        let bound_ids = seat_bound_case_ids(&seats, seat_id);
        let child_scope = if seat_id.is_none() || bound_ids.is_empty() {
            ChildScope::AllOpen
        } else {
            ChildScope::BoundOnly
        };
        let mut wanted = bound_ids.clone();
        collect_case_neighbors(&by_id, &bound_ids, child_scope, &mut wanted);
        self.load_missing_cases(&mut by_id, &wanted)?;
        if !bound_ids.is_empty() {
            let mut bound_neighbors = BTreeSet::new();
            for rec in bound_ids.iter().filter_map(|cid| by_id.get(cid)) {
                collect_single_case_neighbors(rec, &mut bound_neighbors);
            }
            self.load_missing_cases(&mut by_id, &bound_neighbors)?;
        }
        if by_id.is_empty() {
            self.load_first_case(&mut by_id)?;
        }
        Ok(Some(StoredWorldCheckpoint {
            meta,
            cases: by_id.into_values().collect(),
            seats,
        }))
    }

    pub fn replace_all(&mut self, checkpoint: &StoredWorldCheckpoint) -> Result<(), StoreError> {
        let meta_json = encode_meta(&checkpoint.meta)?;
        let encoded_cases = encode_case_rows(&checkpoint.cases)?;
        let encoded_seats = encode_seat_rows(&checkpoint.seats)?;
        let target_first = checkpoint.meta.first_fact_id.as_deref();
        let target_seq = checkpoint.meta.last_seq;
        let target_cov = checkpoint.meta.coverage;
        self.db
            .with_transaction(|tx| {
                if read_meta_in_tx(tx)?
                    .is_some_and(|e| should_keep_existing(&e, target_first, target_seq, target_cov))
                {
                    return Ok(());
                }
                tx.execute("DELETE FROM checkpoint_cases", &[])?;
                tx.execute("DELETE FROM checkpoint_seats", &[])?;
                tx.execute("DELETE FROM checkpoint_meta", &[])?;
                write_encoded_rows(tx, &encoded_cases, &encoded_seats, &meta_json)
            })
            .map_err(|err| map_files_err(&err))
    }

    pub fn apply_delta(&mut self, write: &CheckpointWrite) -> Result<(), StoreError> {
        let meta_json = encode_meta(&write.meta)?;
        let encoded_cases = encode_case_rows(&write.cases)?;
        let encoded_seats = encode_seat_rows(&write.seats)?;
        self.db
            .with_transaction(|tx| {
                let Some(existing) = read_meta_in_tx(tx)? else {
                    return Ok(());
                };
                let same_base = existing.cache_version == CHECKPOINT_VERSION
                    && existing.first_fact_id == write.base_first_fact_id
                    && existing.last_seq == write.base_last_seq;
                if !same_base {
                    return Ok(());
                }
                write_encoded_rows(tx, &encoded_cases, &encoded_seats, &meta_json)
            })
            .map_err(|err| map_files_err(&err))
    }

    fn read_initial_compact_cases(&self) -> Result<BTreeMap<String, StoredCaseRecord>, StoreError> {
        let rows = self
            .db
            .query_rows(SELECT_OPEN_CASES_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        let mut by_id = BTreeMap::new();
        for rec in parse_case_rows(&rows)? {
            by_id.insert(rec.case_id().to_owned(), rec);
        }
        Ok(by_id)
    }

    fn load_first_case(
        &self,
        by_id: &mut BTreeMap<String, StoredCaseRecord>,
    ) -> Result<(), StoreError> {
        let first = self
            .db
            .query_rows(SELECT_FIRST_CASE_SQL, &[], |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        for rec in parse_case_rows(&first)? {
            by_id.insert(rec.case_id().to_owned(), rec);
        }
        Ok(())
    }

    fn read_compact_seats(
        &self,
        seat_id: Option<&str>,
    ) -> Result<Vec<StoredSeatRecord>, StoreError> {
        let rows = match seat_id {
            Some(sid) => self
                .db
                .query_rows(SELECT_ACTIVE_OR_SEAT_SQL, &[&sid], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(|err| map_files_err(&err))?,
            None => self
                .db
                .query_rows(SELECT_ACTIVE_SEATS_SQL, &[], |row| row.get::<_, String>(0))
                .map_err(|err| map_files_err(&err))?,
        };
        parse_seat_rows(&rows)
    }

    fn load_missing_cases(
        &self,
        by_id: &mut BTreeMap<String, StoredCaseRecord>,
        wanted: &BTreeSet<String>,
    ) -> Result<(), StoreError> {
        let missing: Vec<&str> = wanted
            .iter()
            .filter(|id| !by_id.contains_key(*id))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let placeholders = vec!["?"; missing.len()].join(", ");
        let sql = format!(
            "SELECT record_json FROM checkpoint_cases WHERE case_id IN ({placeholders}) ORDER BY case_id ASC"
        );
        let refs: Vec<&dyn ToSql> = missing.iter().map(|id| -> &dyn ToSql { id }).collect();
        let rows = self
            .db
            .query_rows(&sql, &refs, |row| row.get::<_, String>(0))
            .map_err(|err| map_files_err(&err))?;
        for rec in parse_case_rows(&rows)? {
            by_id.insert(rec.case_id().to_owned(), rec);
        }
        Ok(())
    }
}

fn seat_bound_case_ids(seats: &[StoredSeatRecord], seat_id: Option<&str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for seat in seats {
        if seat_id.is_none_or(|sid| seat.seat_id() == sid)
            && let Some(cid) = seat.bound_case_id()
        {
            out.insert(cid.to_owned());
        }
    }
    out
}

fn write_encoded_rows(
    tx: &GrantedTx<'_>,
    cases: &[EncodedCaseRow],
    seats: &[EncodedSeatRow],
    meta_json: &str,
) -> Result<(), FilesError> {
    for (cid, phase, pending, json) in cases {
        tx.execute(UPSERT_CASE_SQL, params![cid, phase, pending, json])?;
    }
    for (sid, phase, json) in seats {
        tx.execute(UPSERT_SEAT_SQL, params![sid, phase, json])?;
    }
    tx.execute(UPSERT_META_SQL, params![meta_json])?;
    Ok(())
}

fn should_keep_existing(
    existing: &StoredCheckpointMeta,
    target_first: Option<&str>,
    target_seq: u64,
    target_cov: CheckpointCoverage,
) -> bool {
    existing.cache_version == CHECKPOINT_VERSION
        && existing.first_fact_id.as_deref() == target_first
        && existing.last_seq >= target_seq
        && (existing.coverage == target_cov
            || (existing.coverage == CheckpointCoverage::Full
                && target_cov == CheckpointCoverage::Active))
}

fn read_meta_in_tx(tx: &GrantedTx<'_>) -> Result<Option<StoredCheckpointMeta>, FilesError> {
    let rows = tx.query_rows(SELECT_META_SQL, &[], |row| row.get::<_, String>(0))?;
    let Some(raw) = rows.first() else {
        return Ok(None);
    };
    Ok(serde_json::from_str(raw).ok())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildScope {
    AllOpen,
    BoundOnly,
}

fn collect_case_neighbors(
    by_id: &BTreeMap<String, StoredCaseRecord>,
    bound_ids: &BTreeSet<String>,
    child_scope: ChildScope,
    wanted: &mut BTreeSet<String>,
) {
    for rec in by_id.values() {
        for ancestor in rec.lineage_case_ids() {
            wanted.insert(ancestor.to_owned());
        }
        if child_scope == ChildScope::AllOpen || bound_ids.contains(rec.case_id()) {
            for child in rec.children() {
                wanted.insert(child.clone());
            }
        }
        for target in rec.wait_target_case_ids() {
            wanted.insert(target.to_owned());
        }
        collect_data_case_refs(&rec.data_json, wanted);
    }
}

fn collect_single_case_neighbors(rec: &StoredCaseRecord, wanted: &mut BTreeSet<String>) {
    for ancestor in rec.lineage_case_ids() {
        wanted.insert(ancestor.to_owned());
    }
    for child in rec.children() {
        wanted.insert(child.clone());
    }
    for target in rec.wait_target_case_ids() {
        wanted.insert(target.to_owned());
    }
    collect_data_case_refs(&rec.data_json, wanted);
}

fn collect_data_case_refs(data_json: &str, wanted: &mut BTreeSet<String>) {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(data_json) else {
        return;
    };
    for value in map.values() {
        let Value::Array(items) = value else {
            continue;
        };
        for item in items {
            if let Some(raw) = item.as_str()
                && raw.starts_with("c-")
            {
                wanted.insert(raw.to_owned());
            }
        }
    }
}

fn parse_case_rows(rows: &[String]) -> Result<Vec<StoredCaseRecord>, StoreError> {
    let mut out = Vec::with_capacity(rows.len());
    for raw in rows {
        let item = serde_json::from_str(raw).map_err(|err| StoreError::Backend {
            message: format!("corrupt row in checkpoint_cases: {err}"),
        })?;
        out.push(item);
    }
    Ok(out)
}

fn parse_seat_rows(rows: &[String]) -> Result<Vec<StoredSeatRecord>, StoreError> {
    let mut out = Vec::with_capacity(rows.len());
    for raw in rows {
        let item = serde_json::from_str(raw).map_err(|err| StoreError::Backend {
            message: format!("corrupt row in checkpoint_seats: {err}"),
        })?;
        out.push(item);
    }
    Ok(out)
}

fn encode_meta(meta: &StoredCheckpointMeta) -> Result<String, StoreError> {
    serde_json::to_string(meta).map_err(|err| StoreError::Backend {
        message: format!("failed to encode checkpoint meta JSON: {err}"),
    })
}

type EncodedCaseRow = (String, String, i64, String);
type EncodedSeatRow = (String, String, String);

fn encode_case_rows(cases: &[StoredCaseRecord]) -> Result<Vec<EncodedCaseRow>, StoreError> {
    let mut out = Vec::with_capacity(cases.len());
    for rec in cases {
        let json = serde_json::to_string(rec).map_err(|err| StoreError::Backend {
            message: format!("failed to encode checkpoint case JSON: {err}"),
        })?;
        out.push((
            rec.case_id().to_owned(),
            rec.phase().to_owned(),
            i64::from(rec.has_pending()),
            json,
        ));
    }
    Ok(out)
}

fn encode_seat_rows(seats: &[StoredSeatRecord]) -> Result<Vec<EncodedSeatRow>, StoreError> {
    let mut out = Vec::with_capacity(seats.len());
    for rec in seats {
        let json = serde_json::to_string(rec).map_err(|err| StoreError::Backend {
            message: format!("failed to encode checkpoint seat JSON: {err}"),
        })?;
        out.push((rec.seat_id().to_owned(), rec.phase().to_owned(), json));
    }
    Ok(out)
}
