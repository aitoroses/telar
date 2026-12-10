use super::{
    FACT_COLUMNS, SqliteTrailStore, decode_raw_rows, map_artifact_row, map_files_err,
    map_raw_entry_row,
};
use rusqlite::{Error as SqlErr, Row, ToSql};
use std::collections::BTreeSet;
use telar_core::case::{ActiveProjectionHead, ActiveProjectionInputs};
use telar_core::protocol::{CaseId, ExactJson, RulesSpec};
use telar_core::trail::{StoreError, StoredEntry, StoredSpecArtifact, TrailStore};

type HeadMeta = (ActiveProjectionHead, Vec<StoredEntry>, bool);
type TargetCase = Option<(String, String)>;
type CaseScan = (Vec<StoredEntry>, BTreeSet<String>, BTreeSet<String>);

const META_WHERE: &str = "seq IN (SELECT seq FROM facts WHERE kind = 'role-availability-changed' UNION ALL SELECT MAX(seq) FROM facts WHERE kind = 'spec-adopted' UNION ALL SELECT MAX(seq) FROM facts WHERE kind = 'rules-adopted' UNION ALL SELECT r.seq FROM facts r WHERE r.kind = 'action-requested' AND NOT EXISTS (SELECT 1 FROM facts c WHERE c.kind = 'action-completed' AND c.case_id = r.case_id AND json_extract(c.payload, '$.request') = r.id)) ORDER BY seq ASC";
const HEAD_SQL: &str = "SELECT (SELECT id FROM facts ORDER BY seq ASC LIMIT 1), MAX(seq), (SELECT id FROM facts ORDER BY seq DESC LIMIT 1) FROM facts";
const OPEN_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND case_id IS NOT NULL EXCEPT SELECT case_id FROM facts WHERE kind IN ('case-closed', 'case-cancelled') AND case_id IS NOT NULL";
const RECENT_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' AND case_id IS NOT NULL ORDER BY seq DESC LIMIT ?1";
const RECENT_RANGE_SQL: &str = "SELECT case_id FROM facts WHERE case_id >= ?1 AND case_id < ?2 AND +kind = 'case-opened' ORDER BY case_id DESC LIMIT ?3";
const UNACKED_MSGS: &str = "SELECT DISTINCT m.case_id, json_extract(m.payload, '$.message_kind') FROM facts m WHERE m.kind = 'message-recorded' AND m.case_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM facts a WHERE a.kind = 'message-acked' AND a.case_id = m.case_id AND json_extract(a.payload, '$.message') = m.id)";
const SPEC_JSONS: &str = "SELECT canonical_json FROM spec_artifacts";
const ACK_KINDS: &str = "SELECT DISTINCT j.key FROM spec_artifacts, json_each(canonical_json, '$.messages') j WHERE canonical_json LIKE '%\"kind\":\"answer\"%' AND json_extract(j.value, '$.ack.kind') = 'answer' UNION SELECT DISTINCT a.key FROM spec_artifacts, json_each(canonical_json, '$.protocols') p, json_each(COALESCE(json_extract(p.value, '$.acks'), '{}')) a WHERE canonical_json LIKE '%\"kind\":\"answer\"%' AND json_extract(a.value, '$.kind') = 'answer'";
const ACTIVE_SEATS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE kind = 'seat-bound' AND json_extract(payload, '$.seat_id') NOT IN (SELECT json_extract(payload, '$.seat_id') FROM facts WHERE kind = 'seat-closed') GROUP BY json_extract(payload, '$.seat_id')) ORDER BY seq ASC";
const PARENT_SQL: &str = "SELECT DISTINCT json_extract(payload, '$.parent') FROM facts WHERE kind = 'case-opened' AND case_id IN ({})";
const KIDS_SQL: &str = "SELECT DISTINCT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IN ({})";
const SUMMARY_WHERE: &str = "case_id IN ({}) AND kind IN ('case-opened', 'case-moved', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const CASE_SUMMARY_WHERE: &str = "case_id IN ({}) AND +kind IN ('case-opened', 'case-moved', 'case-data-recorded', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const ALL_CASE_SUMMARY_WHERE: &str = "kind IN ('case-opened', 'case-moved', 'case-data-recorded', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const LAST_STEPS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE +kind = 'step-taken' AND case_id IN ({}) GROUP BY case_id)";
const SPEC_SQL: &str = "SELECT cases_hash, canonical_json, stored_at_ms FROM spec_artifacts WHERE cases_hash IN ({}) ORDER BY cases_hash ASC";
const LEAST_SPEC: &str = "SELECT cases_hash FROM spec_artifacts ORDER BY cases_hash ASC LIMIT 1";
const SQL_IN_CHUNK: usize = 500;

pub(super) fn read_active_projection_between(
    store: &SqliteTrailStore,
    target: Option<&str>,
    on_stage: impl FnMut(u8),
) -> Result<ActiveProjectionInputs, StoreError> {
    store.db.with_read_transaction(
        |e| map_files_err(&e),
        || Reader(store).load(target, on_stage),
    )
}

pub(super) fn load_case_summary_projection_inputs(
    store: &SqliteTrailStore,
    target_seat: Option<&str>,
    prefix: &str,
    limit: usize,
) -> Result<ActiveProjectionInputs, StoreError> {
    store.db.with_read_transaction(
        |e| map_files_err(&e),
        || Reader(store).load_case_summaries(target_seat, prefix, limit),
    )
}

struct Reader<'a>(&'a SqliteTrailStore);

