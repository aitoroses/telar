use super::{SqliteTrailStore, map_files_err};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Error as RusqliteError, Row, ToSql};
use serde_json::json;
use std::collections::BTreeSet;
use telar_core::trail::StoreError;
use telar_powers::files::{FilesError, GrantedTx};

const FACTS_IN_VIEW: &str = "WHERE seq <= ?4 AND ((case_id IN (SELECT value FROM json_each(?1)) \
    AND NOT (kind = 'child-ended' \
        AND json_extract(payload, '$.child_case_id') NOT IN (SELECT value FROM json_each(?1))) \
    AND (?3 IS NULL \
        OR kind NOT IN ('message-recorded', 'message-delivered', 'message-withheld', \
            'message-read', 'message-acked', 'ack-missed', 'ack-miss-open-refused') \
        OR (kind IN ('message-delivered', 'message-withheld', 'message-read', 'message-acked') \
            AND json_extract(payload, '$.seat_id') = ?3) \
        OR (CASE kind WHEN 'message-recorded' THEN id \
                WHEN 'ack-missed' THEN json_extract(payload, '$.message') \
                WHEN 'ack-miss-open-refused' THEN json_extract(payload, '$.message') END) \
            IN (SELECT json_extract(payload, '$.message') FROM facts \
                WHERE seq <= ?4 AND kind IN ('message-delivered', 'message-withheld') \
                AND json_extract(payload, '$.seat_id') = ?3))) \
    OR (case_id IS NULL AND kind IN ('seat-bound', 'seat-closed') \
        AND json_extract(payload, '$.seat_id') IN (SELECT value FROM json_each(?2))))";

#[derive(Debug, Clone, Copy)]
pub struct ViewFilter<'a> {
    pub cases: &'a BTreeSet<String>,
    pub seats: &'a BTreeSet<String>,
    pub seat: Option<&'a str>,
    pub upto: u64,
}

struct Copied {
    table: &'static str,
    columns: Vec<String>,
    rows: Vec<Vec<SqlValue>>,
}

pub(super) fn copy_view(
    store: &SqliteTrailStore,
    filter: &ViewFilter<'_>,
) -> Result<SqliteTrailStore, StoreError> {
    let artifacts = copied(store, "spec_artifacts", "", &[])?;
    let (cases, seats) = (
        json!(filter.cases).to_string(),
        json!(filter.seats).to_string(),
    );
    let upto = i64::try_from(filter.upto).unwrap_or(i64::MAX);
    let facts = copied(
        store,
        "facts",
        FACTS_IN_VIEW,
        &[&cases, &seats, &filter.seat, &upto],
    )?;
    let mut view = SqliteTrailStore::open_in_memory()?;
    view.db
        .with_transaction(|tx| {
            insert_all(tx, &artifacts)?;
            insert_all(tx, &facts)
        })
        .map_err(|err| map_files_err(&err))?;
    Ok(view)
}

fn copied(
    store: &SqliteTrailStore,
    table: &'static str,
    filter: &str,
    params: &[&dyn ToSql],
) -> Result<Copied, StoreError> {
    let columns: Vec<String> = store
        .db
        .query_rows(
            "SELECT name FROM pragma_table_info(?1) ORDER BY cid",
            &[&table],
            |row| row.get(0),
        )
        .map_err(|err| map_files_err(&err))?;
    let sql = format!("SELECT {} FROM {table} {filter}", columns.join(", "));
    let count = columns.len();
    let rows = store
        .db
        .query_rows(&sql, params, |row| raw_row(row, count))
        .map_err(|err| map_files_err(&err))?;
    Ok(Copied {
        table,
        columns,
        rows,
    })
}

fn raw_row(row: &Row<'_>, count: usize) -> Result<Vec<SqlValue>, RusqliteError> {
    (0..count)
        .map(|index| row.get::<_, SqlValue>(index))
        .collect()
}

fn insert_all(tx: &GrantedTx<'_>, copied: &Copied) -> Result<(), FilesError> {
    let marks = vec!["?"; copied.columns.len()].join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({marks})",
        copied.table,
        copied.columns.join(", ")
    );
    for row in &copied.rows {
        let refs: Vec<&dyn ToSql> = row.iter().map(|value| -> &dyn ToSql { value }).collect();
        tx.execute(&sql, &refs)?;
    }
    Ok(())
}
