use super::adoption::AdoptedVersion;
use super::engine::{Engine, ForkArtifacts};
use super::engine_errors::EngineError;
use super::engine_stager::pair_send_gate;
use super::replay::load_replay_artifacts_with;
use super::{CaseTable, WorldReducer};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, DataMap, ExactJson, JsonInteger, NamespacedName,
    NonEmptyString, RulesHash, ValidatorRegistry, parse_exact_json, sha256_hex,
};
use crate::trail::{
    BatchId, ExtensionObservation, ExtensionOutcome, ExtensionPoint, InputDigest, Seq, SourceEvent,
    StepIndex, TrailHeadMeta, TrailStore, WaitTarget,
};
use crate::world::{CheckEvaluator, Clock, GateError, SendGate, TimestampMs};
use core::cell::RefCell;
use core::fmt::Display;
use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

pub const CHECKPOINT_FORMAT_VERSION: u32 = 2;

pub(super) type OpenedFromCheckpoint<S, C> = (Engine<S, C>, u64);
type RestoredReducer = (WorldReducer, CasesSpec, BTreeSet<BatchId>);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineCheckpoint {
    format_version: u32,
    body_digest: String,
    body: CheckpointBody,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointBody {
    first_fact_digest: String,
    last_seq: u64,
    last_fact_digest: String,
    last_at_ms: i64,
    active_cases_hash: CasesHash,
    artifact_hashes: Vec<CasesHash>,
    rules_hashes: Vec<RulesHash>,
    current_rules_hash: RulesHash,
    table: CaseTable,
    extension_observations: Vec<ExtObsDto>,
    adoption: Option<AdoptedVersion>,
    counters: [u64; 5],
    seen_batches: Vec<String>,
}

impl EngineCheckpoint {
    #[must_use]
    pub const fn format_version(&self) -> u32 {
        self.format_version
    }
    #[must_use]
    pub fn body_digest(&self) -> &str {
        &self.body_digest
    }
    #[must_use]
    pub fn first_fact_digest(&self) -> &str {
        &self.body.first_fact_digest
    }
    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.body.last_seq
    }
    #[must_use]
    pub fn last_fact_digest(&self) -> &str {
        &self.body.last_fact_digest
    }
    #[must_use]
    pub const fn last_at_ms(&self) -> i64 {
        self.body.last_at_ms
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExtObsDto(u64, String, String, ExtOutcomeDto);

#[derive(Debug, Clone, Serialize, Deserialize)]
enum ExtOutcomeDto {
    Answer(#[serde(with = "exact_data")] DataMap),
    Error(String, String),
}

pub(super) fn positive_visit<'de, D: Deserializer<'de>>(d: D) -> Result<JsonInteger, D::Error> {
    let visit = JsonInteger::deserialize(d)?;
    visit
        .is_positive()
        .then_some(visit)
        .ok_or_else(|| D::Error::custom("snapshot.visit must be positive"))
}

pub(super) mod exact_data {
    use super::{
        DataMap, DeError, Deserialize, Deserializer, ExactJson, Serializer, parse_exact_json,
    };

    pub(in crate::case::lib) fn serialize<S: Serializer>(
        map: &DataMap,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.serialize_str(&ExactJson::Object(map.clone()).to_json_string())
    }

    pub(in crate::case::lib) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<DataMap, D::Error> {
        parse_exact_json(&String::deserialize(d)?)
            .map_err(D::Error::custom)?
            .as_object()
            .cloned()
            .ok_or_else(|| D::Error::custom("expected JSON object"))
    }
}

pub(super) mod entries_serde {
    use super::{BTreeMap, Deserialize, Deserializer, Serialize, Serializer};

    type DecodeResult<K, V, E> = Result<BTreeMap<K, V>, E>;

    pub(in crate::case::lib) fn serialize<S: Serializer, K: Serialize, V: Serialize>(
        map: &BTreeMap<K, V>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        map.iter().collect::<Vec<_>>().serialize(s)
    }

    pub(in crate::case::lib) fn deserialize<'de, D: Deserializer<'de>, K, V>(
        d: D,
    ) -> DecodeResult<K, V, D::Error>
    where
        K: Ord + Deserialize<'de>,
        V: Deserialize<'de>,
    {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

pub(super) mod wait_targets_serde {
    use super::{
        CaseId, CheckId, DataMap, Deserialize, Deserializer, Serialize, Serializer, WaitTarget,
        exact_data,
    };

    #[derive(Serialize, Deserialize)]
    enum Dto {
        Case(CaseId),
        Check(CheckId, #[serde(with = "exact_data")] DataMap),
    }

    pub(in crate::case::lib) fn serialize<S: Serializer>(
        targets: &[WaitTarget],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        targets
            .iter()
            .map(|t| match t {
                WaitTarget::Case { case_id } => Dto::Case(case_id.clone()),
                WaitTarget::Check { check, args } => Dto::Check(check.clone(), args.clone()),
            })
            .collect::<Vec<_>>()
            .serialize(s)
    }

    pub(in crate::case::lib) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<WaitTarget>, D::Error> {
        Ok(Vec::<Dto>::deserialize(d)?
            .into_iter()
            .map(|t| match t {
                Dto::Case(case_id) => WaitTarget::Case { case_id },
                Dto::Check(check, args) => WaitTarget::Check { check, args },
            })
            .collect())
    }
}

pub(super) mod source_event_serde {
    use super::{Deserialize, Deserializer, NonEmptyString, Serialize, Serializer, SourceEvent};

    pub(in crate::case::lib) fn serialize<S: Serializer>(
        ev: &SourceEvent,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        (&ev.instance, &ev.source, &ev.key, &ev.at).serialize(s)
    }

    pub(in crate::case::lib) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<SourceEvent, D::Error> {
        let [instance, source, key, at] = <[NonEmptyString; 4]>::deserialize(d)?;
        Ok(SourceEvent {
            instance,
            source,
            key,
            at,
        })
    }
}

fn invalid(reason: impl Into<String>) -> EngineError {
    EngineError::CheckpointInvalid {
        reason: reason.into(),
    }
}

fn map_err<T, E: Display>(res: Result<T, E>, label: &str) -> Result<T, EngineError> {
    res.map_err(|err| invalid(format!("invalid {label}: {err}")))
}

fn compute_body_digest(body: &CheckpointBody) -> Result<String, EngineError> {
    Ok(sha256_hex(&map_err(
        serde_json::to_string(body),
        "checkpoint body",
    )?))
}

pub(super) fn export_checkpoint<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
) -> Result<Option<EngineCheckpoint>, EngineError> {
    let Some(head) = (engine.last_seq > 0)
        .then(|| engine.store.head_meta())
        .transpose()?
        .flatten()
    else {
        return Ok(None);
    };
    let (last_fact_digest, last_at_ms) = resolve_export_tail(engine, &head)?;
    let r = &engine.reducer;
    let body = CheckpointBody {
        first_fact_digest: head.first_fact_digest,
        last_seq: engine.last_seq,
        last_fact_digest,
        last_at_ms,
        active_cases_hash: engine.cases.cases_hash().clone(),
        artifact_hashes: r.artifacts.keys().cloned().collect(),
        rules_hashes: r.rules.artifact_hashes(),
        current_rules_hash: r.rules.current().hash().clone(),
        table: r.table.clone(),
        extension_observations: r
            .extension_observations
            .values()
            .map(encode_ext_obs)
            .collect(),
        adoption: r.adoption.clone(),
        counters: [
            engine.next_case,
            engine.next_seat,
            engine.next_batch,
            engine.next_fact,
            engine.next_hook_step,
        ],
        seen_batches: engine
            .seen_batches
            .iter()
            .map(|b| b.as_str().to_owned())
            .collect(),
    };
    let body_digest = compute_body_digest(&body)?;
    Ok(Some(EngineCheckpoint {
        format_version: CHECKPOINT_FORMAT_VERSION,
        body_digest,
        body,
    }))
}

fn resolve_export_tail<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    head: &TrailHeadMeta,
) -> Result<(String, i64), EngineError> {
    let head_seq = head.last_seq.as_u64();
    if head_seq < engine.last_seq {
        return Err(invalid(format!(
            "store head seq {head_seq} < engine seq {}",
            engine.last_seq
        )));
    }
    if head_seq == engine.last_seq {
        return Ok((head.last_fact_digest.clone(), head.last_at_ms.as_i64()));
    }
    let seq = Seq::new(engine.last_seq).ok_or_else(|| invalid("invalid engine last_seq"))?;
    let digest = engine
        .store
        .fact_digest_at(seq)?
        .ok_or_else(|| invalid(format!("missing fact at seq {}", engine.last_seq)))?;
    let at_ms = engine
        .last_at
        .map_or(head.last_at_ms.as_i64(), TimestampMs::as_i64);
    Ok((digest, at_ms))
}

pub(super) type TryOpen<S, C> = Result<OpenedFromCheckpoint<S, C>, Box<(EngineError, S)>>;

pub(super) fn open_from_checkpoint<S: TrailStore, C: Clock>(
    store: S,
    clock: C,
    validators: ValidatorRegistry,
    (known_specs, checkpoint): (&[CasesSpec], &EngineCheckpoint),
    (evaluators, send_gate): (
        Box<dyn CheckEvaluator>,
        impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
    ),
) -> TryOpen<S, C> {
    let b = &checkpoint.body;
    let restored = validate_checkpoint(&store, checkpoint)
        .and_then(|head| restore_reducer(&store, known_specs, b).map(|r| (head, r)));
    let (head, (reducer, cases, seen_batches)) = match restored {
        Ok(ok) => ok,
        Err(err) => return Err(Box::new((err, store))),
    };
    let [next_case, next_seat, next_batch, next_fact, next_hook_step] = b.counters;
    let mut engine = Engine {
        cases,
        bindings: BTreeMap::new(),
        store,
        clock,
        validators,
        evaluators: RefCell::new(evaluators),
        send_gate: None,
        reducer,
        next_case,
        next_seat,
        next_batch,
        next_fact,
        next_hook_step,
        last_seq: b.last_seq,
        last_at: Some(TimestampMs::new(b.last_at_ms)),
        facts_replayed: 0,
        seen_batches,
        rehearsing: false,
        fork_artifacts: ForkArtifacts::LoadFromStore,
    };
    let mut gate_builder = Some(send_gate);
    if head.last_seq.as_u64() > b.last_seq
        && let Err(err) = engine.sync_from_store(known_specs, |hook| {
            gate_builder.take().map_or(Ok(None), |build| build(hook))
        })
    {
        return Err(Box::new((err, engine.store)));
    }
    if let Some(build) = gate_builder {
        let g = build(engine.cases.hooks().send.as_ref()).map_err(EngineError::Gate);
        match g.and_then(|g| pair_send_gate(&engine.cases, g)) {
            Ok(paired) => engine.send_gate = paired,
            Err(err) => return Err(Box::new((err, engine.store))),
        }
    }
    let delta = engine.facts_replayed;
    Ok((engine, delta))
}

fn validate_checkpoint<S: TrailStore>(
    store: &S,
    checkpoint: &EngineCheckpoint,
) -> Result<TrailHeadMeta, EngineError> {
    if checkpoint.format_version != CHECKPOINT_FORMAT_VERSION {
        return Err(invalid(format!(
            "unsupported checkpoint version {}",
            checkpoint.format_version
        )));
    }
    if compute_body_digest(&checkpoint.body)? != checkpoint.body_digest {
        return Err(invalid("checkpoint body digest mismatch"));
    }
    let b = &checkpoint.body;
    let seq = (b.last_seq > 0)
        .then(|| Seq::new(b.last_seq))
        .flatten()
        .ok_or_else(|| invalid("checkpoint last_seq must be >= 1"))?;
    let head = store
        .head_meta()?
        .ok_or_else(|| invalid("trail is empty"))?;
    if head.first_fact_digest != b.first_fact_digest {
        return Err(invalid("checkpoint first fact does not match trail"));
    }
    if head.last_seq.as_u64() < b.last_seq {
        return Err(invalid("trail head seq is behind checkpoint last_seq"));
    }
    let actual_tail = if head.last_seq == seq {
        Some(head.last_fact_digest.clone())
    } else {
        store.fact_digest_at(seq)?
    };
    if actual_tail.as_deref() != Some(b.last_fact_digest.as_str()) {
        return Err(invalid("checkpoint last fact does not match trail"));
    }
    Ok(head)
}

fn restore_reducer<S: TrailStore>(
    store: &S,
    known_specs: &[CasesSpec],
    body: &CheckpointBody,
) -> Result<RestoredReducer, EngineError> {
    let mut reducer = WorldReducer::new();
    load_replay_artifacts_with(store, &mut reducer, known_specs)?;
    let cases = verify_artifacts(&reducer, body)?;
    reducer
        .rules
        .set_current_hash(&body.current_rules_hash)
        .map_err(|err| invalid(err.to_string()))?;
    reducer.table = body.table.clone();
    reducer.extension_observations = decode_ext_observations(&body.extension_observations)?;
    reducer.adoption.clone_from(&body.adoption);
    let seen_batches = body
        .seen_batches
        .iter()
        .map(|raw| map_err(BatchId::new(raw), "seen_batch"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    Ok((reducer, cases, seen_batches))
}

fn verify_artifacts(r: &WorldReducer, b: &CheckpointBody) -> Result<CasesSpec, EngineError> {
    if let Some(h) = b
        .artifact_hashes
        .iter()
        .find(|h| !r.artifacts.contains_key(*h))
    {
        return Err(invalid(format!("missing spec artifact {h}")));
    }
    if let Some(h) = b
        .rules_hashes
        .iter()
        .find(|h| !r.rules.contains_artifact(h))
    {
        return Err(invalid(format!("missing rules artifact {h}")));
    }
    r.artifacts
        .get(&b.active_cases_hash)
        .cloned()
        .ok_or_else(|| invalid(format!("missing active spec {}", b.active_cases_hash)))
}

fn encode_ext_obs(obs: &ExtensionObservation) -> ExtObsDto {
    let outcome = match obs.outcome() {
        ExtensionOutcome::Answer(ext) => ExtOutcomeDto::Answer(
            ext.exact_entries()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.clone()))
                .collect(),
        ),
        ExtensionOutcome::Error { code, message } => {
            ExtOutcomeDto::Error(code.clone(), message.clone())
        }
    };
    ExtObsDto(
        obs.step_index().as_u64(),
        obs.point().to_string(),
        obs.input_digest().as_str().to_owned(),
        outcome,
    )
}

fn decode_ext_observations(
    raw: &[ExtObsDto],
) -> Result<BTreeMap<StepIndex, ExtensionObservation>, EngineError> {
    let mut out = BTreeMap::new();
    for ExtObsDto(step_u64, point_raw, digest_raw, outcome) in raw {
        let step = StepIndex::new(*step_u64).ok_or_else(|| invalid("extension step_index"))?;
        let point = map_err(ExtensionPoint::parse(point_raw), "extension.point")?;
        let digest = map_err(InputDigest::parse(digest_raw), "extension.digest")?;
        let obs = match outcome {
            ExtOutcomeDto::Answer(raw_map) => {
                let entries = raw_map
                    .iter()
                    .map(|(k, v)| {
                        Ok((map_err(NamespacedName::new(k), "extension key")?, v.clone()))
                    })
                    .collect::<Result<BTreeMap<_, _>, EngineError>>()?;
                map_err(
                    ExtensionObservation::from_exact(step, point, digest, entries),
                    "extension answer",
                )?
            }
            ExtOutcomeDto::Error(code, message) => map_err(
                ExtensionObservation::new_error(step, point, digest, code.clone(), message.clone()),
                "extension error",
            )?,
        };
        out.insert(step, obs);
    }
    Ok(out)
}
