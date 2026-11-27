use core::fmt;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, Error as RusqliteError, Row, ToSql, params};
use serde_json::Value;
use telar_core::protocol::CasesHash;
use telar_core::trail::{
    Entry, Seq, StoreError, StoredEntry, StoredProvenance, StoredSpecArtifact, TrailStore,
};
use telar_core::world::TimestampMs;
use telar_powers::files::{FilesError, GrantedSqlite};

const SCHEMA_SQL: &str = "
PRAGMA foreign_keys = ON;
PRAGMA recursive_triggers = ON;

CREATE TABLE IF NOT EXISTS spec_artifacts (
  cases_hash     TEXT    PRIMARY KEY NOT NULL,
  canonical_json TEXT    NOT NULL,
  stored_at_ms   INTEGER NOT NULL
) STRICT;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_update BEFORE UPDATE ON spec_artifacts
BEGIN SELECT RAISE(ABORT, 'spec_artifacts is append-only'); END;

CREATE TRIGGER IF NOT EXISTS spec_artifacts_no_delete BEFORE DELETE ON spec_artifacts
BEGIN SELECT RAISE(ABORT, 'spec_artifacts is append-only'); END;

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

CREATE INDEX IF NOT EXISTS idx_facts_case_seq  ON facts(case_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_batch_seq ON facts(batch_id, seq);
CREATE INDEX IF NOT EXISTS idx_facts_kind_seq  ON facts(kind, seq);

CREATE TRIGGER IF NOT EXISTS facts_no_update BEFORE UPDATE ON facts
BEGIN SELECT RAISE(ABORT, 'trail is append-only'); END;

CREATE TRIGGER IF NOT EXISTS facts_no_delete BEFORE DELETE ON facts
BEGIN SELECT RAISE(ABORT, 'trail is append-only'); END;
";

const INSERT_FACT_SQL: &str = "
INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
";

const SELECT_ALL_SQL: &str = "
SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload
FROM facts
ORDER BY seq ASC
";

const SELECT_SINCE_SQL: &str = "
SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload
FROM facts
WHERE seq > ?1
ORDER BY seq ASC
";

const SELECT_ARTIFACTS_SQL: &str = "
SELECT cases_hash, canonical_json, stored_at_ms
FROM spec_artifacts
ORDER BY cases_hash ASC
";

enum Backend {
    InMemory(Connection),
    Granted(GrantedSqlite),
}

pub struct SqliteTrailStore {
    backend: Backend,
}

impl fmt::Debug for SqliteTrailStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteTrailStore").finish_non_exhaustive()
    }
}

impl SqliteTrailStore {
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory().map_err(|err| map_rusqlite_err(&err))?;
        conn.authorizer(Some(|ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Attach { .. } | AuthAction::Detach { .. }
            ) {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }))
        .map_err(|err| map_rusqlite_err(&err))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|err| map_rusqlite_err(&err))?;
        Ok(Self {
            backend: Backend::InMemory(conn),
        })
    }

    pub fn open_granted(granted: GrantedSqlite) -> Result<Self, StoreError> {
        granted
            .execute_batch(SCHEMA_SQL)
            .map_err(|err| map_files_err(&err))?;
        Ok(Self {
            backend: Backend::Granted(granted),
        })
    }

    fn query_artifacts(&self, hash: &str) -> Result<Vec<String>, StoreError> {
        const SQL: &str = "SELECT canonical_json FROM spec_artifacts WHERE cases_hash = ?1";
        let params: [&dyn ToSql; 1] = [&hash];
        match &self.backend {
            Backend::InMemory(conn) => query_conn(conn, SQL, &params, |row| row.get(0)),
            Backend::Granted(db) => db
                .query_rows(SQL, &params, |row| row.get(0))
                .map_err(|err| map_files_err(&err)),
        }
    }

    fn insert_artifact(&self, hash: &str, json: &str, stored_at_ms: i64) -> Result<(), StoreError> {
        const SQL: &str = "INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES (?1, ?2, ?3)";
        let params: [&dyn ToSql; 3] = [&hash, &json, &stored_at_ms];
        match &self.backend {
            Backend::InMemory(conn) => {
                conn.execute(SQL, params)
                    .map_err(|err| map_rusqlite_err(&err))?;
            }
            Backend::Granted(db) => {
                db.execute(SQL, &params)
                    .map_err(|err| map_files_err(&err))?;
            }
        }
        Ok(())
    }
}

