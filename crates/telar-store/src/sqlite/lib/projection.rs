use super::{
    FACT_COLUMNS, SqliteTrailStore, decode_raw_rows, map_artifact_row, map_files_err,
    map_raw_entry_row,
};
use rusqlite::{Error as SqlErr, Row, ToSql};
use std::collections::BTreeSet;
use telar_core::case::{
    ActiveProjectionHead, ActiveProjectionInputs, ProjectionDeltaInputs, ProjectionHead,
    ProjectionScope,
};
use telar_core::protocol::{CaseId, ExactJson, FactId, RulesSpec, Sha256Hex, sha256_hex};
use telar_core::seat::SeatId;
use telar_core::trail::{StoreError, StoredEntry, StoredSpecArtifact, TrailStore};

#[derive(Debug, Clone)]
pub enum DeltaPlan {
    UpToDate,
    Apply(ProjectionDeltaInputs),
    Rebuild,
}

type HeadMeta = (ActiveProjectionHead, Vec<StoredEntry>, bool);
type TargetCase = Option<(String, String)>;
type CaseScan = (Vec<StoredEntry>, BTreeSet<String>, BTreeSet<String>);
pub(super) type DeltaResult = (DeltaPlan, Option<ActiveProjectionHead>);
type FastHead = (ActiveProjectionHead, i64, Option<String>);

const META_WHERE: &str = "seq IN (SELECT seq FROM facts WHERE kind = 'role-availability-changed' UNION ALL SELECT MAX(seq) FROM facts WHERE kind = 'spec-adopted' UNION ALL SELECT MAX(seq) FROM facts WHERE kind = 'rules-adopted' UNION ALL SELECT r.seq FROM facts r WHERE r.kind = 'action-requested' AND NOT EXISTS (SELECT 1 FROM facts c WHERE c.kind = 'action-completed' AND c.case_id = r.case_id AND json_extract(c.payload, '$.request') = r.id)) ORDER BY seq ASC";
const HEAD_SQL: &str = "SELECT (SELECT id FROM facts ORDER BY seq ASC LIMIT 1), MAX(seq), (SELECT id FROM facts ORDER BY seq DESC LIMIT 1) FROM facts";
const AT_ID_SQL: &str = "SELECT id FROM facts WHERE seq = ?1";
const ROW_JSON_SQL: &str = "SELECT json_array(seq, batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload) FROM facts WHERE seq > ?1 AND seq <= ?2 ORDER BY seq ASC";
const SEAT_CLOSED_SQL: &str = "SELECT '1' FROM facts WHERE kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 LIMIT 1";
const CASE_EXISTS_SQL: &str = "SELECT '1' FROM facts WHERE case_id IN ({}) LIMIT 1";
const OPEN_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' EXCEPT SELECT case_id FROM facts WHERE kind IN ('case-closed', 'case-cancelled')";
const UNREAD_SQL: &str = "SELECT DISTINCT d.case_id FROM facts d WHERE d.kind = 'message-delivered' AND d.case_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM facts r WHERE r.kind = 'message-read' AND r.case_id = d.case_id AND json_extract(r.payload, '$.message') = json_extract(d.payload, '$.message') AND json_extract(r.payload, '$.seat_id') = json_extract(d.payload, '$.seat_id'))";
const UNREAD_SEAT: &str = "SELECT DISTINCT d.case_id FROM facts d WHERE d.kind = 'message-delivered' AND d.case_id IS NOT NULL AND json_extract(d.payload, '$.seat_id') = ?1 AND NOT EXISTS (SELECT 1 FROM facts r WHERE r.kind = 'message-read' AND r.case_id = d.case_id AND json_extract(r.payload, '$.message') = json_extract(d.payload, '$.message') AND json_extract(r.payload, '$.seat_id') = ?1)";
const ACK_KINDS: &str = "SELECT DISTINCT j.key FROM spec_artifacts, json_each(canonical_json, '$.messages') j WHERE json_extract(j.value, '$.ack.kind') = 'answer' UNION SELECT DISTINCT a.key FROM spec_artifacts, json_each(canonical_json, '$.protocols') p, json_each(COALESCE(json_extract(p.value, '$.acks'), '{}')) a WHERE json_extract(a.value, '$.kind') = 'answer'";
const ACK_SQL: &str = "SELECT DISTINCT m.case_id FROM facts m WHERE m.kind = 'message-recorded' AND m.case_id IS NOT NULL AND json_extract(m.payload, '$.message_kind') IN ({}) AND NOT EXISTS (SELECT 1 FROM facts a WHERE a.kind = 'message-acked' AND a.case_id = m.case_id AND json_extract(a.payload, '$.message') = m.id)";
const ACTIVE_SEATS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE kind = 'seat-bound' GROUP BY json_extract(payload, '$.seat_id')) AND json_extract(payload, '$.seat_id') NOT IN (SELECT json_extract(payload, '$.seat_id') FROM facts WHERE kind = 'seat-closed') ORDER BY seq ASC";
const PARENT_SQL: &str = "SELECT DISTINCT json_extract(payload, '$.parent') FROM facts WHERE kind = 'case-opened' AND case_id IN ({})";
const KIDS_SQL: &str = "SELECT DISTINCT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IN ({})";
const SUMMARY_WHERE: &str = "case_id IN ({}) AND kind IN ('case-opened', 'case-data-recorded', 'case-moved', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const LAST_STEPS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE kind = 'step-taken' AND case_id IN ({}) GROUP BY case_id)";
const SPEC_SQL: &str = "SELECT cases_hash, canonical_json, stored_at_ms FROM spec_artifacts WHERE cases_hash IN ({}) ORDER BY cases_hash ASC";
const LEAST_SPEC: &str = "SELECT cases_hash FROM spec_artifacts ORDER BY cases_hash ASC LIMIT 1";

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

