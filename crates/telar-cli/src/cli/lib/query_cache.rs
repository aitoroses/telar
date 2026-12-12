use super::home::{InstallationHome, QUERY_CACHE};
use super::host::mint_clock_power;
use serde_json::{Map, Value, json};
use telar_core::protocol::{canonicalize_json, sha256_hex};
use telar_core::seat::Principal;
use telar_core::trail::TrailStore;
use telar_core::world::Clock;
use telar_store::sqlite::{
    QueryCacheEntry, QueryCacheStore, SelectedRow, SqliteTrailStore, StatementAudit,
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

pub(super) fn prepare_cache_slot(
    store: &SqliteTrailStore,
    audit: &StatementAudit,
    principal: &Principal,
    (view, sql, params): CacheQuery<'_>,
) -> Option<(String, u64)> {
    if !is_cacheable(audit) {
        return None;
    }
    let head = store.head_meta().ok()?;
    let head_seq = head.as_ref().map_or(0, |h| h.last_seq.as_u64());
    let who = match principal {
        Principal::Installation => String::from("installation"),
        Principal::Seat(seat) => format!("seat:{seat}"),
        Principal::Case(case) => format!("case:{case}"),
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

pub(super) fn read_cached_rows(home: &InstallationHome, key: &str) -> Option<Vec<SelectedRow>> {
    let state = home.state_files().ok()?;
    if !state.probe_exists(QUERY_CACHE).ok()? {
        return None;
    }
    let store =
        QueryCacheStore::open_existing(state.open_existing_sqlite(QUERY_CACHE).ok()?).ok()?;
    serde_json::from_str(&store.get(key).ok()??).ok()
}

pub(super) fn write_cached_rows(
    home: &InstallationHome,
    key: &str,
    head_seq: u64,
    rows: &[SelectedRow],
) {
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
