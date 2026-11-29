use telar_core::protocol::CasesHash;
use telar_core::trail::{Entry, Seq, StoreError, StoredEntry, StoredSpecArtifact, TrailStore};
use telar_core::world::TimestampMs;

#[derive(Debug, Default, Clone)]
struct TestStore {
    artifacts: Vec<StoredSpecArtifact>,
    entries: Vec<StoredEntry>,
}

impl TrailStore for TestStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError> {
        self.artifacts.push(StoredSpecArtifact {
            cases_hash: cases_hash.as_str().to_owned(),
            canonical_json: canonical_cases_json.to_owned(),
            stored_at_ms: stored_at.as_i64(),
        });
        Ok(())
    }
    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
        Ok(self.artifacts.clone())
    }
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            let seq = u64::try_from(self.entries.len()).map_or(0, |n| n.saturating_add(1));
            let mut s = e.to_stored();
            s.seq = Some(seq);
            self.entries.push(s);
            out.push(Seq::new(seq).unwrap());
        }
        Ok(out)
    }
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
        Ok(self.entries.clone())
    }
    fn read_since(&self, _: Seq) -> Result<Vec<StoredEntry>, StoreError> {
        Ok(Vec::new())
    }
}
