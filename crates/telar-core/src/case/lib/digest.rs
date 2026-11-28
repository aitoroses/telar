use super::effects::PendingEffect;
use crate::protocol::{
    CanonicalError, CaseId, DataMap, ExactJson, ManagedFieldSource, ProtocolSpec, RecordMode,
    canonicalize_json, sha256_hex,
};

pub(super) fn digest_of(source: &ExactJson) -> Result<ExactJson, CanonicalError> {
    canonicalize_json(&source.to_value()).map(|jcs| ExactJson::String(sha256_hex(&jcs)))
}

pub(super) fn digest_fields(proto: &ProtocolSpec) -> impl Iterator<Item = (&str, &str)> {
    proto
        .engine_managed_fields
        .iter()
        .filter_map(|(field, policy)| match &policy.source {
            ManagedFieldSource::DigestOf(source) => Some((field.as_str(), source.as_str())),
            ManagedFieldSource::Unsourced
            | ManagedFieldSource::Default(_)
            | ManagedFieldSource::ByField { .. }
            | ManagedFieldSource::FromPredecessor(_) => None,
        })
}

pub(super) fn expected_digest(
    data: &DataMap,
    source: &str,
) -> Result<Option<ExactJson>, CanonicalError> {
    data.get(source).map(digest_of).transpose()
}

pub(super) fn fill_digests(proto: &ProtocolSpec, data: &mut DataMap) -> Result<(), CanonicalError> {
    for (field, source) in digest_fields(proto) {
        if let Some(digest) = expected_digest(data, source)? {
            data.insert(field.to_owned(), digest);
        }
    }
    Ok(())
}

pub(super) fn digest_effects(
    proto: &ProtocolSpec,
    (case_id, written): (&CaseId, &str),
    data: &DataMap,
) -> Result<Vec<PendingEffect>, CanonicalError> {
    let mut out = Vec::new();
    for (field, source) in digest_fields(proto).filter(|(_, source)| *source == written) {
        if let Some(value) = expected_digest(data, source)? {
            out.push(PendingEffect::RecordData {
                case_id: case_id.clone(),
                field: field.to_owned(),
                mode: RecordMode::Set,
                value,
            });
        }
    }
    Ok(out)
}
