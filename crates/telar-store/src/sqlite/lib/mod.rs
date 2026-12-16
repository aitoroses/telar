mod local;
mod projection;
mod state;
mod view;

pub use self::local::{StoredNoticeReply, StuckNoticeReplyStore};
pub use self::state::{
    HostPassRecord, HostPassRow, HostPassStore, QueryCacheEntry, QueryCacheStore,
};
use self::view::copy_view;
pub use self::view::{ViewFilter, select_in_view};

use core::fmt;
use core::str;
use rusqlite::types::{Type, Value as SqlValue, ValueRef};
use rusqlite::{Error as RusqliteError, Row, ToSql, params};
use serde_json::{Map, Number, Value};
use std::collections::BTreeSet;
use std::path::Path;
use telar_core::case::ActiveProjectionInputs;
use telar_core::protocol::{
    CaseId, CasesHash, JsonInteger, RulesSpec, parse_exact_json, sha256_bytes_hex, sha256_hex,
};
use telar_core::seat::SeatId;
use telar_core::trail::{
    Entry, Fact, Seq, StoreError, StoredEntry, StoredProvenance, StoredRulesArtifact,
    StoredSpecArtifact, TrailHeadMeta, TrailStore,
};
use telar_core::world::TimestampMs;
pub use telar_powers::files::StatementAudit;
use telar_powers::files::{FileIdentity, FilesError, GrantedSqlite};

pub type SelectedRow = Map<String, Value>;

#[derive(Debug)]
pub enum SelectError {
    Params(String),
    ReadModel(String),
    Store(StoreError),
}

#[derive(Debug, Clone, Copy)]
pub struct ReadTable {
    pub name: &'static str,
    pub columns: &'static [&'static str],
}

pub type TableRows = Vec<Vec<Value>>;
pub type FillReadModel<'a> = dyn FnMut(&BTreeSet<String>) -> Result<Vec<TableRows>, String> + 'a;

const INSERT_BATCH_SIZE: usize = 50;

impl fmt::Display for SelectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Params(message) | Self::ReadModel(message) => f.write_str(message),
            Self::Store(err) => err.fmt(f),
        }
    }
}

const INIT_DDL: &str = r"
PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;

