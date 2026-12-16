use super::home::{InstallationHome, QUERY_CACHE};
use super::host::mint_clock_power;
use serde_json::{Map, Value, json};
use telar_core::protocol::{canonicalize_json, sha256_hex};
use telar_core::seat::Principal;
use telar_core::trail::TrailStore;
use telar_core::world::Clock;
use telar_scenario::runner::READ_MODEL_TABLES;
use telar_store::sqlite::{
    QueryCacheEntry, QueryCacheStore, SelectError, SelectedRow, SqliteTrailStore, StatementAudit,
};

const CACHE_VERSION: u64 = 2;
const MAX_CACHE_ENTRIES: i64 = 256;
const CACHEABLE_TABLES: &str =
    "cases debts facts json_each json_tree rules_artifacts spec_artifacts";
const PURE_FUNCTIONS: &str = "abs acos acosh asin asinh atan atan2 atanh avg ceil ceiling char \
    coalesce concat concat_ws cos cosh count cume_dist degrees dense_rank exp first_value floor \
    format glob group_concat hex ifnull iif instr json json_array json_array_length \
    json_error_position json_extract json_group_array json_group_object json_insert json_object \
    json_patch json_pretty json_quote json_remove json_replace json_set json_type json_valid \
    jsonb jsonb_array jsonb_extract jsonb_group_array jsonb_group_object jsonb_insert jsonb_object \
    jsonb_patch jsonb_remove jsonb_replace jsonb_set jsonb_type lag last_value lead length like \
    ln log log10 log2 lower ltrim max min mod nth_value ntile nullif octet_length percent_rank pi \
    pow power printf quote radians rank replace round row_number rtrim sign sin sinh sqrt \
    string_agg substr substring sum tan tanh total trim trunc typeof unhex unicode upper zeroblob";

fn has_word(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|item| item == word)
}

pub(super) type CacheQuery<'a> = (&'a str, &'a str, &'a Map<String, Value>);

pub(super) fn cached_select(
    (home, store): (&InstallationHome, &SqliteTrailStore),
    principal: &Principal,
    query: CacheQuery<'_>,
    section_at: Option<u64>,
    select: impl FnOnce() -> Result<Vec<SelectedRow>, SelectError>,
) -> Result<Vec<SelectedRow>, SelectError> {
    let audit = store.statement_audit(query.1, &READ_MODEL_TABLES)?;
    let slot = prepare_cache_slot(store, &audit, principal, query, section_at);
    if let Some((ref key, _)) = slot
        && let Some(rows) = read_cached_rows(home, key)
    {
        return Ok(rows);
    }
    let rows = select()?;
    if let Some((ref key, seq)) = slot {
        write_cached_rows(home, key, seq, &rows);
    }
    Ok(rows)
}

fn prepare_cache_slot(
    store: &SqliteTrailStore,
    audit: &StatementAudit,
    principal: &Principal,
    (view, sql, params): CacheQuery<'_>,
    section_at: Option<u64>,
) -> Option<(String, u64)> {
    if !is_cacheable(audit) {
        return None;
    }
    let head = store.head_meta().ok()?;
    let head_seq = head.as_ref().map_or(0, |h| h.last_seq.as_u64());
    if section_at.is_some_and(|at| at != head_seq) {
        return None;
    }
    let who = match principal {
        Principal::Installation => String::from("installation"),
        Principal::Seat(seat) => format!("seat:{seat}"),
        Principal::Case(case) => format!("case:{case}"),
    };
    let view = if section_at.is_some() {
        json!(["section", view])
    } else {
        json!(view)
    };
    let payload = json!({
        "version": CACHE_VERSION, "view": view, "sql": sql,
        "params": Value::Object(params.clone()), "principal": who,
        "first_fact_digest": head.as_ref().map(|h| h.first_fact_digest.as_str()),
        "last_seq": head_seq,
        "last_fact_digest": head.as_ref().map(|h| h.last_fact_digest.as_str()),
    });
    Some((sha256_hex(&canonicalize_json(&payload).ok()?), head_seq))
}

fn is_cacheable(audit: &StatementAudit) -> bool {
    !audit.non_read
        && audit.tables.iter().all(|t| has_word(CACHEABLE_TABLES, t))
        && audit.functions.iter().all(|f| has_word(PURE_FUNCTIONS, f))
}

fn read_cached_rows(home: &InstallationHome, key: &str) -> Option<Vec<SelectedRow>> {
    let state = home.state_files().ok()?;
    if !state.probe_exists(QUERY_CACHE).ok()? {
        return None;
    }
    let store =
        QueryCacheStore::open_existing(state.open_existing_sqlite(QUERY_CACHE).ok()?).ok()?;
    serde_json::from_str(&store.get(key).ok()??).ok()
}

fn write_cached_rows(home: &InstallationHome, key: &str, head_seq: u64, rows: &[SelectedRow]) {
    let _ = (|| -> Option<()> {
        let rows_json = serde_json::to_string(rows).ok()?;
        let state = home.state_files().ok()?;
        state.ensure_root().ok()?;
        let entry = QueryCacheEntry {
            cache_key: key,
            trail_head_seq: i64::try_from(head_seq).unwrap_or(i64::MAX),
            created_at_ms: mint_clock_power().map_or(0, |c| c.now_utc_ms().as_i64()),
            rows_json: &rows_json,
        };
        QueryCacheStore::open(state.open_sqlite(QUERY_CACHE).ok()?)
            .ok()?
            .put(&entry, MAX_CACHE_ENTRIES)
            .ok()
    })();
}

#[cfg(test)]
mod tests {
    use super::{Map, Principal, READ_MODEL_TABLES, SqliteTrailStore, prepare_cache_slot};

    #[test]
    fn section_rows_require_the_same_boundary_and_do_not_alias_standalone_queries() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let params = Map::new();
        let key = |sql: &str, at| {
            let audit = store.statement_audit(sql, &READ_MODEL_TABLES).unwrap();
            prepare_cache_slot(
                &store,
                &audit,
                &Principal::Installation,
                ("v", sql, &params),
                at,
            )
        };
        let sql = "SELECT COUNT(*) AS n FROM cases";
        let section = key(sql, Some(0)).unwrap();
        assert_ne!(section, key(sql, None).unwrap());
        assert_eq!(key(sql, Some(1)), None);
        assert_eq!(key("SELECT now_ms FROM clock", Some(0)), None);
        assert_eq!(key("SELECT random()", Some(0)), None);
    }
}
