use super::projection::{KIDS_SQL, LAST_STEPS, OPEN_SQL, Reader, scan_ids};
use rusqlite::Row;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{ActiveProjectionHead, ActiveProjectionInputs};
use telar_core::protocol::ExactJson;
use telar_core::seat::LEGACY_SCOPE_FIELD;
use telar_core::trail::{StoreError, StoredEntry};

const CASE_SUMMARY_WHERE: &str = "case_id IN ({}) AND +kind IN ('case-opened', 'case-moved', 'case-data-recorded', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const RECENT_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND case_id IS NOT NULL ORDER BY seq DESC LIMIT ?1";
const RECENT_RANGE_SQL: &str = "SELECT case_id FROM facts WHERE case_id >= ?1 AND case_id < ?2 AND +kind = 'case-opened' ORDER BY case_id DESC LIMIT ?3";
const SEAT_BOUND_SQL: &str =
    "kind = 'seat-bound' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1";
const SEAT_CLOSED_SQL: &str =
    "kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1";
const ROLE_SPECS_SQL: &str =
    "SELECT cases_hash, json_extract(canonical_json, ?1) IS NOT NULL FROM spec_artifacts";
const ALL_PROTOS_SQL: &str = "SELECT sa.cases_hash, p.key FROM spec_artifacts sa, json_each(sa.canonical_json, '$.protocols') p WHERE COALESCE(json_extract(p.value, ?1), json_extract(sa.canonical_json, ?2)) = 'all'";
const HAS_PRED_SQL: &str = "SELECT 1 FROM spec_artifacts sa, json_each(sa.canonical_json, '$.protocols') p WHERE json_extract(p.value, '$.predecessorField') IS NOT NULL AND COALESCE(json_extract(p.value, ?1), json_extract(sa.canonical_json, ?2)) = 1 LIMIT 1";
const OPENED_SPECS_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND spec_version IN ({}) AND case_id IS NOT NULL";
const MOVED_SPECS_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-moved' AND json_extract(payload, '$.to') IN ({}) AND case_id IS NOT NULL";
const UNMOVED_ALL_SQL: &str = "SELECT case_id, spec_version, json_extract(payload, '$.protocol') FROM facts WHERE kind = 'case-opened' AND spec_version IN ({}) AND case_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM facts m WHERE m.kind = 'case-moved' AND m.case_id = facts.case_id) ORDER BY seq DESC";
const CASE_PROTO_SQL: &str = "SELECT case_id, spec_version, json_extract(payload, '$.protocol') FROM facts WHERE kind = 'case-opened' AND case_id IN ({})";
const PARENT_PAIR_SQL: &str = "SELECT case_id, json_extract(payload, '$.parent') FROM facts WHERE kind = 'case-opened' AND case_id IN ({})";
const FIELD_OPENED_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, ?1) = ?2 AND case_id IS NOT NULL";
const SCOPE_OPENED_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.scope') = ?1 AND case_id IS NOT NULL";
const FIELD_RECORDED_SQL: &str = "SELECT DISTINCT case_id FROM facts WHERE kind = 'case-data-recorded' AND json_extract(payload, '$.field') = ?1 AND json_extract(payload, '$.value') = ?2 AND case_id IS NOT NULL";
const FIELD_MOVED_SQL: &str = "SELECT DISTINCT case_id FROM facts WHERE kind = 'case-moved' AND json_extract(payload, ?1) = ?2 AND case_id IS NOT NULL";

type WitnessMap = BTreeMap<String, String>;
type SeatCases = (Vec<StoredEntry>, BTreeSet<String>);
type WalkWitness = (BTreeSet<String>, WitnessMap);
type Edges = Vec<(String, String)>;

struct RoleSpecInfo {
    role_specs: Option<BTreeSet<String>>,
    all_specs: BTreeSet<String>,
    all_protos: BTreeSet<String>,
    has_pred: bool,
}

