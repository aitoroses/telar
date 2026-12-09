use super::{RawEntryRow, SqliteTrailStore, decode_raw_rows, map_files_err, map_raw_entry_row};
use rusqlite::ToSql;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{ActiveProjectionHead, ActiveProjectionInputs};
use telar_core::protocol::{CasesHash, ExactJson, RulesSpec};
use telar_core::trail::{StoreError, StoredEntry, TrailStore};

type SeatProjectionResult = (Vec<StoredEntry>, BTreeSet<String>);
type ChildLink = (String, String);
type DiscoveredCases = (BTreeSet<String>, BTreeSet<String>, Vec<ChildLink>);

const OPEN_CASES_SQL: &str = "
SELECT case_id FROM facts WHERE kind = 'case-opened'
EXCEPT
SELECT case_id FROM facts WHERE kind IN ('case-closed', 'case-cancelled')
";

const UNREAD_MSG_CASES_SQL: &str = "
SELECT DISTINCT d.case_id FROM facts d
WHERE d.kind = 'message-delivered'
AND d.case_id IS NOT NULL
AND NOT EXISTS (
    SELECT 1 FROM facts r
    WHERE r.kind = 'message-read'
    AND r.case_id = d.case_id
    AND json_extract(r.payload, '$.message') = json_extract(d.payload, '$.message')
    AND json_extract(r.payload, '$.seat_id') = json_extract(d.payload, '$.seat_id')
)
";

const META_FACTS_SQL: &str = "
SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload
FROM facts
WHERE kind IN ('spec-adopted', 'role-availability-changed')
ORDER BY seq ASC
";

const LAST_RULES_SQL: &str = "
SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload
FROM facts
WHERE kind = 'rules-adopted'
ORDER BY seq DESC LIMIT 1
";

const SEAT_BOUND_DESC_SQL: &str = "
SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload,
       json_extract(payload, '$.seat_id')
FROM facts
WHERE kind = 'seat-bound'
ORDER BY seq DESC
";

pub(super) fn read_active_projection(
    store: &SqliteTrailStore,
    target_seat: Option<&str>,
) -> Result<ActiveProjectionInputs, StoreError> {
    let head = read_projection_head(store)?;
    let mut meta_entries = read_meta_entries(store)?;
    let last_rules = read_last_rules_entry(store)?;
    let needs_rules = last_rules.as_ref().is_some_and(|e| {
        e.payload
            .as_object()
            .and_then(|o| o.get("rules"))
            .and_then(ExactJson::as_str)
            != Some(RulesSpec::default().hash().as_str())
    });
    if let Some(entry) = last_rules {
        meta_entries.push(entry);
    }
    let answer_ack_kinds = read_answer_ack_kinds(store, &meta_entries)?;
    let closed_seats = read_closed_seat_ids(store)?;
    let (seat_entries, bound_cases) = read_active_seat_entries(store, &closed_seats, target_seat)?;
    let (full_cases, closed_kids, child_links) =
        discover_projection_cases(store, &bound_cases, &answer_ack_kinds)?;
    let mut case_entries = read_full_case_entries(store, &full_cases)?;
    let extra_refs = collect_extra_case_refs(&case_entries, &full_cases, &closed_kids);
    let mut summary_cases = closed_kids;
    summary_cases.extend(extra_refs);
    let summary_entries = read_summary_case_entries(store, &summary_cases)?;
    case_entries.extend(summary_entries);
    case_entries.sort_by_key(|e| e.seq.unwrap_or(0));
    let spec_hashes =
        collect_projection_spec_hashes(&meta_entries, &case_entries, &full_cases, &bound_cases);
    let spec_artifacts = store.read_spec_artifacts_by_hashes(&spec_hashes)?;
    let rules_artifacts = if needs_rules {
        store.read_rules_artifacts()?
    } else {
        Vec::new()
    };
    Ok(ActiveProjectionInputs {
        head,
        meta_entries,
        seat_entries,
        closed_seats,
        case_entries,
        child_links,
        spec_artifacts,
        rules_artifacts,
    })
}

fn read_answer_ack_kinds(
    store: &SqliteTrailStore,
    meta_entries: &[StoredEntry],
) -> Result<BTreeSet<String>, StoreError> {
    let Some(last) = meta_entries.iter().rev().find(|e| e.kind == "spec-adopted") else {
        return Ok(BTreeSet::new());
    };
    let Ok(hash) = CasesHash::new(&last.spec_version) else {
        return Ok(BTreeSet::new());
    };
    let hashes = BTreeSet::from([hash]);
    let artifacts = store.read_spec_artifacts_by_hashes(&hashes)?;
    let mut kinds = BTreeSet::new();
    for art in artifacts {
        collect_answer_ack_kinds(&art.canonical_json, &mut kinds);
    }
    Ok(kinds)
}