pub(super) struct Reader<'a>(pub(super) &'a SqliteTrailStore);

impl Reader<'_> {
    pub(super) fn spec_artifacts(
        &self,
        mut hashes: BTreeSet<String>,
        include_least: Option<()>,
    ) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        if include_least.is_some() {
            hashes.extend(self.str_set(LEAST_SPEC, &[], None)?);
        }
        self.query(SPEC_SQL, &[], Some(&hashes), map_artifact_row)
    }

    pub(super) fn scope(&self, target: Option<&str>) -> Result<ProjectionScope, StoreError> {
        if let Some(sid) = target.and_then(|s| SeatId::new(s).ok())
            && !self
                .str_set(SEAT_CLOSED_SQL, &[&sid.as_str()], None)?
                .is_empty()
        {
            return Ok(ProjectionScope::ClosedSeat(sid));
        }
        Ok(ProjectionScope::Active)
    }

    pub(super) fn load(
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
        let spec_artifacts = self.query(SPEC_SQL, &[], Some(&hashes), map_artifact_row)?;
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

    fn fold_rows(&self, seed: &str, from_excl: i64, to_incl: i64) -> Result<String, StoreError> {
        let mut acc = seed.to_owned();
        self.query(ROW_JSON_SQL, &[&from_excl, &to_incl], None, |r| {
            let row: String = r.get(0)?;
            acc = sha256_hex(&format!("{acc}|{row}"));
            Ok(())
        })?;
        Ok(acc)
    }

    fn read_head_fast(&self) -> Result<FastHead, StoreError> {
        let q = self.query(HEAD_SQL, &[], None, |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                r.get(2)?,
            ))
        })?;
        let (first_fact_id, seq, last_fact_id) = q.into_iter().next().unwrap_or_default();
        let last_seq = u64::try_from(seq).map_err(|e| StoreError::Backend {
            message: format!("bad seq {seq}: {e}"),
        })?;
        let st = self.0.db.file_stamps();
        let fid = st.as_ref().map(|s| s.0.clone());
        let trail_stamp = st.filter(|_| seq > 0).map(|(_, m)| sha256_hex(&m));
        let h = ActiveProjectionHead {
            first_fact_id,
            last_seq,
            last_fact_id,
            anchor_hash: None,
            trail_stamp,
        };
        Ok((h, seq, fid))
    }

    fn check_same_seq(
        &self,
        mut cur: ActiveProjectionHead,
        (seq, fid): (i64, &str),
        h: &ProjectionHead,
    ) -> Result<DeltaResult, StoreError> {
        let f = h.first_fact_id.as_ref().map(FactId::as_str);
        let l = h.last_fact_id.as_ref().map(FactId::as_str);
        let t = h.trail_stamp.as_ref().map(Sha256Hex::as_str);
        if seq == 0
            || (cur.first_fact_id.as_deref() == f
                && cur.last_fact_id.as_deref() == l
                && t.is_some()
                && cur.trail_stamp.as_deref() == t)
        {
            return Ok((DeltaPlan::UpToDate, None));
        }
        if cur.first_fact_id.as_deref() != f || cur.last_fact_id.as_deref() != l || t.is_none() {
            return Ok((DeltaPlan::Rebuild, None));
        }
        let digest = self.fold_rows(fid, 0, seq)?;
        if h.anchor_hash.as_ref().map(Sha256Hex::as_str) != Some(digest.as_str()) {
            return Ok((DeltaPlan::Rebuild, None));
        }
        cur.anchor_hash = Some(digest);
        Ok((DeltaPlan::UpToDate, Some(cur)))
    }

    pub(super) fn load_delta(
        &self,
        head: &ProjectionHead,
        scope: &ProjectionScope,
        (known, open): (&BTreeSet<CaseId>, &BTreeSet<CaseId>),
        target: Option<&str>,
    ) -> Result<DeltaResult, StoreError> {
        let (mut cur, tip, Some(fid)) = self.read_head_fast()? else {
            return Ok((DeltaPlan::Rebuild, None));
        };
        if &self.scope(target)? != scope || cur.last_seq < head.last_seq {
            return Ok((DeltaPlan::Rebuild, None));
        }
        if cur.last_seq == head.last_seq {
            return self.check_same_seq(cur, (tip, &fid), head);
        }
        let seq = i64::try_from(head.last_seq).ok().filter(|&s| s > 0);
        let (Some(seq), Some(prev_h), Some(prev_st)) = (
            seq.filter(|_| !matches!(scope, ProjectionScope::ClosedSeat(_))),
            head.anchor_hash.as_ref().map(Sha256Hex::as_str),
            head.trail_stamp.as_ref().map(Sha256Hex::as_str),
        ) else {
            return Ok((DeltaPlan::Rebuild, None));
        };
        let at_id = self.str_set(AT_ID_SQL, &[&seq], None)?.pop_first();
        if cur.first_fact_id.as_deref() != head.first_fact_id.as_ref().map(FactId::as_str)
            || at_id.as_deref() != head.last_fact_id.as_ref().map(FactId::as_str)
            || (cur.trail_stamp.as_deref() != Some(prev_st)
                && self.fold_rows(&fid, 0, seq)? != prev_h)
        {
            return Ok((DeltaPlan::Rebuild, None));
        }
        let entries = self.entries("seq > ?1 ORDER BY seq ASC", &[&seq], None)?;
        let (mut seen, mut full, mut cand) = (
            known.iter().map(ToString::to_string).collect(),
            open.iter().map(ToString::to_string).collect(),
            BTreeSet::new(),
        );
        if !entries
            .iter()
            .all(|e| check_delta_entry(e, (&mut full, &mut seen), &mut cand))
            || !self.str_set(CASE_EXISTS_SQL, &[], Some(&cand))?.is_empty()
        {
            return Ok((DeltaPlan::Rebuild, None));
        }
        cur.anchor_hash = Some(self.fold_rows(prev_h, seq, tip)?);
        let (sh, rh) = collect_delta_hashes(&entries);
        Ok((
            DeltaPlan::Apply(ProjectionDeltaInputs {
                head: cur,
                spec_artifacts: self.spec_artifacts(sh, None)?,
                rules_artifacts: self.0.read_rules_artifacts_by_hashes(&rh)?,
                entries,
            }),
            None,
        ))
    }

    fn head_meta(&self) -> Result<HeadMeta, StoreError> {
        let (mut head, seq, fid) = self.read_head_fast()?;
        if seq > 0 {
            head.anchor_hash = Some(self.fold_rows(fid.as_deref().unwrap_or(""), 0, seq)?);
        }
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
        let mut ct = None;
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
            } else if get("kind") == Some("all") {
                bound.extend(self.str_set("SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY case_id ASC LIMIT 1", &[], None)?);
            } else if get("kind") == Some("field")
                && let (Some(f), Some(v)) = (get("field"), get("value"))
            {
                let mut ids = self.str_set("SELECT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, ?1) = ?2 ORDER BY case_id ASC LIMIT 1", &[&format!("$.data.\"{f}\""), &v], None)?;
                ids.extend(self.str_set("SELECT case_id FROM facts WHERE kind = 'case-data-recorded' AND json_extract(payload, '$.field') = ?1 AND json_extract(payload, '$.value') = ?2 ORDER BY case_id ASC LIMIT 1", &[&f, &v], None)?);
                bound.extend(ids.into_iter().take(1));
            }
        }
        Ok(ct)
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
        if let (Some(s), Some((role, c))) = (target, ct)
            && seats.iter().any(|e| e.kind == "seat-closed")
            && !self.str_set("SELECT case_id FROM facts WHERE case_id = ?1 AND kind IN ('case-closed', 'case-cancelled') LIMIT 1", &[&c], None)?.is_empty()
            && self.str_set("SELECT cases_hash FROM spec_artifacts WHERE json_extract(canonical_json, ?1) = 'all' LIMIT 1", &[&format!("$.roles.\"{role}\".view")], None)?.is_empty()
        {
            let full = self.str_set(UNREAD_SEAT, &[&s], None)?;
            let mut sum = (!full.contains(&c)).then_some(c).into_iter().collect();
            self.walk_parents(full.union(&sum).cloned().collect(), &full, &mut sum)?;
            return Ok((seats, full, sum));
        }
        if target.is_some() {
            let active = self.entries(ACTIVE_SEATS, &[], None)?;
            self.scan_seats(&active, None, &mut bound)?;
            seats.extend(active);
        }
        let acks = self.str_set(ACK_KINDS, &[], None)?;
        let mut full = self.str_set(OPEN_SQL, &[], None)?;
        full.extend(self.str_set(UNREAD_SQL, &[], None)?);
        full.extend(self.str_set(ACK_SQL, &[], Some(&acks))?);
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
        map: impl FnMut(&Row<'_>) -> Result<T, SqlErr>,
    ) -> Result<Vec<T>, StoreError> {
        let (q, refs);
        let (sql, params) = match in_set {
            Some(s) if s.is_empty() => return Ok(Vec::new()),
            Some(s) => {
                refs = s.iter().map(|x| -> &dyn ToSql { x }).collect::<Vec<_>>();
                q = sql.replace("{}", &vec!["?"; s.len()].join(", "));
                (q.as_str(), refs.as_slice())
            }
            None => (sql, p),
        };
        self.0
            .db
            .query_rows(sql, params, map)
            .map_err(|e| map_files_err(&e))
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
        decode_raw_rows(self.query(&sql, p, set, map_raw_entry_row)?)
    }
}