CREATE TABLE IF NOT EXISTS spec_artifacts (
    cases_hash     TEXT    PRIMARY KEY NOT NULL,
    canonical_json TEXT    NOT NULL,
    stored_at_ms   INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_update
BEFORE UPDATE ON spec_artifacts
BEGIN
    SELECT RAISE(ABORT, 'spec_artifacts is append-only');
END;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_delete
BEFORE DELETE ON spec_artifacts
BEGIN
    SELECT RAISE(ABORT, 'spec_artifacts is append-only');
END;

CREATE TABLE IF NOT EXISTS facts (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id     TEXT    NOT NULL,
    id           TEXT    NOT NULL UNIQUE ON CONFLICT ABORT,
    at_ms        INTEGER NOT NULL,
    kind         TEXT    NOT NULL,
    case_id      TEXT,
    spec_version TEXT    NOT NULL REFERENCES spec_artifacts(cases_hash),
    source       TEXT    NOT NULL,
    ref          TEXT,
    method       TEXT    NOT NULL,
    payload      TEXT    NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS facts_no_update
BEFORE UPDATE ON facts
BEGIN
    SELECT RAISE(ABORT, 'trail is append-only');
END;

CREATE TRIGGER IF NOT EXISTS facts_no_delete
BEFORE DELETE ON facts
BEGIN
    SELECT RAISE(ABORT, 'trail is append-only');
END;

CREATE INDEX IF NOT EXISTS idx_facts_case_seq  ON facts(case_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_batch_seq ON facts(batch_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_kind_seq  ON facts(kind, seq);
";
const SEAT_CLOSED_IDX_DDL: &str = "CREATE INDEX IF NOT EXISTS idx_facts_seat_closed_seat_seq ON facts(json_extract(payload, '$.seat_id'), seq) WHERE kind = 'seat-closed';";

const RULES_DDL: &str = r"
CREATE TABLE IF NOT EXISTS rules_artifacts (
    rules_hash     TEXT    PRIMARY KEY NOT NULL,
    canonical_json TEXT    NOT NULL,
    stored_at_ms   INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS rules_artifacts_no_update
BEFORE UPDATE ON rules_artifacts
BEGIN
    SELECT RAISE(ABORT, 'rules_artifacts is append-only');
END;

CREATE TRIGGER IF NOT EXISTS rules_artifacts_no_delete
BEFORE DELETE ON rules_artifacts
BEGIN
    SELECT RAISE(ABORT, 'rules_artifacts is append-only');
END;
";

const FACT_COLUMNS: &str =
    "seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload";
const SELECT_ALL_SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts ORDER BY seq ASC";
const SELECT_CASE_SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE case_id = ?1 ORDER BY seq ASC";
const SELECT_SINCE_SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE seq > ?1 ORDER BY seq ASC";
const SELECT_ROOT_OPENINGS_SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IS NULL ORDER BY seq ASC";
const INSERT_FACT_SQL: &str = "INSERT INTO facts (batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

#[derive(Debug)]
pub struct SqliteTrailStore {
    db: GrantedSqlite,
}

pub type SelectQuery<'a> = (&'a str, &'a Map<String, Value>);
pub type SelectOutcome = Result<Vec<SelectedRow>, SelectError>;

impl SqliteTrailStore {
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let db = GrantedSqlite::open_in_memory().map_err(|err| map_files_err(&err))?;
        Self::open_granted(db)
    }

    #[must_use]
    pub fn file_provenance(&self) -> Option<(&Path, FileIdentity)> {
        self.db.opened_file()
    }

    #[must_use]
    pub fn is_provenance_protected(&self) -> bool {
        self.db.is_provenance_protected()
    }

    pub fn durable_head_digest(&self) -> Result<(u64, String), StoreError> {
        sqlite_facts_digest(&self.db)
    }

    pub fn read_active_projection(
        &self,
        target_seat: Option<&str>,
    ) -> Result<ActiveProjectionInputs, StoreError> {
        self.read_active_projection_between(target_seat, |_| {})
    }

    #[doc(hidden)]
    pub fn read_active_projection_between(
        &self,
        target_seat: Option<&str>,
        on_stage: impl FnMut(u8),
    ) -> Result<ActiveProjectionInputs, StoreError> {
        projection::read_active_projection_between(self, target_seat, on_stage)
    }

    pub fn read_case(&self, case: &CaseId) -> Result<Vec<StoredEntry>, StoreError> {
        let raw_rows = self
            .db
            .query_rows(SELECT_CASE_SQL, &[&case.as_str()], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        decode_raw_rows(raw_rows)
    }

    pub fn read_seat_closed_for_seats(&self, s: &[String]) -> Result<Vec<StoredEntry>, StoreError> {
        let q = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq ASC";
        let mut out = Vec::new();
        for id in s {
            let r = self.db.query_rows(q, &[&id.as_str()], map_raw_entry_row);
            out.extend(decode_raw_rows(r.map_err(|e| map_files_err(&e))?)?);
        }
        out.sort_by_key(|e| e.seq);
        Ok(out)
    }

    pub fn read_seat_work(&self, seat: &SeatId) -> Result<Vec<Entry>, StoreError> {
        let q = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE kind = 'work-recorded' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq ASC";
        let rows = self.db.query_rows(q, &[&seat.as_str()], map_raw_entry_row);
        let stored = decode_raw_rows(rows.map_err(|e| map_files_err(&e))?)?;
        stored
            .into_iter()
            .map(|raw| {
                let seq = raw.seq.unwrap_or_default();
                let entry = raw.check().map_err(|e| StoreError::Constraint {
                    message: format!("invalid work-recorded fact at seq {seq}: {e}"),
                })?;
                let owned =
                    matches!(entry.fact(), Fact::WorkRecorded { seat_id, .. } if seat_id == seat);
                owned
                    .then_some(entry)
                    .ok_or_else(|| StoreError::Constraint {
                        message: format!("fact at seq {seq} is not work recorded by {seat}"),
                    })
            })
            .collect()
    }

    pub fn has_spec_artifacts(&self) -> Result<bool, StoreError> {
        let rows = self
            .db
            .query_rows("SELECT 1 FROM spec_artifacts LIMIT 1", &[], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|err| map_files_err(&err))?;
        Ok(!rows.is_empty())
    }

    pub fn read_root_openings(&self) -> Result<Vec<StoredEntry>, StoreError> {
        let raw_rows = self
            .db
            .query_rows(SELECT_ROOT_OPENINGS_SQL, &[], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        decode_raw_rows(raw_rows)
    }

    pub fn watch_state(&self) -> Result<(i64, u64), StoreError> {
        self.db.with_read_transaction(
            |err| map_files_err(&err),
            || {
                let version = self
                    .db
                    .query_rows("PRAGMA data_version", &[], |row| row.get::<_, i64>(0))
                    .map_err(|err| map_files_err(&err))?
                    .pop()
                    .unwrap_or(0);
                let raw_seq = self
                    .db
                    .query_rows("SELECT COALESCE(MAX(seq), 0) FROM facts", &[], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(|err| map_files_err(&err))?
                    .pop()
                    .unwrap_or(0);
                let last_seq = u64::try_from(raw_seq).map_err(|err| StoreError::Backend {
                    message: format!("bad seq {raw_seq}: {err}"),
                })?;
                Ok((version, last_seq))
            },
        )
    }

    pub fn view(&self, filter: &ViewFilter<'_>) -> Result<Self, StoreError> {
        copy_view(self, filter)
    }

    pub fn open_granted(db: GrantedSqlite) -> Result<Self, StoreError> {
        db.execute_batch(INIT_DDL)
            .map_err(|err| map_files_err(&err))?;
        db.execute_batch(SEAT_CLOSED_IDX_DDL)
            .map_err(|e| map_files_err(&e))?;
        db.execute_batch(RULES_DDL)
            .map_err(|err| map_files_err(&err))?;
        Ok(Self { db })
    }

    pub fn open_existing_granted(db: GrantedSqlite) -> Result<Self, StoreError> {
        let tables = db
            .query_rows(
                "SELECT name FROM sqlite_master WHERE (type = 'table' AND name IN ('spec_artifacts', 'facts')) OR (type = 'index' AND name = 'idx_facts_seat_closed_seat_seq')",
                &[],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| map_files_err(&err))?;
        let has_artifacts = tables.iter().any(|t| t == "spec_artifacts");
        let has_facts = tables.iter().any(|t| t == "facts");
        if !has_artifacts || !has_facts {
            return Err(StoreError::Backend {
                message: String::from(
                    "database does not contain telar trail schema (spec_artifacts, facts)",
                ),
            });
        }
        if !tables.iter().any(|t| t == "idx_facts_seat_closed_seat_seq")
            && let Err(err) = db.execute_batch(SEAT_CLOSED_IDX_DDL)
            && !err.to_string().to_ascii_lowercase().contains("readonly")
        {
            return Err(map_files_err(&err));
        }
        Ok(Self { db })
    }

    #[must_use]
    pub const fn handle(&self) -> &GrantedSqlite {
        &self.db
    }

    pub fn select_column_names(
        &self,
        sql: &str,
        tables: &[ReadTable],
    ) -> Result<Vec<String>, SelectError> {
        let store_err = |err: &FilesError| SelectError::Store(map_files_err(err));
        self.reset_temp_tables(tables)?;
        self.db.column_names(sql).map_err(|e| store_err(&e))
    }

    pub fn statement_audit(
        &self,
        sql: &str,
        tables: &[ReadTable],
    ) -> Result<StatementAudit, SelectError> {
        let store_err = |err: &FilesError| SelectError::Store(map_files_err(err));
        self.reset_temp_tables(tables)?;
        self.db.statement_audit(sql).map_err(|e| store_err(&e))
    }

    pub fn select_rows(
        &self,
        sql: &str,
        params: &Map<String, Value>,
        tables: &[ReadTable],
        fill: &mut FillReadModel<'_>,
    ) -> Result<Vec<SelectedRow>, SelectError> {
        let mut results = self.select_many(&[(sql, params)], tables, fill)?;
        results.pop().unwrap_or_else(|| Ok(Vec::new()))
    }

    pub fn select_many(
        &self,
        queries: &[SelectQuery<'_>],
        tables: &[ReadTable],
        fill: &mut FillReadModel<'_>,
    ) -> Result<Vec<SelectOutcome>, SelectError> {
        let store_err = |err: &FilesError| SelectError::Store(map_files_err(err));
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        self.reset_temp_tables(tables)?;
        let mut filled = BTreeSet::new();
        let mut results = Vec::with_capacity(queries.len());
        for (sql, params) in queries {
            let outcome = self.db.select_prepared(
                sql,
                |read, names| {
                    self.ensure_temp_tables_filled(&mut filled, tables, read, fill)?;
                    bind_by_name(names, params).map_err(SelectError::Params)
                },
                store_err,
                |row| row_object(row, None),
            );
            results.push(outcome);
        }
        Ok(results)
    }

    fn ensure_temp_tables_filled(
        &self,
        filled: &mut BTreeSet<String>,
        tables: &[ReadTable],
        read: &BTreeSet<String>,
        fill: &mut FillReadModel<'_>,
    ) -> Result<(), SelectError> {
        let missing: BTreeSet<String> = tables
            .iter()
            .filter(|table| read.contains(table.name) && !filled.contains(table.name))
            .map(|table| table.name.to_owned())
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        self.populate_temp_tables(tables, &missing, fill)?;
        filled.extend(missing);
        Ok(())
    }

    fn reset_temp_tables(&self, tables: &[ReadTable]) -> Result<(), SelectError> {
        if tables.is_empty() {
            return Ok(());
        }
        let mut ddl = String::new();
        for table in tables {
            ddl.push_str("DROP TABLE IF EXISTS temp.");
            ddl.push_str(table.name);
            ddl.push_str("; CREATE TEMP TABLE ");
            ddl.push_str(table.name);
            ddl.push_str(" (");
            ddl.push_str(&table.columns.join(", "));
            ddl.push_str(");");
        }
        self.db
            .execute_batch(&ddl)
            .map_err(|e| SelectError::Store(map_files_err(&e)))
    }

    fn populate_temp_tables(
        &self,
        tables: &[ReadTable],
        missing: &BTreeSet<String>,
        fill: &mut FillReadModel<'_>,
    ) -> Result<(), SelectError> {
        let store_err = |err: &FilesError| SelectError::Store(map_files_err(err));
        let rows = fill(missing).map_err(SelectError::ReadModel)?;
        if rows.iter().all(Vec::is_empty) {
            return Ok(());
        }
        self.db
            .execute_batch("PRAGMA query_only = OFF")
            .map_err(|e| store_err(&e))?;
        let inserted = (|| {
            self.db.execute_batch("SAVEPOINT telar_read_model")?;
            for (table, table_rows) in tables
                .iter()
                .zip(&rows)
                .filter(|(table, _)| missing.contains(table.name))
            {
                self.insert_rows(table, table_rows)?;
            }
            self.db.execute_batch("RELEASE SAVEPOINT telar_read_model")
        })();
        if inserted.is_err() {
            drop(self.db.execute_batch(
                "ROLLBACK TO SAVEPOINT telar_read_model; RELEASE SAVEPOINT telar_read_model",
            ));
        }
        let on = self.db.execute_batch("PRAGMA query_only = ON");
        inserted.map_err(|e| store_err(&e))?;
        on.map_err(|e| store_err(&e))
    }

    fn insert_rows(&self, table: &ReadTable, rows: &TableRows) -> Result<(), FilesError> {
        if rows.is_empty() {
            return Ok(());
        }
        let row_marks = format!("({})", vec!["?"; table.columns.len()].join(", "));
        let prefix = format!("INSERT INTO temp.{} VALUES ", table.name);
        for chunk in rows.chunks(INSERT_BATCH_SIZE) {
            let sql = format!(
                "{prefix}{}",
                vec![row_marks.as_str(); chunk.len()].join(", ")
            );
            let cells: Vec<SqlValue> = chunk.iter().flatten().map(cell).collect();
            let refs: Vec<&dyn ToSql> = cells.iter().map(|value| -> &dyn ToSql { value }).collect();
            self.db.execute(&sql, &refs)?;
        }
        Ok(())
    }
}

fn cell(value: &Value) -> SqlValue {
    match value {
        Value::Bool(flag) => SqlValue::Integer(i64::from(*flag)),
        Value::Array(_) | Value::Object(_) => SqlValue::Text(value.to_string()),
        Value::Null | Value::String(_) | Value::Number(_) => {
            sql_value("cell", value).unwrap_or(SqlValue::Null)
        }
    }
}

fn bind_by_name(
    names: &[Option<String>],
    params: &Map<String, Value>,
) -> Result<Vec<SqlValue>, String> {
    let mut used = BTreeSet::new();
    let mut bound = Vec::with_capacity(names.len());
    for name in names {
        let Some(key) = name.as_deref().and_then(|n| n.strip_prefix(':')) else {
            return Err(format!(
                "the SQL has parameter {}; name each one :<argument>",
                name.as_deref().unwrap_or("?")
            ));
        };
        let value = params
            .get(key)
            .ok_or_else(|| format!("the SQL names :{key}, which is not a declared argument"))?;
        bound.push(sql_value(key, value)?);
        used.insert(key);
    }
    params
        .keys()
        .find(|key| !used.contains(key.as_str()))
        .map_or(Ok(bound), |unused| {
            Err(format!(
                "argument {unused} is declared but the SQL never names :{unused}"
            ))
        })
}

fn sql_value(key: &str, value: &Value) -> Result<SqlValue, String> {
    match value {
        Value::Null => Ok(SqlValue::Null),
        Value::String(text) => Ok(SqlValue::Text(text.clone())),
        Value::Number(number) => parse_exact_json(&number.to_string())
            .ok()
            .as_ref()
            .and_then(JsonInteger::from_exact)
            .map(|int| SqlValue::Integer(int.as_i64()))
            .or_else(|| number.as_f64().map(SqlValue::Real))
            .ok_or_else(|| format!("argument {key} is not a number SQLite binds")),
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => {
            Err(format!("argument {key} must be a string, a number or null"))
        }
    }
}

fn row_object(row: &Row<'_>, map: Option<&[Option<&str>]>) -> Result<SelectedRow, RusqliteError> {
    let statement = row.as_ref();
    let mut object = Map::new();
    for index in 0..statement.column_count() {
        let raw = match map {
            Some(c) => c.get(index).copied().flatten(),
            None => Some(statement.column_name(index)?),
        };
        let Some(name) = raw.map(str::to_owned) else {
            continue;
        };
        let value = match row.get_ref(index)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(int) => Value::from(int),
            ValueRef::Real(real) => Number::from_f64(real)
                .map(Value::Number)
                .ok_or_else(|| RusqliteError::InvalidColumnType(index, name.clone(), Type::Real))?,
            ValueRef::Text(text) => Value::String(
                str::from_utf8(text)
                    .map_err(|err| RusqliteError::Utf8Error(index, err))?
                    .to_owned(),
            ),
            ValueRef::Blob(_) => {
                return Err(RusqliteError::InvalidColumnType(index, name, Type::Blob));
            }
        };
        if object.contains_key(&name) {
            return Err(RusqliteError::InvalidColumnName(name));
        }
        object.insert(name, value);
    }
    Ok(object)
}

impl TrailStore for SqliteTrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError> {
        let actual_hash = sha256_hex(canonical_cases_json);
        if actual_hash != cases_hash.as_str() {
            return Err(StoreError::Constraint {
                message: format!(
                    "spec artifact hash mismatch: expected {}, actual {actual_hash}",
                    cases_hash.as_str()
                ),
            });
        }
        let existing = self
            .db
            .query_rows(
                "SELECT canonical_json FROM spec_artifacts WHERE cases_hash = ?1",
                &[&cases_hash.as_str()],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| map_files_err(&err))?;
        if let Some(prev) = existing.first() {
            if prev == canonical_cases_json {
                return Ok(());
            }
            return Err(StoreError::AppendOnlyViolation {
                message: format!("conflicting spec artifact for {cases_hash}"),
            });
        }
        self.db
            .execute(
                "INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES (?1, ?2, ?3)",
                params![cases_hash.as_str(), canonical_cases_json, stored_at.as_i64()],
            )
            .map_err(|err| map_files_err(&err))?;
        Ok(())
    }

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        self.db
            .query_rows(
                "SELECT cases_hash, canonical_json, stored_at_ms FROM spec_artifacts ORDER BY cases_hash ASC",
                &[],
                map_artifact_row,
            )
            .map_err(|err| map_files_err(&err))
    }

    fn put_rules_artifact(&mut self, rules: &RulesSpec, at: TimestampMs) -> Result<(), StoreError> {
        self.db
            .execute_batch(RULES_DDL)
            .map_err(|err| map_files_err(&err))?;
        self.db
            .execute(
                "INSERT INTO rules_artifacts (rules_hash, canonical_json, stored_at_ms) VALUES (?1, ?2, ?3) ON CONFLICT (rules_hash) DO NOTHING",
                params![rules.hash().as_str(), rules.canonical_json(), at.as_i64()],
            )
            .map_err(|err| map_files_err(&err))?;
        Ok(())
    }

    fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError> {
        let tables = self
            .db
            .query_rows(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'rules_artifacts'",
                &[],
                |row| row.get::<_, String>(0),
            )
            .map_err(|err| map_files_err(&err))?;
        if tables.is_empty() {
            return Ok(Vec::new());
        }
        self.db
            .query_rows(
                "SELECT rules_hash, canonical_json, stored_at_ms FROM rules_artifacts ORDER BY rules_hash ASC",
                &[],
                |row| {
                    Ok(StoredRulesArtifact {
                        rules_hash: row.get(0)?,
                        canonical_json: row.get(1)?,
                        stored_at_ms: row.get(2)?,
                    })
                },
            )
            .map_err(|err| map_files_err(&err))
    }

    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
        let prepared = prepare_entries(entries);
        self.db
            .with_transaction(|tx| {
                let mut seqs = Vec::with_capacity(prepared.len());
                for (stored, payload_text) in &prepared {
                    tx.execute(
                        INSERT_FACT_SQL,
                        params![
                            stored.batch_id,
                            stored.id,
                            stored.at_ms,
                            stored.spec_version,
                            stored.case_id,
                            stored.provenance.source,
                            stored.provenance.r#ref,
                            stored.provenance.method,
                            stored.kind,
                            payload_text,
                        ],
                    )?;
                    let rowid = tx.last_insert_rowid();
                    let seq_u64 = u64::try_from(rowid).map_err(|_err| FilesError::Sqlite {
                        message: format!("negative rowid {rowid}"),
                    })?;
                    let seq = Seq::new(seq_u64).ok_or_else(|| FilesError::Sqlite {
                        message: format!("seq {seq_u64} exceeds safe integer range"),
                    })?;
                    seqs.push(seq);
                }
                Ok(seqs)
            })
            .map_err(|err| map_files_err(&err))
    }

    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
        let raw_rows = self
            .db
            .query_rows(SELECT_ALL_SQL, &[], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        decode_raw_rows(raw_rows)
    }

    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
        let after_i64 = after.as_json_integer().as_i64();
        let raw_rows = self
            .db
            .query_rows(SELECT_SINCE_SQL, &[&after_i64], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        decode_raw_rows(raw_rows)
    }

    fn head_meta(&self) -> Result<Option<TrailHeadMeta>, StoreError> {
        const SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM (SELECT * FROM facts ORDER BY seq ASC LIMIT 1) UNION ALL SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM (SELECT * FROM facts ORDER BY seq DESC LIMIT 1)";
        let raw_rows = self
            .db
            .query_rows(SQL, &[], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        let entries = decode_raw_rows(raw_rows)?;
        let (Some(first), Some(last)) = (entries.first(), entries.last()) else {
            return Ok(None);
        };
        TrailHeadMeta::from_boundary(first, last).map(Some)
    }

    fn fact_digest_at(&self, seq: Seq) -> Result<Option<String>, StoreError> {
        const SQL: &str = "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE seq = ?1";
        let seq_i64 = seq.as_json_integer().as_i64();
        let raw_rows = self
            .db
            .query_rows(SQL, &[&seq_i64], map_raw_entry_row)
            .map_err(|err| map_files_err(&err))?;
        Ok(decode_raw_rows(raw_rows)?
            .pop()
            .map(|entry| entry.row_digest()))
    }
}

struct RawEntryRow {
    seq: i64,
    batch_id: String,
    id: String,
    at_ms: i64,
    spec_version: String,
    case_id: Option<String>,
    prov_source: String,
    prov_ref: Option<String>,
    prov_method: String,
    kind: String,
    payload_json: String,
}

type PreparedEntry = (StoredEntry, String);

fn prepare_entries(entries: &[Entry]) -> Vec<PreparedEntry> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let stored = entry.to_stored();
        let text = stored.payload.to_json_string();
        out.push((stored, text));
    }
    out
}

fn map_artifact_row(row: &Row<'_>) -> Result<StoredSpecArtifact, RusqliteError> {
    Ok(StoredSpecArtifact {
        cases_hash: row.get(0)?,
        canonical_json: row.get(1)?,
        stored_at_ms: row.get(2)?,
    })
}

fn map_raw_entry_row(row: &Row<'_>) -> Result<RawEntryRow, RusqliteError> {
    Ok(RawEntryRow {
        seq: row.get(0)?,
        batch_id: row.get(1)?,
        id: row.get(2)?,
        at_ms: row.get(3)?,
        spec_version: row.get(4)?,
        case_id: row.get(5)?,
        prov_source: row.get(6)?,
        prov_ref: row.get(7)?,
        prov_method: row.get(8)?,
        kind: row.get(9)?,
        payload_json: row.get(10)?,
    })
}

fn decode_raw_rows(rows: Vec<RawEntryRow>) -> Result<Vec<StoredEntry>, StoreError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let seq = u64::try_from(row.seq).map_err(|_err| StoreError::Constraint {
            message: format!("negative seq {}", row.seq),
        })?;
        let payload = parse_exact_json(&row.payload_json).map_err(|err| StoreError::Backend {
            message: format!("corrupt JSON payload at seq {seq}: {err}"),
        })?;
        out.push(StoredEntry {
            seq: Some(seq),
            batch_id: row.batch_id,
            id: row.id,
            at_ms: row.at_ms,
            spec_version: row.spec_version,
            case_id: row.case_id,
            provenance: StoredProvenance {
                source: row.prov_source,
                r#ref: row.prov_ref,
                method: row.prov_method,
            },
            kind: row.kind,
            payload,
        });
    }
    Ok(out)
}

pub fn sqlite_facts_digest(db: &GrantedSqlite) -> Result<(u64, String), StoreError> {
    db.with_read_transaction(
        |err| map_files_err(&err),
        || {
            let rows = db
                .query_rows(
                    "SELECT seq, id, kind, COALESCE(case_id, ''), payload FROM facts ORDER BY seq",
                    &[],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(|err| map_files_err(&err))?;
            let mut max_seq: u64 = 0;
            let mut buf = Vec::new();
            for (raw_seq, id, kind, case_id, payload) in rows {
                let seq = u64::try_from(raw_seq).map_err(|err| StoreError::Backend {
                    message: format!("bad seq {raw_seq}: {err}"),
                })?;
                max_seq = seq;
                buf.extend_from_slice(&seq.to_le_bytes());
                for part in [id, kind, case_id, payload] {
                    let len = u64::try_from(part.len()).unwrap_or(u64::MAX);
                    buf.extend_from_slice(&len.to_le_bytes());
                    buf.extend_from_slice(part.as_bytes());
                }
            }
            Ok((max_seq, sha256_bytes_hex(&buf)))
        },
    )
}

fn map_files_err(err: &FilesError) -> StoreError {
    let msg = err.to_string();
    if msg.contains("append-only") {
        StoreError::AppendOnlyViolation { message: msg }
    } else if msg.contains("UNIQUE") || msg.contains("FOREIGN KEY") || msg.contains("CONSTRAINT") {
        StoreError::Constraint { message: msg }
    } else {
        StoreError::Backend { message: msg }
    }
}
