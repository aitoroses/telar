use super::{
    Entry, Seq, StoreError, StoredEntry, StoredRulesArtifact, StoredSpecArtifact, TrailHeadMeta,
    TrailStore,
};
use crate::protocol::{CasesHash, RulesSpec, sha256_hex};
use crate::world::TimestampMs;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Default)]
struct History {
    rows: Vec<Arc<StoredEntry>>,
    contiguous: OnceLock<Vec<StoredEntry>>,
}

impl History {
    const fn new(rows: Vec<Arc<StoredEntry>>) -> Self {
        Self {
            rows,
            contiguous: OnceLock::new(),
        }
    }

    fn extend(&mut self, stored: Vec<Arc<StoredEntry>>) {
        self.contiguous.take();
        self.rows.extend(stored);
    }
}

impl Clone for History {
    fn clone(&self) -> Self {
        Self::new(self.rows.clone())
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemoryTrailStore {
    artifacts: Arc<BTreeMap<String, StoredSpecArtifact>>,
    rules: Arc<BTreeMap<String, StoredRulesArtifact>>,
    history: Arc<History>,
}

impl MemoryTrailStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_parts(artifacts: Vec<StoredSpecArtifact>, entries: Vec<StoredEntry>) -> Self {
        let artifacts = artifacts
            .into_iter()
            .map(|a| (a.cases_hash.clone(), a))
            .collect();
        Self {
            artifacts: Arc::new(artifacts),
            rules: Arc::new(BTreeMap::new()),
            history: Arc::new(History::new(entries.into_iter().map(Arc::new).collect())),
        }
    }

    #[must_use]
    pub fn with_rules_artifacts(mut self, rules: Vec<StoredRulesArtifact>) -> Self {
        self.rules = Arc::new(
            rules
                .into_iter()
                .map(|r| (r.rules_hash.clone(), r))
                .collect(),
        );
        self
    }

    #[must_use]
    pub fn prefix(&self, len: usize) -> Option<Self> {
        let rows = self.history.rows.get(..len)?;
        Some(Self {
            history: Arc::new(History::new(rows.to_vec())),
            ..self.clone()
        })
    }

    #[must_use]
    pub fn entries(&self) -> &[StoredEntry] {
        self.history
            .contiguous
            .get_or_init(|| self.iter_entries().cloned().collect())
    }

    pub fn iter_entries(&self) -> impl ExactSizeIterator<Item = &StoredEntry> {
        self.history.rows.iter().map(AsRef::as_ref)
    }
}

impl TrailStore for MemoryTrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError> {
        let actual_hash = sha256_hex(canonical_cases_json);
        if actual_hash != cases_hash.as_str() {
            return Err(StoreError::Constraint {
                message: format!(
                    "spec artifact hash mismatch: expected {}, actual {actual_hash}",
                    cases_hash.as_str()
                ),
            });
        }
        let hash = cases_hash.as_str().to_owned();
        if !self.artifacts.contains_key(&hash) {
            Arc::make_mut(&mut self.artifacts).insert(
                hash.clone(),
                StoredSpecArtifact {
                    cases_hash: hash,
                    canonical_json: canonical_cases_json.to_owned(),
                    stored_at_ms: stored_at.as_i64(),
                },
            );
        }
        Ok(())
    }

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        Ok(self.artifacts.values().cloned().collect())
    }

    fn put_rules_artifact(&mut self, rules: &RulesSpec, at: TimestampMs) -> Result<(), StoreError> {
        let hash = rules.hash().as_str().to_owned();
        if !self.rules.contains_key(&hash) {
            Arc::make_mut(&mut self.rules).insert(
                hash.clone(),
                StoredRulesArtifact {
                    rules_hash: hash,
                    canonical_json: rules.canonical_json().to_owned(),
                    stored_at_ms: at.as_i64(),
                },
            );
        }
        Ok(())
    }

    fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError> {
        Ok(self.rules.values().cloned().collect())
    }

    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut available: BTreeSet<_> = entries.iter().map(|e| e.id().as_str()).collect();
        let mut last = 0;
        for row in self.iter_entries() {
            available.remove(row.id.as_str());
            last = last.max(row.seq.unwrap_or(0));
        }
        if let Some(dup) = entries.iter().find(|e| !available.remove(e.id().as_str())) {
            return Err(StoreError::Constraint {
                message: format!("UNIQUE constraint failed: fact id {}", dup.id()),
            });
        }
        let mut stored = Vec::with_capacity(entries.len());
        let mut seqs = Vec::with_capacity(entries.len());
        for entry in entries {
            let next = last.checked_add(1).and_then(Seq::new);
            let seq = next.ok_or_else(|| StoreError::Backend {
                message: format!("seq after {last} exceeds safe integer range"),
            })?;
            last = seq.as_u64();
            let mut row = entry.to_stored();
            row.seq = Some(seq.as_u64());
            stored.push(Arc::new(row));
            seqs.push(seq);
        }
        if !stored.is_empty() {
            Arc::make_mut(&mut self.history).extend(stored);
        }
        Ok(seqs)
    }

    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
        Ok(self.iter_entries().cloned().collect())
    }

    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
        let after = after.as_u64();
        let later = self
            .iter_entries()
            .filter(|e| e.seq.is_some_and(|s| s > after));
        Ok(later.cloned().collect())
    }

    fn head_meta(&self) -> Result<Option<TrailHeadMeta>, StoreError> {
        let by_seq = || self.iter_entries().filter_map(|e| e.seq.map(|s| (s, e)));
        let (Some((_, first)), Some((_, last))) = (
            by_seq().min_by_key(|(s, _)| *s),
            by_seq().max_by_key(|(s, _)| *s),
        ) else {
            return Ok(None);
        };
        TrailHeadMeta::from_boundary(first, last).map(Some)
    }

    fn fact_digest_at(&self, seq: Seq) -> Result<Option<String>, StoreError> {
        Ok(self
            .iter_entries()
            .find(|e| e.seq == Some(seq.as_u64()))
            .map(StoredEntry::row_digest))
    }
}