enum SeatBinding<'a> {
    All,
    Case(&'a str),
    Ancestor(&'a str),
    Field(&'a str, &'a str),
}

pub(super) fn load_case_summaries(
    reader: &Reader<'_>,
    target_seat: Option<&str>,
    prefix: &str,
    limit: usize,
) -> Result<ActiveProjectionInputs, StoreError> {
    let head = reader.read_head()?;
    let empty = |h: ActiveProjectionHead| ActiveProjectionInputs {
        head: h,
        entries: Vec::new(),
        spec_artifacts: Vec::new(),
        rules_artifacts: Vec::new(),
    };
    if head.last_seq == 0 || limit == 0 {
        return Ok(empty(head));
    }
    let (seats, candidates) = match target_seat {
        Some(seat_id) => select_seat_cases(reader, seat_id, prefix, limit)?,
        None => (Vec::new(), select_candidates(reader, prefix, limit)?),
    };
    if seats.is_empty() && candidates.is_empty() {
        return Ok(empty(head));
    }
    let mut entries = reader.entries(CASE_SUMMARY_WHERE, &[], Some(&candidates))?;
    let canc = entries
        .iter()
        .filter(|e| e.kind == "case-cancelled")
        .filter_map(|e| e.case_id.clone())
        .collect();
    let steps = reader.entries(LAST_STEPS, &[], Some(&canc))?;
    entries.extend(seats.into_iter().chain(steps));
    entries.sort_by_key(|e| e.seq.unwrap_or(0));
    entries.dedup_by_key(|e| e.seq);
    let spec_artifacts = reader.load_specs(&entries)?;
    Ok(ActiveProjectionInputs {
        head,
        entries,
        spec_artifacts,
        rules_artifacts: Vec::new(),
    })
}

fn select_seat_cases(
    reader: &Reader<'_>,
    seat_id: &str,
    prefix: &str,
    limit: usize,
) -> Result<SeatCases, StoreError> {
    let seats = [
        reader.entries(SEAT_BOUND_SQL, &[&seat_id], None)?,
        reader.entries(SEAT_CLOSED_SQL, &[&seat_id], None)?,
    ]
    .concat();
    let Some((role, binding)) = seats
        .iter()
        .find(|e| e.kind == "seat-bound")
        .and_then(seat_binding_info)
    else {
        return Ok((seats, BTreeSet::new()));
    };
    let Some(info) = role_spec_info(reader, role)? else {
        return Ok((seats, BTreeSet::new()));
    };
    let anchors = match binding {
        SeatBinding::All => {
            let mut out = select_role_candidates(reader, &info, prefix, limit)?;
            out.extend(find_all_anchor(reader, &info, None)?);
            return Ok((seats, out));
        }
        SeatBinding::Case(cid) => BTreeSet::from([cid.to_owned()]),
        SeatBinding::Ancestor(cid) => {
            let mut set = BTreeSet::from([cid.to_owned()]);
            set.extend(walk_kids(reader, &set)?);
            set
        }
        SeatBinding::Field(f, v) => field_anchors(reader, f, v)?,
    };
    let selected = select_anchored(reader, &info, &anchors, (prefix, limit))?;
    Ok((seats, selected))
}

fn select_anchored(
    reader: &Reader<'_>,
    info: &RoleSpecInfo,
    anchors: &BTreeSet<String>,
    (prefix, limit): (&str, usize),
) -> Result<BTreeSet<String>, StoreError> {
    if anchors.is_empty() {
        return Ok(BTreeSet::new());
    }
    let (ancestors, child_w) = walk_parents(reader, anchors)?;
    let desc = walk_kids(reader, anchors)?;
    let (preds, pred_w) = if info.has_pred {
        walk_witness(anchors, |f| pred_links(reader, f))?
    } else {
        (BTreeSet::new(), WitnessMap::new())
    };
    let mut universe = anchors.clone();
    universe.extend(ancestors.into_iter().chain(desc).chain(preds));
    let mut selected = if universe.len() <= limit {
        universe
    } else {
        let open_all = reader.str_set(OPEN_SQL, &[], None)?;
        let picked = pick_open_first(&universe, &open_all, prefix, limit);
        let mut out = picked.clone();
        for id in &picked {
            follow_witness(id, &child_w, &mut out);
            follow_witness(id, &pred_w, &mut out);
        }
        out.extend(walk_parents(reader, &out)?.0);
        out
    };
    if !info.all_protos.is_empty()
        && let Some(anchor) = find_all_anchor(reader, info, Some(anchors))?
    {
        let mut chain = BTreeSet::from([anchor]);
        chain.extend(walk_parents(reader, &chain)?.0);
        selected.extend(chain);
        selected.extend(select_role_candidates(reader, info, prefix, limit)?);
    }
    Ok(selected)
}

fn select_role_candidates(
    reader: &Reader<'_>,
    info: &RoleSpecInfo,
    prefix: &str,
    limit: usize,
) -> Result<BTreeSet<String>, StoreError> {
    let Some(specs) = &info.role_specs else {
        return select_candidates(reader, prefix, limit);
    };
    let mut cases = reader.str_set(OPENED_SPECS_SQL, &[], Some(specs))?;
    cases.extend(reader.str_set(MOVED_SPECS_SQL, &[], Some(specs))?);
    let open_all = reader.str_set(OPEN_SQL, &[], None)?;
    Ok(pick_open_first(&cases, &open_all, prefix, limit))
}

fn pick_open_first(
    pool: &BTreeSet<String>,
    open_all: &BTreeSet<String>,
    prefix: &str,
    limit: usize,
) -> BTreeSet<String> {
    let mut items: Vec<(bool, &str)> = pool
        .iter()
        .filter(|id| prefix.is_empty() || id.starts_with(prefix))
        .map(|id| (open_all.contains(id), id.as_str()))
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(a.1)));
    items
        .into_iter()
        .take(limit)
        .map(|(_, id)| id.to_owned())
        .collect()
}