impl TrailStore for SqliteTrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError> {
        let existing = self.query_artifacts(cases_hash.as_str())?;
        if let Some(saved) = existing.first() {
            if saved == canonical_cases_json {
                return Ok(());
            }
            return Err(StoreError::AppendOnlyViolation {
                message: format!("conflicting spec artifact for {cases_hash}"),
            });
        }
        self.insert_artifact(
            cases_hash.as_str(),
            canonical_cases_json,
            stored_at.as_i64(),
        )
    }

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        match &self.backend {
            Backend::InMemory(conn) => {
                query_conn(conn, SELECT_ARTIFACTS_SQL, &[], map_artifact_row)
            }
            Backend::Granted(db) => db
                .query_rows(SELECT_ARTIFACTS_SQL, &[], map_artifact_row)
                .map_err(|err| map_files_err(&err)),
        }
    }

    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
        let serialized = serialize_entries(entries)?;
        match &mut self.backend {
            Backend::InMemory(conn) => append_in_memory(conn, &serialized),
            Backend::Granted(db) => append_granted(db, &serialized),
        }
    }

    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
        let rows = match &self.backend {
            Backend::InMemory(conn) => query_conn(conn, SELECT_ALL_SQL, &[], map_raw_entry_row)?,
            Backend::Granted(db) => db
                .query_rows(SELECT_ALL_SQL, &[], map_raw_entry_row)
                .map_err(|err| map_files_err(&err))?,
        };
        rows.into_iter().map(parse_raw_entry_row).collect()
    }

    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
        let after_i64 = i64::try_from(after.as_u64()).map_err(|_overflow| StoreError::Backend {
            message: String::from("seq exceeds SQLite i64 range"),
        })?;
        let params: [&dyn ToSql; 1] = [&after_i64];
        let rows = match &self.backend {
            Backend::InMemory(conn) => {
                query_conn(conn, SELECT_SINCE_SQL, &params, map_raw_entry_row)?
            }
            Backend::Granted(db) => db
                .query_rows(SELECT_SINCE_SQL, &params, map_raw_entry_row)
                .map_err(|err| map_files_err(&err))?,
        };
        rows.into_iter().map(parse_raw_entry_row).collect()
    }
}

struct SerializedEntry {
    stored: StoredEntry,
    payload_text: String,
}

fn serialize_entries(entries: &[Entry]) -> Result<Vec<SerializedEntry>, StoreError> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let stored = entry.to_stored();
        let payload_text =
            serde_json::to_string(&stored.payload).map_err(|err| StoreError::Backend {
                message: err.to_string(),
            })?;
        out.push(SerializedEntry {
            stored,
            payload_text,
        });
    }
    Ok(out)
}

fn append_in_memory(
    conn: &mut Connection,
    entries: &[SerializedEntry],
) -> Result<Vec<Seq>, StoreError> {
    let tx = conn.transaction().map_err(|err| map_rusqlite_err(&err))?;
    let mut seqs = Vec::with_capacity(entries.len());
    for item in entries {
        let s = &item.stored;
        tx.execute(
            INSERT_FACT_SQL,
            params![
                s.batch_id,
                s.id,
                s.at_ms,
                s.kind,
                s.case_id,
                s.spec_version,
                s.provenance.source,
                s.provenance.r#ref,
                s.provenance.method,
                item.payload_text,
            ],
        )
        .map_err(|err| map_rusqlite_err(&err))?;
        let seq = u64::try_from(tx.last_insert_rowid()).map_err(|_neg| StoreError::Backend {
            message: String::from("negative SQLite rowid"),
        })?;
        seqs.push(Seq::new(seq));
    }
    tx.commit().map_err(|err| map_rusqlite_err(&err))?;
    Ok(seqs)
}

