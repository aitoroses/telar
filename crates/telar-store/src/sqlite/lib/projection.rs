use super::{
    FACT_COLUMNS, SqliteTrailStore, decode_raw_rows, map_artifact_row, map_files_err,
    map_raw_entry_row,
};
use rusqlite::{Error as SqlErr, Row, ToSql};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::ActiveProjectionInputs;
use telar_core::protocol::{CaseId, ExactJson, RulesSpec};
use telar_core::trail::{StoreError, StoredEntry, TrailStore};

type MetaScan = (Vec<StoredEntry>, bool);
type TargetCase = Option<(String, String)>;
type SeatScan = (Vec<StoredEntry>, BTreeSet<String>, TargetCase);
type CaseScan = (BTreeSet<String>, BTreeSet<String>);

const OPEN_SQL: &str = "SELECT case_id FROM facts WHERE kind = 'case-opened' EXCEPT SELECT case_id FROM facts WHERE kind IN ('case-closed', 'case-cancelled')";
const UNREAD_SQL: &str = "SELECT DISTINCT d.case_id FROM facts d WHERE d.kind = 'message-delivered' AND d.case_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM facts r WHERE r.kind = 'message-read' AND r.case_id = d.case_id AND json_extract(r.payload, '$.message') = json_extract(d.payload, '$.message') AND json_extract(r.payload, '$.seat_id') = json_extract(d.payload, '$.seat_id'))";
const UNREAD_SEAT: &str = "SELECT DISTINCT d.case_id FROM facts d WHERE d.kind = 'message-delivered' AND d.case_id IS NOT NULL AND json_extract(d.payload, '$.seat_id') = ?1 AND NOT EXISTS (SELECT 1 FROM facts r WHERE r.kind = 'message-read' AND r.case_id = d.case_id AND json_extract(r.payload, '$.message') = json_extract(d.payload, '$.message') AND json_extract(r.payload, '$.seat_id') = ?1)";
const ACK_KINDS: &str = "SELECT j.key FROM spec_artifacts, json_each(canonical_json, '$.messages') j WHERE cases_hash = ?1 AND json_extract(j.value, '$.ack.kind') = 'answer' UNION SELECT a.key FROM spec_artifacts, json_each(canonical_json, '$.protocols') p, json_each(COALESCE(json_extract(p.value, '$.acks'), '{}')) a WHERE cases_hash = ?1 AND json_extract(a.value, '$.kind') = 'answer'";
const ACK_SQL: &str = "SELECT DISTINCT m.case_id FROM facts m WHERE m.kind = 'message-recorded' AND m.case_id IS NOT NULL AND json_extract(m.payload, '$.message_kind') IN ({}) AND NOT EXISTS (SELECT 1 FROM facts a WHERE a.kind = 'message-acked' AND a.case_id = m.case_id AND json_extract(a.payload, '$.message') = m.id)";
const ACTIVE_SEATS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE kind = 'seat-bound' GROUP BY json_extract(payload, '$.seat_id')) AND json_extract(payload, '$.seat_id') NOT IN (SELECT json_extract(payload, '$.seat_id') FROM facts WHERE kind = 'seat-closed') ORDER BY seq ASC";
const PARENT_SQL: &str = "SELECT DISTINCT json_extract(payload, '$.parent') FROM facts WHERE kind = 'case-opened' AND case_id IN ({})";
const KIDS_SQL: &str = "SELECT DISTINCT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, '$.parent') IN ({})";
const SUMMARY_WHERE: &str = "case_id IN ({}) AND kind IN ('case-opened', 'case-data-recorded', 'case-moved', 'case-closed', 'case-cancelled') ORDER BY seq ASC";
const LAST_STEPS: &str = "seq IN (SELECT MAX(seq) FROM facts WHERE kind = 'step-taken' AND case_id IN ({}) GROUP BY case_id)";
const SPEC_SQL: &str = "SELECT cases_hash, canonical_json, stored_at_ms FROM spec_artifacts WHERE cases_hash IN ({}) ORDER BY cases_hash ASC";