fn select_candidates(
    reader: &Reader<'_>,
    prefix: &str,
    limit: usize,
) -> Result<BTreeSet<String>, StoreError> {
    let open_all = reader.str_set(OPEN_SQL, &[], None)?;
    let mut selected = pick_open_first(&open_all, &open_all, prefix, limit);
    if selected.len() >= limit {
        return Ok(selected);
    }
    let cap = i64::try_from(limit).unwrap_or(i64::MAX);
    let map = |r: &Row<'_>| r.get::<_, Option<String>>(0);
    let rows = if !prefix.is_empty()
        && let Some(hi) = prefix_upper_bound(prefix)
    {
        reader.query(RECENT_RANGE_SQL, &[&prefix, &hi, &cap], None, map)?
    } else {
        reader.query(RECENT_SQL, &[&cap], None, map)?
    };
    for id in rows
        .into_iter()
        .flatten()
        .filter(|id| prefix.is_empty() || id.starts_with(prefix))
    {
        if selected.len() >= limit {
            break;
        }
        selected.insert(id);
    }
    Ok(selected)
}

fn role_spec_info(reader: &Reader<'_>, role: &str) -> Result<Option<RoleSpecInfo>, StoreError> {
    let p_role = format!("$.roles.\"{role}\"");
    let rows = reader.query(ROLE_SPECS_SQL, &[&p_role], None, |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
    })?;
    let specs: BTreeSet<String> = rows
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(h, _)| h.clone())
        .collect();
    if specs.is_empty() {
        return Ok(None);
    }
    let role_specs = (specs.len() < rows.len()).then_some(specs);
    let (rv, rl) = (
        format!("$.roleViews.\"{role}\".view"),
        format!("{p_role}.view"),
    );
    let pairs = reader.query(ALL_PROTOS_SQL, &[&rv, &rl], None, |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let all_specs = pairs.iter().map(|(h, _)| h.clone()).collect();
    let all_protos = pairs.into_iter().map(|(_, p)| p).collect();
    let (rp, lp) = (
        format!("$.roleViews.\"{role}\".includePredecessor"),
        format!("{p_role}.includePredecessor"),
    );
    let has_pred = !reader
        .query(HAS_PRED_SQL, &[&rp, &lp], None, |r| r.get::<_, i64>(0))?
        .is_empty();
    Ok(Some(RoleSpecInfo {
        role_specs,
        all_specs,
        all_protos,
        has_pred,
    }))
}

