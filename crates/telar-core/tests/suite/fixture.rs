#![cfg(test)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]

use telar_core::trail::{MemoryTrailStore, StoredEntry, StoredSpecArtifact};

pub(super) fn fixture_store(raw: &str) -> MemoryTrailStore {
    use serde_json::Value;
    use telar_core::protocol::{JsonInteger, parse_exact_json};
    use telar_core::trail::StoredProvenance;
    let v: Value = serde_json::from_str(raw).unwrap();
    let text = |e: &Value, k: &str| e[k].as_str().unwrap().to_owned();
    let int = |n: &Value| {
        let exact = parse_exact_json(&n.to_string()).unwrap();
        JsonInteger::from_exact(&exact).unwrap().as_i64()
    };
    let artifact = |a: &Value| StoredSpecArtifact {
        cases_hash: text(a, "cases_hash"),
        canonical_json: text(a, "canonical_json"),
        stored_at_ms: int(&a["stored_at_ms"]),
    };
    let entry = |e: &Value| StoredEntry {
        seq: u64::try_from(int(&e["seq"])).ok(),
        batch_id: text(e, "batch_id"),
        id: text(e, "id"),
        at_ms: int(&e["at_ms"]),
        spec_version: text(e, "spec_version"),
        case_id: e["case_id"].as_str().map(str::to_owned),
        provenance: StoredProvenance {
            source: text(&e["provenance"], "source"),
            r#ref: e["provenance"]["ref"].as_str().map(str::to_owned),
            method: text(&e["provenance"], "method"),
        },
        kind: text(e, "kind"),
        payload: parse_exact_json(&e["payload"].to_string()).unwrap(),
    };
    let list = |key: &str| v[key].as_array().unwrap().clone();
    MemoryTrailStore::from_parts(
        list("artifacts").iter().map(artifact).collect(),
        list("entries").iter().map(entry).collect(),
    )
}