fn collect_answer_ack_kinds(canonical_json: &str, out: &mut BTreeSet<String>) {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(canonical_json) else {
        return;
    };
    if let Some(Value::Object(msgs)) = root.get("messages") {
        for (kind, decl) in msgs {
            if is_answer_ack(decl.get("ack")) {
                out.insert(kind.clone());
            }
        }
    }
    if let Some(Value::Object(protos)) = root.get("protocols") {
        for proto in protos.values() {
            if let Some(Value::Object(acks)) = proto.get("acks") {
                out.extend(
                    acks.iter()
                        .filter(|(_, v)| is_answer_ack(Some(*v)))
                        .map(|(k, _)| k.clone()),
                );
            }
        }
    }
}

fn is_answer_ack(val: Option<&Value>) -> bool {
    let Some(v) = val else {
        return false;
    };
    v.as_str() == Some("answer")
        || v.as_object()
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            == Some("answer")
}

fn read_projection_head(store: &SqliteTrailStore) -> Result<ActiveProjectionHead, StoreError> {
    let head = store.trail_head()?;
    let legacy_active = query_opt_string(
        store,
        "SELECT spec_version FROM facts WHERE kind NOT IN ('spec-adopted', 'rules-adopted') ORDER BY seq DESC LIMIT 1",
    )?;
    let last_batch_id = query_opt_string(
        store,
        "SELECT batch_id FROM facts ORDER BY seq DESC LIMIT 1",
    )?;
    let last_case_id = query_opt_string(
        store,
        "SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY seq DESC LIMIT 1",
    )?;
    let last_seat_id = query_opt_string(
        store,
        "SELECT json_extract(payload, '$.seat_id') FROM facts WHERE kind = 'seat-bound' ORDER BY seq DESC LIMIT 1",
    )?;
    let hook_rows = store
        .db
        .query_rows(
            "SELECT MAX(CAST(json_extract(payload, '$.step_index') AS INTEGER)) FROM facts WHERE kind = 'extension-observed' AND json_extract(payload, '$.point') LIKE 'hook:%'",
            &[],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(|err| map_files_err(&err))?;
    let max_hook_step = hook_rows
        .into_iter()
        .next()
        .flatten()
        .and_then(|v| u64::try_from(v).ok());
    Ok(ActiveProjectionHead {
        first_fact_id: head.first_fact_id,
        last_seq: head.last_seq,
        last_fact_id: head.last_fact_id,
        legacy_active,
        last_batch_id,
        last_case_id,
        last_seat_id,
        max_hook_step,
    })
}

fn query_opt_string(store: &SqliteTrailStore, sql: &str) -> Result<Option<String>, StoreError> {
    let rows = store
        .db
        .query_rows(sql, &[], |row| row.get::<_, Option<String>>(0))
        .map_err(|err| map_files_err(&err))?;
    Ok(rows.into_iter().next().flatten())
}

fn read_meta_entries(store: &SqliteTrailStore) -> Result<Vec<StoredEntry>, StoreError> {
    let raw = store
        .db
        .query_rows(META_FACTS_SQL, &[], map_raw_entry_row)
        .map_err(|err| map_files_err(&err))?;
    decode_raw_rows(raw)
}

fn read_last_rules_entry(store: &SqliteTrailStore) -> Result<Option<StoredEntry>, StoreError> {
    let raw = store
        .db
        .query_rows(LAST_RULES_SQL, &[], map_raw_entry_row)
        .map_err(|err| map_files_err(&err))?;
    Ok(decode_raw_rows(raw)?.into_iter().next())
}

fn read_closed_seat_ids(store: &SqliteTrailStore) -> Result<BTreeSet<String>, StoreError> {
    let rows = store
        .db
        .query_rows(
            "SELECT json_extract(payload, '$.seat_id') FROM facts WHERE kind = 'seat-closed'",
            &[],
            |row| row.get::<_, Option<String>>(0),
        )
        .map_err(|err| map_files_err(&err))?;
    Ok(rows.into_iter().flatten().collect())
}

fn read_active_seat_entries(
    store: &SqliteTrailStore,
    closed_seats: &BTreeSet<String>,
    target_seat: Option<&str>,
) -> Result<SeatProjectionResult, StoreError> {
    let mut seen = BTreeSet::new();
    let mut kept: Vec<RawEntryRow> = Vec::new();
    let rows = store
        .db
        .query_rows(SEAT_BOUND_DESC_SQL, &[], |row| {
            let sid: Option<String> = row.get(11)?;
            let Some(sid) = sid else {
                return Ok(None);
            };
            if !seen.insert(sid.clone()) {
                return Ok(None);
            }
            let wanted = !closed_seats.contains(&sid) || target_seat == Some(sid.as_str());
            if !wanted {
                return Ok(None);
            }
            Ok(Some((sid, map_raw_entry_row(row)?)))
        })
        .map_err(|err| map_files_err(&err))?;
    let mut bound_cases = BTreeSet::new();
    for (sid, raw) in rows.into_iter().flatten() {
        if target_seat.is_none_or(|t| t == sid)
            && let Some(cid) = extract_seat_bound_case(&raw.payload_json)
        {
            bound_cases.insert(cid);
        }
        kept.push(raw);
    }
    kept.reverse();
    Ok((decode_raw_rows(kept)?, bound_cases))
}

fn discover_projection_cases(
    store: &SqliteTrailStore,
    bound_cases: &BTreeSet<String>,
    answer_ack_kinds: &BTreeSet<String>,
) -> Result<DiscoveredCases, StoreError> {
    let open_rows = store
        .db
        .query_rows(OPEN_CASES_SQL, &[], |row| row.get::<_, Option<String>>(0))
        .map_err(|err| map_files_err(&err))?;
    let msg_rows = store
        .db
        .query_rows(UNREAD_MSG_CASES_SQL, &[], |row| {
            row.get::<_, Option<String>>(0)
        })
        .map_err(|err| map_files_err(&err))?;
    let mut full_cases: BTreeSet<String> = open_rows.into_iter().flatten().collect();
    full_cases.extend(msg_rows.into_iter().flatten());
    full_cases.extend(read_open_answer_ack_cases(store, answer_ack_kinds)?);
    full_cases.extend(bound_cases.iter().cloned());
    let child_links = read_child_links(store, &full_cases)?;
    let mut closed_kids = BTreeSet::new();
    for (_, child) in &child_links {
        if !full_cases.contains(child) {
            closed_kids.insert(child.clone());
        }
    }
    Ok((full_cases, closed_kids, child_links))
}

fn read_open_answer_ack_cases(
    store: &SqliteTrailStore,
    answer_ack_kinds: &BTreeSet<String>,
) -> Result<Vec<String>, StoreError> {
    if answer_ack_kinds.is_empty() {
        return Ok(Vec::new());
    }
    let kinds: Vec<&str> = answer_ack_kinds.iter().map(String::as_str).collect();
    let placeholders = vec!["?"; kinds.len()].join(", ");
    let sql = format!(
        "SELECT DISTINCT m.case_id FROM facts m WHERE m.kind = 'message-recorded' AND m.case_id IS NOT NULL AND json_extract(m.payload, '$.message_kind') IN ({placeholders}) AND NOT EXISTS (SELECT 1 FROM facts a WHERE a.kind = 'message-acked' AND a.case_id = m.case_id AND json_extract(a.payload, '$.message') = m.id)"
    );
    let refs: Vec<&dyn ToSql> = kinds.iter().map(|k| -> &dyn ToSql { k }).collect();
    let rows = store
        .db
        .query_rows(&sql, &refs, |row| row.get::<_, Option<String>>(0))
        .map_err(|err| map_files_err(&err))?;
    Ok(rows.into_iter().flatten().collect())
}

fn read_child_links(
    store: &SqliteTrailStore,
    parents: &BTreeSet<String>,
) -> Result<Vec<ChildLink>, StoreError> {
    if parents.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = parents.iter().map(String::as_str).collect();
    let placeholders = vec!["?"; ids.len()].join(", ");
    let sql = format!(
        "SELECT DISTINCT json_extract(payload, '$.parent'), case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IN ({placeholders})"
    );
    let refs: Vec<&dyn ToSql> = ids.iter().map(|id| -> &dyn ToSql { id }).collect();
    let rows = store
        .db
        .query_rows(&sql, &refs, |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        })
        .map_err(|err| map_files_err(&err))?;
    Ok(rows
        .into_iter()
        .filter_map(|(p, c)| Some((p?, c?)))
        .collect())
}