pub(super) fn read_active_projection(
    store: &SqliteTrailStore,
    target_seat: Option<&str>,
) -> Result<ActiveProjectionInputs, StoreError> {
    let r = Reader(store);
    let (mut entries, needs_rules) = r.meta()?;
    let (mut seats, bound, case_target) = r.seats(target_seat)?;
    let (full, mut sum) = r.discover(&entries, target_seat, &mut seats, (&bound, case_target))?;
    let cases = r.in_entries("case_id IN ({}) ORDER BY seq ASC", &full)?;
    for e in &cases {
        if matches!(
            e.kind.as_str(),
            "case-wait-recorded" | "case-data-recorded" | "case-opened" | "case-moved"
        ) {
            scan_ids(&e.payload, &full, &mut sum);
        }
    }
    let sum_entries = r.in_entries(SUMMARY_WHERE, &sum)?;
    let canc: BTreeSet<String> = sum_entries
        .iter()
        .filter(|e| e.kind == "case-cancelled")
        .filter_map(|e| e.case_id.clone())
        .collect();
    let chain = seats
        .into_iter()
        .chain(cases)
        .chain(sum_entries)
        .chain(r.in_entries(LAST_STEPS, &canc)?);
    entries.extend(chain);
    entries.sort_by_key(|e| e.seq.unwrap_or(0));
    let spec_artifacts = r.query_in(SPEC_SQL, &r.spec_hashes(&entries)?, map_artifact_row)?;
    let rules_artifacts = if needs_rules {
        store.read_rules_artifacts()?
    } else {
        Vec::new()
    };
    Ok(ActiveProjectionInputs {
        entries,
        spec_artifacts,
        rules_artifacts,
    })
}

struct Reader<'a>(&'a SqliteTrailStore);