fn find_all_anchor(
    reader: &Reader<'_>,
    info: &RoleSpecInfo,
    cases: Option<&BTreeSet<String>>,
) -> Result<Option<String>, StoreError> {
    let (sql, set) = cases.map_or((UNMOVED_ALL_SQL, &info.all_specs), |c| (CASE_PROTO_SQL, c));
    let rows = reader.query(sql, &[], Some(set), |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut fallback = None;
    for (cid, sv, proto) in rows {
        if proto.as_ref().is_some_and(|n| info.all_protos.contains(n)) {
            if info.all_specs.contains(&sv) {
                return Ok(Some(cid));
            }
            fallback = fallback.or(Some(cid));
        }
    }
    if fallback.is_some() || cases.is_some() {
        return Ok(fallback);
    }
    let moved = reader.str_set(MOVED_SPECS_SQL, &[], Some(&info.all_specs))?;
    find_all_anchor(reader, info, Some(&moved))
}

fn field_anchors(
    reader: &Reader<'_>,
    field: &str,
    value: &str,
) -> Result<BTreeSet<String>, StoreError> {
    let (dp, up) = (
        format!("$.data.\"{field}\""),
        format!("$.upcast.data.\"{field}\""),
    );
    let mut anchors = reader.str_set(FIELD_OPENED_SQL, &[&dp, &value], None)?;
    if field == LEGACY_SCOPE_FIELD {
        anchors.extend(reader.str_set(SCOPE_OPENED_SQL, &[&value], None)?);
    }
    anchors.extend(reader.str_set(FIELD_RECORDED_SQL, &[&field, &value], None)?);
    anchors.extend(reader.str_set(FIELD_MOVED_SQL, &[&up, &value], None)?);
    Ok(anchors)
}

fn walk_parents(
    reader: &Reader<'_>,
    anchors: &BTreeSet<String>,
) -> Result<WalkWitness, StoreError> {
    walk_witness(anchors, |front| {
        let rows = reader.query(PARENT_PAIR_SQL, &[], Some(front), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        Ok(rows
            .into_iter()
            .filter_map(|(c, p)| Some((c, p?)))
            .collect())
    })
}

fn walk_kids(
    reader: &Reader<'_>,
    anchors: &BTreeSet<String>,
) -> Result<BTreeSet<String>, StoreError> {
    Ok(walk_witness(anchors, |front| {
        Ok(reader
            .str_set(KIDS_SQL, &[], Some(front))?
            .into_iter()
            .map(|cid| (String::new(), cid))
            .collect())
    })?
    .0)
}

fn walk_witness(
    anchors: &BTreeSet<String>,
    mut step: impl FnMut(&BTreeSet<String>) -> Result<Edges, StoreError>,
) -> Result<WalkWitness, StoreError> {
    let (mut seen, mut out, mut witness, mut front) = (
        anchors.clone(),
        BTreeSet::new(),
        WitnessMap::new(),
        anchors.clone(),
    );
    while !front.is_empty() {
        let pairs = step(&front)?;
        front = BTreeSet::new();
        for (src, dst) in pairs {
            if seen.insert(dst.clone()) {
                witness.insert(dst.clone(), src);
                out.insert(dst.clone());
                front.insert(dst);
            }
        }
    }
    Ok((out, witness))
}

fn pred_links(reader: &Reader<'_>, front: &BTreeSet<String>) -> Result<Edges, StoreError> {
    let empty = BTreeSet::new();
    let mut out = Vec::new();
    for entry in reader.entries(CASE_SUMMARY_WHERE, &[], Some(front))? {
        if let Some(cid) = entry.case_id {
            let mut ids = BTreeSet::new();
            scan_ids(&entry.payload, &empty, &mut ids);
            out.extend(ids.into_iter().map(|p| (cid.clone(), p)));
        }
    }
    Ok(out)
}

fn seat_binding_info(entry: &StoredEntry) -> Option<(&str, SeatBinding<'_>)> {
    let obj = entry.payload.as_object()?;
    let (role, binding) = (obj.get("role")?.as_str()?, obj.get("binding")?.as_object()?);
    let get = |k| binding.get(k).and_then(ExactJson::as_str);
    let parsed = match get("kind")? {
        "all" => SeatBinding::All,
        "case" => SeatBinding::Case(get("case_id")?),
        "ancestor" => SeatBinding::Ancestor(get("case_id")?),
        "field" => SeatBinding::Field(get("field")?, get("value")?),
        _ => return None,
    };
    Some((role, parsed))
}

fn follow_witness(start: &str, map: &WitnessMap, dest: &mut BTreeSet<String>) {
    let mut cur = start;
    while let Some(next) = map.get(cur) {
        if !dest.insert(next.clone()) {
            break;
        }
        cur = next.as_str();
    }
}

fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut bytes = prefix.as_bytes().to_vec();
    while let Some(last) = bytes.pop() {
        if last < 0x7f {
            bytes.push(last.saturating_add(1));
            return String::from_utf8(bytes).ok();
        }
    }
    None
}