fn read_full_case_entries(
    store: &SqliteTrailStore,
    case_ids: &BTreeSet<String>,
) -> Result<Vec<StoredEntry>, StoreError> {
    if case_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = case_ids.iter().map(String::as_str).collect();
    let placeholders = vec!["?"; ids.len()].join(", ");
    let sql = format!(
        "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE case_id IN ({placeholders}) ORDER BY seq ASC"
    );
    let refs: Vec<&dyn ToSql> = ids.iter().map(|id| -> &dyn ToSql { id }).collect();
    let raw = store
        .db
        .query_rows(&sql, &refs, map_raw_entry_row)
        .map_err(|err| map_files_err(&err))?;
    decode_raw_rows(raw)
}

fn read_summary_case_entries(
    store: &SqliteTrailStore,
    case_ids: &BTreeSet<String>,
) -> Result<Vec<StoredEntry>, StoreError> {
    if case_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = case_ids.iter().map(String::as_str).collect();
    let placeholders = vec!["?"; ids.len()].join(", ");
    let sql = format!(
        "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE case_id IN ({placeholders}) AND kind IN ('case-opened', 'case-data-recorded', 'case-moved', 'case-closed', 'case-cancelled') ORDER BY seq ASC"
    );
    let refs: Vec<&dyn ToSql> = ids.iter().map(|id| -> &dyn ToSql { id }).collect();
    let raw = store
        .db
        .query_rows(&sql, &refs, map_raw_entry_row)
        .map_err(|err| map_files_err(&err))?;
    let mut entries = decode_raw_rows(raw)?;
    let cancelled: BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.kind == "case-cancelled")
        .filter_map(|e| e.case_id.as_deref())
        .collect();
    if !cancelled.is_empty() {
        entries.extend(read_last_steps(store, &cancelled)?);
    }
    Ok(entries)
}