impl Reader<'_> {
    fn meta(&self) -> Result<MetaScan, StoreError> {
        let mut out = self.entries("kind = 'role-availability-changed' ORDER BY seq ASC", &[])?;
        out.extend(self.entries("kind = 'spec-adopted' ORDER BY seq DESC LIMIT 1", &[])?);
        let last = self
            .entries("kind = 'rules-adopted' ORDER BY seq DESC LIMIT 1", &[])?
            .into_iter()
            .next();
        let def = RulesSpec::default();
        let needs = last.as_ref().is_some_and(|e| {
            e.payload.as_object().and_then(|o| o.get("rules")?.as_str())
                != Some(def.hash().as_str())
        });
        out.extend(last);
        Ok((out, needs))
    }

    fn seats(&self, target: Option<&str>) -> Result<SeatScan, StoreError> {
        let out = match target {
            Some(s) => [
                self.entries("kind = 'seat-bound' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1", &[&s])?,
                self.entries("kind = 'seat-closed' AND json_extract(payload, '$.seat_id') = ?1 ORDER BY seq DESC LIMIT 1", &[&s])?,
            ].concat(),
            None => self.entries(ACTIVE_SEATS, &[])?,
        };
        let (mut bound, mut case_target) = (BTreeSet::new(), None);
        for ent in out.iter().filter(|e| e.kind == "seat-bound") {
            let Some(obj) = ent.payload.as_object() else {
                continue;
            };
            let Some(b) = obj.get("binding").and_then(ExactJson::as_object) else {
                continue;
            };
            if let Some(cid) = b.get("case_id").and_then(ExactJson::as_str) {
                bound.insert(cid.to_owned());
                let role = target.and_then(|_| obj.get("role")?.as_str());
                case_target = role.map(|r| (r.to_owned(), cid.to_owned())).or(case_target);
            } else if target.is_some() {
                bound.extend(self.fallback_cases(b)?);
            }
        }
        Ok((out, bound, case_target))
    }

    fn fallback_cases(
        &self,
        b: &BTreeMap<String, ExactJson>,
    ) -> Result<BTreeSet<String>, StoreError> {
        let get = |k| b.get(k).and_then(ExactJson::as_str);
        if get("kind") == Some("all") {
            return self.str_set(
                "SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY case_id ASC LIMIT 1",
                &[],
            );
        }
        if get("kind") == Some("field")
            && let (Some(f), Some(v)) = (get("field"), get("value"))
        {
            let mut ids = self.str_set("SELECT case_id FROM facts WHERE kind = 'case-opened' AND json_extract(payload, ?1) = ?2 ORDER BY case_id ASC LIMIT 1", &[&format!("$.data.\"{f}\""), &v])?;
            ids.extend(self.str_set("SELECT case_id FROM facts WHERE kind = 'case-data-recorded' AND json_extract(payload, '$.field') = ?1 AND json_extract(payload, '$.value') = ?2 ORDER BY case_id ASC LIMIT 1", &[&f, &v])?);
            return Ok(ids.into_iter().take(1).collect());
        }
        Ok(BTreeSet::new())
    }

    fn walk_parents(
        &self,
        mut front: BTreeSet<String>,
        full: &BTreeSet<String>,
        dest: &mut BTreeSet<String>,
    ) -> Result<(), StoreError> {
        while !front.is_empty() {
            front = self
                .in_str(PARENT_SQL, &front)?
                .into_iter()
                .filter(|p| !full.contains(p) && dest.insert(p.clone()))
                .collect();
        }
        Ok(())
    }

    fn discover(
        &self,
        meta: &[StoredEntry],
        target: Option<&str>,
        seats: &mut Vec<StoredEntry>,
        (bound, case_target): (&BTreeSet<String>, TargetCase),
    ) -> Result<CaseScan, StoreError> {
        let adopted = meta
            .iter()
            .rev()
            .find(|e| e.kind == "spec-adopted")
            .map(|e| e.spec_version.as_str());
        if let (Some(s), Some((role, c))) = (target, case_target)
            && seats.iter().any(|e| e.kind == "seat-closed")
            && !self
                .str_set("SELECT case_id FROM facts WHERE case_id = ?1 AND kind IN ('case-closed', 'case-cancelled') LIMIT 1", &[&c])?
                .is_empty()
            && !adopted.is_some_and(|h| {
                self.str_set("SELECT json_extract(canonical_json, ?1) FROM spec_artifacts WHERE cases_hash = ?2", &[&format!("$.roles.\"{role}\".view"), &h])
                    .is_ok_and(|v| v.contains("all"))
            })
        {
            let full = self.str_set(UNREAD_SEAT, &[&s])?;
            let mut sum = (!full.contains(&c)).then_some(c).into_iter().collect();
            self.walk_parents(full.union(&sum).cloned().collect(), &full, &mut sum)?;
            return Ok((full, sum));
        }
        if target.is_some() {
            seats.extend(self.entries(ACTIVE_SEATS, &[])?);
        }
        let acks = match adopted {
            Some(h) => self.str_set(ACK_KINDS, &[&h])?,
            None => BTreeSet::new(),
        };
        let mut full = self.str_set(OPEN_SQL, &[])?;
        full.extend(self.str_set(UNREAD_SQL, &[])?);
        full.extend(self.in_str(ACK_SQL, &acks)?);
        full.extend(bound.iter().cloned());
        self.walk_parents(full.clone(), &BTreeSet::new(), &mut full)?;
        let kids = self
            .in_str(KIDS_SQL, &full)?
            .into_iter()
            .filter(|c| !full.contains(c))
            .collect();
        Ok((full, kids))
    }

    fn spec_hashes(&self, entries: &[StoredEntry]) -> Result<BTreeSet<String>, StoreError> {
        let mut out = self.str_set(
            "SELECT cases_hash FROM spec_artifacts ORDER BY cases_hash ASC LIMIT 1",
            &[],
        )?;
        let mut by_case: BTreeMap<&str, &str> = BTreeMap::new();
        for e in entries {
            let sv = match (e.kind.as_str(), e.case_id.as_deref()) {
                ("spec-adopted", _) => {
                    out.insert(e.spec_version.clone());
                    continue;
                }
                ("case-opened", Some(c)) => Some((c, e.spec_version.as_str())),
                ("case-moved", Some(c)) => e
                    .payload
                    .as_object()
                    .and_then(|o| Some((c, o.get("to")?.as_str()?))),
                _ => None,
            };
            if let Some((c, h)) = sv {
                by_case.insert(c, h);
            }
        }
        out.extend(by_case.into_values().map(str::to_owned));
        Ok(out)
    }

    fn query_in<T>(
        &self,
        sql: &str,
        set: &BTreeSet<String>,
        map: impl FnMut(&Row<'_>) -> Result<T, SqlErr>,
    ) -> Result<Vec<T>, StoreError> {
        if set.is_empty() {
            return Ok(Vec::new());
        }
        let refs: Vec<&dyn ToSql> = set.iter().map(|s| -> &dyn ToSql { s }).collect();
        let q = sql.replace("{}", &vec!["?"; set.len()].join(", "));
        self.0
            .db
            .query_rows(&q, &refs, map)
            .map_err(|e| map_files_err(&e))
    }

    fn str_set(&self, sql: &str, p: &[&dyn ToSql]) -> Result<BTreeSet<String>, StoreError> {
        let rows = self
            .0
            .db
            .query_rows(sql, p, |r| r.get::<_, Option<String>>(0))
            .map_err(|e| map_files_err(&e))?;
        Ok(rows.into_iter().flatten().collect())
    }

    fn entries(&self, clause: &str, p: &[&dyn ToSql]) -> Result<Vec<StoredEntry>, StoreError> {
        let sql = format!("SELECT {FACT_COLUMNS} FROM facts WHERE {clause}");
        decode_raw_rows(
            self.0
                .db
                .query_rows(&sql, p, map_raw_entry_row)
                .map_err(|e| map_files_err(&e))?,
        )
    }

    fn in_str(&self, tpl: &str, set: &BTreeSet<String>) -> Result<BTreeSet<String>, StoreError> {
        Ok(self
            .query_in(tpl, set, |r| r.get::<_, Option<String>>(0))?
            .into_iter()
            .flatten()
            .collect())
    }

    fn in_entries(
        &self,
        clause: &str,
        set: &BTreeSet<String>,
    ) -> Result<Vec<StoredEntry>, StoreError> {
        decode_raw_rows(self.query_in(
            &format!("SELECT {FACT_COLUMNS} FROM facts WHERE {clause}"),
            set,
            map_raw_entry_row,
        )?)
    }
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
