use super::{SqliteTrailStore, map_files_err};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Error as RusqliteError, Row, ToSql};
use serde_json::json;
use std::collections::BTreeSet;
use telar_core::trail::StoreError;
use telar_powers::files::{FilesError, GrantedTx};

struct Copied {
    table: &'static str,
    columns: &'static [&'static str],
    filter: &'static str,
}

const ARTIFACTS: Copied = Copied {
    table: "spec_artifacts",
    columns: &["cases_hash", "canonical_json", "stored_at_ms"],
    filter: "",
};
const FACTS: Copied = Copied {
    table: "facts",
    columns: &[
        "seq",
        "batch_id",
        "id",
        "at_ms",
        "kind",
        "case_id",
        "spec_version",
        "source",
        "ref",
        "method",
        "payload",
    ],
    filter: " WHERE case_id IN (SELECT value FROM json_each(:cases)) \
        OR (case_id IS NULL AND kind IN ('seat-bound', 'seat-closed') \
        AND json_extract(payload, '$.seat_id') IN (SELECT value FROM json_each(:seats)))",
};

#[derive(Debug, Clone, Copy)]
pub struct ViewFilter<'a> {
    pub cases: &'a BTreeSet<String>,
    pub seats: &'a BTreeSet<String>,
}

pub(super) fn copy_view(
    store: &SqliteTrailStore,
    filter: &ViewFilter<'_>,
) -> Result<SqliteTrailStore, StoreError> {
    let artifacts = raw_rows(store, &ARTIFACTS, &[])?;
    let (cases, seats) = (
        json!(filter.cases).to_string(),
        json!(filter.seats).to_string(),
    );
    let facts = raw_rows(store, &FACTS, &[&cases, &seats])?;
    let mut view = SqliteTrailStore::open_in_memory()?;
    view.db
        .with_transaction(|tx| {
            insert_all(tx, &ARTIFACTS, &artifacts)?;
            insert_all(tx, &FACTS, &facts)
        })
        .map_err(|err| map_files_err(&err))?;
    Ok(view)
}

fn raw_rows(
    store: &SqliteTrailStore,
    copied: &Copied,
    params: &[&dyn ToSql],
) -> Result<Vec<Vec<SqlValue>>, StoreError> {
    let sql = format!(
        "SELECT {} FROM {}{}",
        copied.columns.join(", "),
        copied.table,
        copied.filter
    );
    let count = copied.columns.len();
    store
        .db
        .query_rows(&sql, params, |row| raw_row(row, count))
        .map_err(|err| map_files_err(&err))
}

fn raw_row(row: &Row<'_>, count: usize) -> Result<Vec<SqlValue>, RusqliteError> {
    (0..count)
        .map(|index| row.get::<_, SqlValue>(index))
        .collect()
}

fn insert_all(
    tx: &GrantedTx<'_>,
    copied: &Copied,
    rows: &[Vec<SqlValue>],
) -> Result<(), FilesError> {
    let marks = vec!["?"; copied.columns.len()].join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({marks})",
        copied.table,
        copied.columns.join(", ")
    );
    for row in rows {
        let refs: Vec<&dyn ToSql> = row.iter().map(|value| -> &dyn ToSql { value }).collect();
        tx.execute(&sql, &refs)?;
    }
    Ok(())
}
