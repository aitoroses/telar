use super::{
    Entry, Seq, StoreError, StoredEntry, StoredRulesArtifact, StoredSpecArtifact, TrailStore,
};
use crate::protocol::{CasesHash, RulesSpec, sha256_hex};
use crate::world::TimestampMs;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone)]
pub struct MemoryTrailStore {
    artifacts: BTreeMap<String, StoredSpecArtifact>,
    rules: BTreeMap<String, StoredRulesArtifact>,
    entries: Vec<StoredEntry>,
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
            artifacts,
            rules: BTreeMap::new(),
            entries,
        }
    }

    #[must_use]
    pub fn with_rules_artifacts(mut self, rules: Vec<StoredRulesArtifact>) -> Self {
        self.rules = rules
            .into_iter()
            .map(|r| (r.rules_hash.clone(), r))
            .collect();
        self
    }

    #[must_use]
    pub fn entries(&self) -> &[StoredEntry] {
        &self.entries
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
        self.artifacts
            .entry(hash.clone())
            .or_insert_with(|| StoredSpecArtifact {
                cases_hash: hash,
                canonical_json: canonical_cases_json.to_owned(),
                stored_at_ms: stored_at.as_i64(),
            });
        Ok(())
    }

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        Ok(self.artifacts.values().cloned().collect())
    }

    fn put_rules_artifact(
        &mut self,
        rules: &RulesSpec,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError> {
        let hash = rules.hash().as_str().to_owned();
        self.rules
            .entry(hash.clone())
            .or_insert_with(|| StoredRulesArtifact {
                rules_hash: hash,
                canonical_json: rules.canonical_json().to_owned(),
                stored_at_ms: stored_at.as_i64(),
            });
        Ok(())
    }

    fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError> {
        Ok(self.rules.values().cloned().collect())
    }

    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
        let mut ids: BTreeSet<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
        if let Some(dup) = entries.iter().find(|e| !ids.insert(e.id().as_str())) {
            return Err(StoreError::Constraint {
                message: format!("UNIQUE constraint failed: fact id {}", dup.id()),
            });
        }
        let mut last = self.entries.iter().filter_map(|e| e.seq).max().unwrap_or(0);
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
            stored.push(row);
            seqs.push(seq);
        }
        self.entries.extend(stored);
        Ok(seqs)
    }

    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
        Ok(self.entries.clone())
    }

    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
        let after = after.as_u64();
        let later = self
            .entries
            .iter()
            .filter(|e| e.seq.is_some_and(|s| s > after));
        Ok(later.cloned().collect())
    }
}