impl Reader<'_> {
    fn load(
        &self,
        target: Option<&str>,
        mut on_stage: impl FnMut(u8),
    ) -> Result<ActiveProjectionInputs, StoreError> {
        let (head, mut entries, needs_rules) = self.head_meta()?;
        on_stage(0);
        let (seats, full, mut sum) = self.discover(target)?;
        on_stage(1);
        let cases = self.entries("case_id IN ({}) ORDER BY seq ASC", &[], Some(&full))?;
        for e in &cases {
            if matches!(
                e.kind.as_str(),
                "case-wait-recorded" | "case-data-recorded" | "case-opened" | "case-moved"
            ) {
                scan_ids(&e.payload, &full, &mut sum);
            }
        }
        let sum_e = self.entries(SUMMARY_WHERE, &[], Some(&sum))?;
        let canc = sum_e
            .iter()
            .filter(|e| e.kind == "case-cancelled")
            .filter_map(|e| e.case_id.clone())
            .collect();
        let steps = self.entries(LAST_STEPS, &[], Some(&canc))?;
        entries.extend(seats.into_iter().chain(cases).chain(sum_e).chain(steps));
        entries.sort_by_key(|e| e.seq.unwrap_or(0));
        entries.dedup_by_key(|e| e.seq);
        let spec_artifacts = self.load_specs(&entries)?;
        let rules_artifacts = needs_rules
            .then(|| self.0.read_rules_artifacts())
            .transpose()?
            .unwrap_or_default();
        Ok(ActiveProjectionInputs {
            head,
            entries,
            spec_artifacts,
            rules_artifacts,
        })
    }

    fn load_case_summaries(
        &self,
        target_seat: Option<&str>,
        prefix: &str,
        limit: usize,
    ) -> Result<ActiveProjectionInputs, StoreError> {
        let head = self.read_head()?;
        if head.last_seq == 0 || limit == 0 {
            return Ok(empty_projection_inputs(head));
        }
        let mut entries = if let Some(seat_id) = target_seat {
            let mut seats = [
                self.entries(
                    "kind = 'seat-bound' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1",
                    &[&seat_id],
                    None,
                )?,
                self.entries(
                    "kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1",
                    &[&seat_id],
                    None,
                )?,
            ]
            .concat();
            if !seats.iter().any(|e| e.kind == "seat-bound") {
                return Ok(empty_projection_inputs(head));
            }
            seats.extend(self.entries(ALL_CASE_SUMMARY_WHERE, &[], None)?);
            seats
        } else {
            let candidates = self.select_summary_candidates(prefix, limit)?;
            if candidates.is_empty() {
                return Ok(empty_projection_inputs(head));
            }
            self.entries(CASE_SUMMARY_WHERE, &[], Some(&candidates))?
        };
        entries.sort_by_key(|e| e.seq.unwrap_or(0));
        entries.dedup_by_key(|e| e.seq);
        let spec_artifacts = self.load_specs(&entries)?;
        Ok(ActiveProjectionInputs {
            head,
            entries,
            spec_artifacts,
            rules_artifacts: Vec::new(),
        })
    }

    fn select_summary_candidates(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<BTreeSet<String>, StoreError> {
        let mut open: Vec<String> = self
            .str_set(OPEN_SQL, &[], None)?
            .into_iter()
            .filter(|id| prefix.is_empty() || id.starts_with(prefix))
            .collect();
        open.sort_by(|a, b| b.cmp(a));
        let mut selected: BTreeSet<String> = open.into_iter().take(limit).collect();
        if selected.len() >= limit {
            return Ok(selected);
        }
        let cap = i64::try_from(limit).unwrap_or(i64::MAX);
        let map = |r: &Row<'_>| r.get::<_, Option<String>>(0);
        let rows = if !prefix.is_empty()
            && let Some(hi) = prefix_upper_bound(prefix)
        {
            self.query(RECENT_RANGE_SQL, &[&prefix, &hi, &cap], None, map)?
        } else {
            self.query(RECENT_SQL, &[&cap], None, map)?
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

    fn load_specs(&self, entries: &[StoredEntry]) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        let mut hashes: BTreeSet<String> = entries.iter().map(|e| e.spec_version.clone()).collect();
        for e in entries.iter().filter(|e| e.kind == "case-moved") {
            hashes.extend(
                e.payload
                    .as_object()
                    .and_then(|o| o.get("to")?.as_str())
                    .map(str::to_owned),
            );
        }
        hashes.extend(self.str_set(LEAST_SPEC, &[], None)?);
        self.query(SPEC_SQL, &[], Some(&hashes), map_artifact_row)
    }

    fn read_head(&self) -> Result<ActiveProjectionHead, StoreError> {
        let map = |r: &Row<'_>| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                r.get(2)?,
            ))
        };
        let (first_fact_id, seq, last_fact_id) = self
            .query(HEAD_SQL, &[], None, map)?
            .pop()
            .unwrap_or_default();
        let last_seq = u64::try_from(seq).map_err(|e| StoreError::Backend {
            message: format!("bad seq {seq}: {e}"),
        })?;
        Ok(ActiveProjectionHead {
            first_fact_id,
            last_seq,
            last_fact_id,
        })
    }

    fn head_meta(&self) -> Result<HeadMeta, StoreError> {
        let head = self.read_head()?;
        let out = self.entries(META_WHERE, &[], None)?;
        let def = RulesSpec::default();
        let needs = out
            .iter()
            .find(|e| e.kind == "rules-adopted")
            .is_some_and(|e| {
                e.payload.as_object().and_then(|o| o.get("rules")?.as_str())
                    != Some(def.hash().as_str())
            });
        Ok((head, out, needs))
    }

    fn scan_seats(
        &self,
        rows: &[StoredEntry],
        target: Option<&str>,
        bound: &mut BTreeSet<String>,
    ) -> Result<TargetCase, StoreError> {
        let (mut ct, mut seen_all, mut seen_fields) = (None, false, BTreeSet::new());
        for ent in rows.iter().filter(|e| e.kind == "seat-bound") {
            let Some((obj, b)) = ent
                .payload
                .as_object()
                .and_then(|o| Some((o, o.get("binding")?.as_object()?)))
            else {
                continue;
            };
            let get = |k| b.get(k).and_then(ExactJson::as_str);
            if let Some(cid) = get("case_id") {
                bound.insert(cid.to_owned());
                let role = (get("kind") == Some("case"))
                    .then(|| target.and_then(|_| obj.get("role")?.as_str()))
                    .flatten();
                ct = role.map(|r| (r.to_owned(), cid.to_owned())).or(ct);
            } else if get("kind") == Some("all") && !seen_all {
                seen_all = true;
                bound.extend(self.str_set("SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY case_id ASC LIMIT 1", &[], None)?);
            } else if get("kind") == Some("field")
                && let (Some(f), Some(v)) = (get("field"), get("value"))
                && seen_fields.insert((f, v))
            {
                let mut ids = self.str_set("SELECT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, ?1) = ?2 ORDER BY case_id ASC LIMIT 1", &[&format!("$.data.\"{f}\""), &v], None)?;
                ids.extend(self.str_set("SELECT case_id FROM facts WHERE kind = 'case-data-recorded' AND json_extract(payload, '$.field') = ?1 AND json_extract(payload, '$.value') = ?2 ORDER BY case_id ASC LIMIT 1", &[&f, &v], None)?);
                bound.extend(ids.into_iter().take(1));
            }
        }
        Ok(ct)
    }

    fn unacked_answer_cases(
        &self,
        open: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, StoreError> {
        let closed: Vec<(String, String)> = self
            .query(UNACKED_MSGS, &[], None, |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .into_iter()
            .filter_map(|(c, k)| (!open.contains(&c)).then(|| Some((c, k?))).flatten())
            .collect();
        if closed.is_empty() {
            return Ok(BTreeSet::new());
        }
        let pats: Vec<(String, String)> = closed
            .iter()
            .map(|(_, k)| k.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|k| {
                (
                    format!("\"{k}\":{{\"ack\":{{\"kind\":\"answer\""),
                    format!("\"{k}\":{{\"kind\":\"answer\""),
                )
            })
            .collect();
        let hit = self
            .query(SPEC_JSONS, &[], None, |r| r.get::<_, String>(0))?
            .iter()
            .any(|j| pats.iter().any(|(a, b)| j.contains(a) || j.contains(b)));
        if !hit {
            return Ok(BTreeSet::new());
        }
        let acks = self.str_set(ACK_KINDS, &[], None)?;
        Ok(closed
            .into_iter()
            .filter(|(_, k)| acks.contains(k))
            .map(|(c, _)| c)
            .collect())
    }

    fn walk_parents(
        &self,
        mut front: BTreeSet<String>,
        full: &BTreeSet<String>,
        dest: &mut BTreeSet<String>,
    ) -> Result<(), StoreError> {
        while !front.is_empty() {
            front = self
                .str_set(PARENT_SQL, &[], Some(&front))?
                .into_iter()
                .filter(|p| !full.contains(p) && dest.insert(p.clone()))
                .collect();
        }
        Ok(())
    }

    fn discover(&self, target: Option<&str>) -> Result<CaseScan, StoreError> {
        let mut seats = match target {
            Some(s) => [
                self.entries("kind = 'seat-bound' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1", &[&s], None)?,
                self.entries("kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1", &[&s], None)?,
            ].concat(),
            None => self.entries(ACTIVE_SEATS, &[], None)?,
        };
        let mut bound = BTreeSet::new();
        let ct = self.scan_seats(&seats, target, &mut bound)?;
        if let (Some(_), Some((role, c))) = (target, ct)
            && seats.iter().any(|e| e.kind == "seat-closed")
            && !self.str_set("SELECT case_id FROM facts WHERE case_id = ?1 AND kind IN ('case-closed', 'case-cancelled') LIMIT 1", &[&c], None)?.is_empty()
            && self.str_set("SELECT cases_hash FROM spec_artifacts WHERE json_extract(canonical_json, ?1) = 'all' LIMIT 1", &[&format!("$.roles.\"{role}\".view")], None)?.is_empty()
        {
            let full = BTreeSet::new();
            let mut sum = BTreeSet::from([c]);
            self.walk_parents(sum.clone(), &full, &mut sum)?;
            return Ok((seats, full, sum));
        }
        if target.is_some() {
            seats.extend(self.entries(ACTIVE_SEATS, &[], None)?);
        }
        let mut full = self.str_set(OPEN_SQL, &[], None)?;
        let ack_cases = self.unacked_answer_cases(&full)?;
        full.extend(ack_cases);
        full.extend(bound);
        self.walk_parents(full.clone(), &BTreeSet::new(), &mut full)?;
        let kids = self.str_set(KIDS_SQL, &[], Some(&full))?;
        let sum = kids.into_iter().filter(|c| !full.contains(c)).collect();
        Ok((seats, full, sum))
    }

    fn query<T>(
        &self,
        sql: &str,
        p: &[&dyn ToSql],
        in_set: Option<&BTreeSet<String>>,
        mut map: impl FnMut(&Row<'_>) -> Result<T, SqlErr>,
    ) -> Result<Vec<T>, StoreError> {
        let Some(set) = in_set else {
            return self
                .0
                .db
                .query_rows(sql, p, map)
                .map_err(|e| map_files_err(&e));
        };
        if set.is_empty() {
            return Ok(Vec::new());
        }
        let items: Vec<&dyn ToSql> = set.iter().map(|x| -> &dyn ToSql { x }).collect();
        let mut out = Vec::new();
        for chunk in items.chunks(SQL_IN_CHUNK) {
            let q = sql.replace("{}", &vec!["?"; chunk.len()].join(", "));
            let rows = self
                .0
                .db
                .query_rows(&q, chunk, &mut map)
                .map_err(|e| map_files_err(&e))?;
            out.extend(rows);
        }
        Ok(out)
    }

    fn str_set(
        &self,
        sql: &str,
        p: &[&dyn ToSql],
        set: Option<&BTreeSet<String>>,
    ) -> Result<BTreeSet<String>, StoreError> {
        Ok(self
            .query(sql, p, set, |r| r.get::<_, Option<String>>(0))?
            .into_iter()
            .flatten()
            .collect())
    }

    fn entries(
        &self,
        clause: &str,
        p: &[&dyn ToSql],
        set: Option<&BTreeSet<String>>,
    ) -> Result<Vec<StoredEntry>, StoreError> {
        let sql = format!("SELECT {FACT_COLUMNS} FROM facts WHERE {clause}");
        let mut out = decode_raw_rows(self.query(&sql, p, set, map_raw_entry_row)?)?;
        if set.is_some_and(|s| s.len() > SQL_IN_CHUNK) {
            out.sort_by_key(|e| e.seq.unwrap_or(0));
            out.dedup_by_key(|e| e.seq);
        }
        Ok(out)
    }
}

const fn empty_projection_inputs(head: ActiveProjectionHead) -> ActiveProjectionInputs {
    ActiveProjectionInputs {
        head,
        entries: Vec::new(),
        spec_artifacts: Vec::new(),
        rules_artifacts: Vec::new(),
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

fn scan_ids(v: &ExactJson, full: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    if let Some(s) = v.as_str() {
        if CaseId::new(s).is_ok() && !full.contains(s) {
            out.insert(s.to_owned());
        }
    } else if let Some(a) = v.as_array() {
        for x in a {
            scan_ids(x, full, out);
        }
    } else if let Some(m) = v.as_object() {
        for x in m.values() {
            scan_ids(x, full, out);
        }
    }
}