fn append_granted(
    db: &mut GrantedSqlite,
    entries: &[SerializedEntry],
) -> Result<Vec<Seq>, StoreError> {
    db.with_transaction(|tx| {
        let mut seqs = Vec::with_capacity(entries.len());
        for item in entries {
            let s = &item.stored;
            let params: [&dyn ToSql; 10] = [
                &s.batch_id,
                &s.id,
                &s.at_ms,
                &s.kind,
                &s.case_id,
                &s.spec_version,
                &s.provenance.source,
                &s.provenance.r#ref,
                &s.provenance.method,
                &item.payload_text,
            ];
            tx.execute(INSERT_FACT_SQL, &params)?;
            let seq = u64::try_from(tx.last_insert_rowid()).map_err(|_neg| FilesError::Sqlite {
                message: String::from("negative SQLite rowid"),
            })?;
            seqs.push(Seq::new(seq));
        }
        Ok(seqs)
    })
    .map_err(|err| map_files_err(&err))
}

struct RawEntryRow {
    seq: i64,
    batch_id: String,
    id: String,
    at_ms: i64,
    spec_version: String,
    case_id: Option<String>,
    source: String,
    reference: Option<String>,
    method: String,
    kind: String,
    payload_text: String,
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
        source: row.get(6)?,
        reference: row.get(7)?,
        method: row.get(8)?,
        kind: row.get(9)?,
        payload_text: row.get(10)?,
    })
}

fn parse_raw_entry_row(raw: RawEntryRow) -> Result<StoredEntry, StoreError> {
    let seq = u64::try_from(raw.seq).map_err(|_neg| StoreError::Backend {
        message: format!("invalid negative seq {}", raw.seq),
    })?;
    let payload: Value =
        serde_json::from_str(&raw.payload_text).map_err(|err| StoreError::Backend {
            message: format!("corrupt JSON payload at seq {seq}: {err}"),
        })?;
    Ok(StoredEntry {
        seq: Some(seq),
        batch_id: raw.batch_id,
        id: raw.id,
        at_ms: raw.at_ms,
        spec_version: raw.spec_version,
        case_id: raw.case_id,
        provenance: StoredProvenance {
            source: raw.source,
            r#ref: raw.reference,
            method: raw.method,
        },
        kind: raw.kind,
        payload,
    })
}

fn query_conn<T>(
    conn: &Connection,
    sql: &str,
    params: &[&dyn ToSql],
    mut map: impl FnMut(&Row<'_>) -> Result<T, RusqliteError>,
) -> Result<Vec<T>, StoreError> {
    let mut stmt = conn.prepare(sql).map_err(|err| map_rusqlite_err(&err))?;
    let rows = stmt
        .query_map(params, |row| map(row))
        .map_err(|err| map_rusqlite_err(&err))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|err| map_rusqlite_err(&err))?);
    }
    Ok(out)
}

fn map_rusqlite_err(err: &RusqliteError) -> StoreError {
    classify_sqlite_message(&err.to_string())
}

fn map_files_err(err: &FilesError) -> StoreError {
    classify_sqlite_message(&err.to_string())
}

fn classify_sqlite_message(message: &str) -> StoreError {
    if message.contains("append-only") {
        StoreError::AppendOnlyViolation {
            message: message.to_owned(),
        }
    } else if message.contains("constraint")
        || message.contains("UNIQUE")
        || message.contains("FOREIGN KEY")
    {
        StoreError::Constraint {
            message: message.to_owned(),
        }
    } else {
        StoreError::Backend {
            message: message.to_owned(),
        }
    }
}