fn collect_delta_hashes(entries: &[StoredEntry]) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut specs, mut rules, def) = (BTreeSet::new(), BTreeSet::new(), RulesSpec::default());
    for e in entries {
        specs.insert(e.spec_version.clone());
        let get = |k| e.payload.as_object().and_then(|o| o.get(k)?.as_str());
        if e.kind == "case-moved" {
            specs.extend(get("to").map(str::to_owned));
        } else if e.kind == "rules-adopted"
            && let Some(r) = get("rules").filter(|r| *r != def.hash().as_str())
        {
            rules.insert(r.to_owned());
        }
    }
    (specs, rules)
}

fn check_delta_entry(
    e: &StoredEntry,
    (full, seen): (&mut BTreeSet<String>, &mut BTreeSet<String>),
    cand: &mut BTreeSet<String>,
) -> bool {
    if e.kind == "case-opened" {
        full.extend(e.case_id.iter().cloned());
        seen.extend(e.case_id.iter().cloned());
        scan_ids(&e.payload, seen, cand);
        return true;
    }
    if e.case_id.as_ref().is_some_and(|c| !full.contains(c)) {
        return false;
    }
    if matches!(
        e.kind.as_str(),
        "case-wait-recorded" | "case-data-recorded" | "case-moved"
    ) {
        scan_ids(&e.payload, seen, cand);
    }
    if e.kind == "seat-bound" {
        let b = e
            .payload
            .as_object()
            .and_then(|o| o.get("binding")?.as_object());
        let get = |k| b.and_then(|m| m.get(k)?.as_str());
        return matches!(get("kind"), Some("case" | "ancestor"))
            && get("case_id").is_some_and(|c| full.contains(c));
    }
    true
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
