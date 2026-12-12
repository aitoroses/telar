use super::{
    FillReadModel, ReadTable, SelectError, SelectedRow, SqliteTrailStore, bind_by_name,
    map_files_err, row_object,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Error as RusqliteError, Row, ToSql};
use serde_json::{Map, Value, json};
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

const SPEC_IN_VIEW: &str = "WHERE cases_hash IN (SELECT value FROM json_each(?1))";

pub(super) fn copy_view(
    store: &SqliteTrailStore,
    filter: &ViewFilter<'_>,
) -> Result<SqliteTrailStore, StoreError> {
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
    let mut hashes = BTreeSet::new();
    if let Some(col) = facts.columns.iter().position(|c| c == "spec_version") {
        for r in &facts.rows {
            if let Some(SqlValue::Text(h)) = r.get(col) {
                hashes.insert(h.clone());
            }
        }
    }
    let artifacts = (!hashes.is_empty())
        .then(|| {
            copied(
                store,
                "spec_artifacts",
                SPEC_IN_VIEW,
                &[&json!(hashes).to_string()],
            )
        })
        .transpose()?;
    let mut view = SqliteTrailStore::open_in_memory()?;
    let drop_idx = "PRAGMA foreign_keys=OFF;DROP INDEX idx_facts_case_seq;DROP INDEX idx_facts_batch_seq;DROP INDEX idx_facts_kind_seq;DROP INDEX idx_facts_seat_closed_seat_seq;";
    let make_idx = "CREATE INDEX idx_facts_case_seq ON facts(case_id,seq);CREATE INDEX idx_facts_kind_seq ON facts(kind,seq);";
    view.db
        .execute_batch(drop_idx)
        .map_err(|e| map_files_err(&e))?;
    view.db
        .with_transaction(|tx| {
            if let Some(specs) = &artifacts {
                insert_all(tx, specs)?;
            }
            insert_all(tx, &facts)
        })
        .map_err(|err| map_files_err(&err))?;
    view.db
        .execute_batch(make_idx)
        .map_err(|e| map_files_err(&e))?;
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

const DROP_SCOPED: &str = "DROP TABLE IF EXISTS temp.spec_artifacts;DROP TABLE IF EXISTS temp.rules_artifacts;DROP VIEW IF EXISTS temp.facts;DROP TABLE IF EXISTS temp._telar_cases;DROP TABLE IF EXISTS temp._telar_seats;DROP TABLE IF EXISTS temp._telar_seat;";
const SEAT_MSG_PRED: &str = "AND (f.kind NOT IN ('message-recorded','message-delivered','message-withheld','message-read','message-acked','ack-missed','ack-miss-open-refused') OR (f.kind IN ('message-delivered','message-withheld','message-read','message-acked') AND json_extract(f.payload,'$.seat_id') IN (SELECT id FROM _telar_seat)) OR (CASE f.kind WHEN 'message-recorded' THEN f.id WHEN 'ack-missed' THEN json_extract(f.payload,'$.message') WHEN 'ack-miss-open-refused' THEN json_extract(f.payload,'$.message') END) IN (SELECT json_extract(m.payload,'$.message') FROM main.facts AS m WHERE m.case_id=f.case_id AND m.seq<=__UPTO__ AND m.kind IN ('message-delivered','message-withheld') AND json_extract(m.payload,'$.seat_id') IN (SELECT id FROM _telar_seat)))";
const SYNTH_COLS: &str =
    "rowid,_rowid_,oid,seq,batch_id,id,at_ms,kind,case_id,spec_version,source,ref,method,payload";

pub fn select_in_view(
    store: &SqliteTrailStore,
    flt: &ViewFilter<'_>,
    qry: (&str, &Map<String, Value>),
    tables: &[ReadTable],
    fill: &mut FillReadModel<'_>,
) -> Result<Vec<SelectedRow>, SelectError> {
    let audit = store.statement_audit(qry.0, tables)?;
    let db = &store.db;
    let rm = audit.tables.iter().all(|t| {
        tables.iter().any(|r| r.name == t) || matches!(t.as_str(), "json_each" | "json_tree")
    });
    if !audit.non_read && rm {
        return db.with_main_denied(|| store.select_rows(qry.0, qry.1, tables, fill));
    }
    let err = |e: FilesError| SelectError::Store(map_files_err(&e));
    let host = db.column_names(qry.0).map_err(err)?;
    let upto = i64::try_from(flt.upto).unwrap_or(i64::MAX).to_string();
    let pred = flt.seat.map(|_| SEAT_MSG_PRED.replace("__UPTO__", &upto));
    let msg = pred.as_deref().unwrap_or("");
    let tail = format!(
        "FROM main.facts AS f WHERE f.seq<={upto} AND ((f.case_id IN (SELECT id FROM _telar_cases) AND NOT (f.kind='child-ended' AND json_extract(f.payload,'$.child_case_id') NOT IN (SELECT id FROM _telar_cases)) {msg}) OR (f.case_id IS NULL AND f.kind IN ('seat-bound','seat-closed') AND json_extract(f.payload,'$.seat_id') IN (SELECT id FROM _telar_seats)));"
    );
    db.execute_batch(&format!("{DROP_SCOPED}CREATE TEMP TABLE _telar_cases(id TEXT PRIMARY KEY);CREATE TEMP TABLE _telar_seats(id TEXT PRIMARY KEY);CREATE TEMP TABLE _telar_seat(id TEXT PRIMARY KEY);CREATE TEMP TABLE spec_artifacts(cases_hash TEXT PRIMARY KEY NOT NULL,canonical_json TEXT NOT NULL,stored_at_ms INTEGER NOT NULL) STRICT;CREATE TEMP TABLE rules_artifacts(rules_hash TEXT PRIMARY KEY NOT NULL,canonical_json TEXT NOT NULL,stored_at_ms INTEGER NOT NULL) STRICT;CREATE TEMP VIEW facts AS SELECT f.* {tail}")).map_err(err)?;
    let sset: BTreeSet<String> = flt.seat.into_iter().map(str::to_owned).collect();
    for (tbl, vals) in [("cases", flt.cases), ("seats", flt.seats), ("seat", &sset)] {
        let sql = format!("INSERT INTO temp._telar_{tbl} SELECT value FROM json_each(?1)");
        db.execute(&sql, &[&json!(vals).to_string()]).map_err(err)?;
    }
    if audit.tables.contains("spec_artifacts") {
        db.execute_batch("INSERT INTO temp.spec_artifacts(rowid,cases_hash,canonical_json,stored_at_ms) SELECT rowid,cases_hash,canonical_json,stored_at_ms FROM main.spec_artifacts WHERE EXISTS (SELECT 1 FROM facts WHERE spec_version=main.spec_artifacts.cases_hash);").map_err(err)?;
    }
    if matches!(db.with_main_denied(|| db.column_names(qry.0)), Err(ref e) if e.to_string().contains("no such column:"))
    {
        db.execute_batch(&format!("DROP VIEW temp.facts;CREATE TEMP VIEW facts AS SELECT f.seq AS rowid,f.seq AS _rowid_,f.seq AS oid,f.* {tail}")).map_err(err)?;
    }
    let out = db.with_main_denied(|| {
        let mapped = map_view_cols(&host, &db.column_names(qry.0).map_err(err)?);
        let mut filled = BTreeSet::new();
        let bind = |read: &BTreeSet<String>, names: &[Option<String>]| {
            store.ensure_temp_tables_filled(&mut filled, tables, read, fill)?;
            bind_by_name(names, qry.1).map_err(SelectError::Params)
        };
        let se = |e: &FilesError| SelectError::Store(map_files_err(e));
        db.select_prepared(qry.0, bind, se, |r| row_object(r, mapped.as_deref()))
    });
    drop(db.execute_batch(DROP_SCOPED));
    out
}

fn map_view_cols<'a>(host: &'a [String], view: &[String]) -> Option<Vec<Option<&'a str>>> {
    let s: Vec<_> = SYNTH_COLS.split(',').collect();
    let (mut out, mut h, mut i) = (Vec::with_capacity(view.len()), host.iter(), 0_usize);
    while i < view.len() {
        let w = view.get(i..i.saturating_add(s.len()));
        let hit = w.is_some_and(|w| w.iter().map(String::as_str).eq(s.iter().copied()));
        if hit {
            out.extend([None; 3]);
        } else {
            out.push(Some(h.next()?.as_str()));
        }
        i = i.saturating_add(if hit { 3 } else { 1 });
    }
    h.next().is_none().then_some(out)
}

fn insert_all(tx: &GrantedTx<'_>, copied: &Copied) -> Result<(), FilesError> {
    let marks = format!("({})", vec!["?"; copied.columns.len()].join(", "));
    let prefix = format!(
        "INSERT INTO {} ({}) VALUES ",
        copied.table,
        copied.columns.join(", ")
    );
    for chunk in copied.rows.chunks(50) {
        let sql = format!("{prefix}{}", vec![marks.as_str(); chunk.len()].join(", "));
        let refs: Vec<&dyn ToSql> = chunk
            .iter()
            .flatten()
            .map(|v| -> &dyn ToSql { v })
            .collect();
        tx.execute(&sql, &refs)?;
    }
    Ok(())
}