fn read_last_steps(
    store: &SqliteTrailStore,
    case_ids: &BTreeSet<&str>,
) -> Result<Vec<StoredEntry>, StoreError> {
    let mut out = Vec::new();
    for cid in case_ids {
        let param: &dyn ToSql = cid;
        let raw = store
            .db
            .query_rows(
                "SELECT seq, batch_id, id, at_ms, spec_version, case_id, source, ref, method, kind, payload FROM facts WHERE case_id = ?1 AND kind = 'step-taken' ORDER BY seq DESC LIMIT 1",
                &[param],
                map_raw_entry_row,
            )
            .map_err(|err| map_files_err(&err))?;
        out.extend(decode_raw_rows(raw)?);
    }
    Ok(out)
}

fn extract_seat_bound_case(payload_json: &str) -> Option<String> {
    let Value::Object(map) = serde_json::from_str::<Value>(payload_json).ok()? else {
        return None;
    };
    let binding = map.get("binding")?.as_object()?;
    binding.get("case_id")?.as_str().map(str::to_owned)
}

fn collect_extra_case_refs(
    entries: &[StoredEntry],
    full_cases: &BTreeSet<String>,
    closed_kids: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for entry in entries {
        let Some(obj) = entry.payload.as_object() else {
            continue;
        };
        if entry.kind == "case-opened"
            && let Some(parent) = obj.get("parent").and_then(ExactJson::as_str)
            && !full_cases.contains(parent)
            && !closed_kids.contains(parent)
        {
            out.insert(parent.to_owned());
        }
        if entry.kind == "case-wait-recorded"
            && let Some(targets) = obj.get("targets").and_then(ExactJson::as_array)
        {
            out.extend(
                targets
                    .iter()
                    .filter_map(|t| t.as_object()?.get("case_id")?.as_str())
                    .filter(|cid| !full_cases.contains(*cid) && !closed_kids.contains(*cid))
                    .map(str::to_owned),
            );
        }
    }
    out
}

fn collect_projection_spec_hashes(
    meta_entries: &[StoredEntry],
    case_entries: &[StoredEntry],
    full_cases: &BTreeSet<String>,
    bound_cases: &BTreeSet<String>,
) -> BTreeSet<CasesHash> {
    let mut hashes = BTreeSet::new();
    if let Some(last_adopted) = meta_entries.iter().rev().find(|e| e.kind == "spec-adopted")
        && let Ok(h) = CasesHash::new(&last_adopted.spec_version)
    {
        hashes.insert(h);
    }
    let mut final_spec_by_case: BTreeMap<&str, &str> = BTreeMap::new();
    let mut children_of_bound: BTreeSet<&str> = BTreeSet::new();
    for entry in case_entries {
        let Some(cid) = entry.case_id.as_deref() else {
            continue;
        };
        if entry.kind == "case-opened" {
            final_spec_by_case.insert(cid, &entry.spec_version);
            if let Some(parent) = entry
                .payload
                .as_object()
                .and_then(|o| o.get("parent"))
                .and_then(ExactJson::as_str)
                && bound_cases.contains(parent)
            {
                children_of_bound.insert(cid);
            }
        } else if entry.kind == "case-moved"
            && let Some(to) = entry
                .payload
                .as_object()
                .and_then(|o| o.get("to"))
                .and_then(ExactJson::as_str)
        {
            final_spec_by_case.insert(cid, to);
        }
    }
    for (cid, hash) in final_spec_by_case {
        if (full_cases.contains(cid) || children_of_bound.contains(cid))
            && let Ok(h) = CasesHash::new(hash)
        {
            hashes.insert(h);
        }
    }
    hashes
}
