use super::digest::fill_digests;
use super::rule_version::RuleVersion;
use super::table_apply::join_display;
use super::{AnswerEvidence, BatchAnswer, BatchMessage, CasePhase, CaseRecord, CaseTable};
use crate::protocol::{
    ActionId, ArgValue, Attempt, BoundKey, BoundLimit, BoundSpec, CaseField, CaseId, CasesHash,
    CasesSpec, CauseField, ChildrenCondition, ClassAuthority, ClassName, DataMap, EffectSpec,
    ExactJson, FactId, FieldSchema, ManagedFieldSource, MessageKindName, NeedSpec, NonEmptyString,
    ProtocolName, ProtocolSpec, RecordDataSource, RecordMode, RoleName, SchemaName, SeatField,
    StepBound, StepName, StepSpec, TypeSchema, TypeSchemaKind, ValidatorRegistry, WithdrawSpec,
    validate_data_map, validate_value,
};
use crate::seat::{EligibleSeat, SeatId};
use crate::trail::EvidenceRef;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AdmittedCaseData(DataMap);

impl AdmittedCaseData {
    pub(super) fn into_inner(self) -> DataMap {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpenDataProblem {
    ForbiddenField(String),
    InvalidData(String),
    UnknownCase(String),
    PredecessorNotClosed(String),
    PredecessorProtocolMismatch {
        case_id: String,
        expected: String,
        actual: String,
    },
    PredecessorFieldMissing {
        case_id: String,
        field: String,
    },
}

impl OpenDataProblem {
    pub(super) fn refusal(&self) -> (&'static str, String) {
        match self {
            Self::ForbiddenField(field) => (
                "FORBIDDEN_INITIAL_FIELD",
                format!("field {field:?} is engine-managed"),
            ),
            Self::InvalidData(message) => ("INVALID_CASE_DATA", message.clone()),
            Self::UnknownCase(case_id) => ("UNKNOWN_CASE", format!("unknown case {case_id}")),
            Self::PredecessorNotClosed(case_id) => (
                "PREDECESSOR_NOT_CLOSED",
                format!("predecessor {case_id} is not closed"),
            ),
            Self::PredecessorProtocolMismatch {
                case_id,
                expected,
                actual,
            } => (
                "PREDECESSOR_PROTOCOL_MISMATCH",
                format!("predecessor {case_id} runs {actual}, not {expected}"),
            ),
            Self::PredecessorFieldMissing { case_id, field } => (
                "PREDECESSOR_FIELD_MISSING",
                format!("predecessor {case_id} has no field {field:?}"),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EffectProblem {
    ChildOpen(OpenDataProblem),
    Unjustified(String),
}

impl From<String> for EffectProblem {
    fn from(reason: String) -> Self {
        Self::Unjustified(reason)
    }
}

pub(super) fn admit_external_open_data(
    proto: &ProtocolSpec,
    mut data: DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<AdmittedCaseData, OpenDataProblem> {
    for field in proto.engine_managed_fields.keys() {
        if data.contains_key(field) {
            return Err(OpenDataProblem::ForbiddenField(field.clone()));
        }
    }
    if let Some(open_schema) = &proto.open_data {
        let errs = validate_data_map(open_schema, &data, spec.schemas(), validators);
        if !errs.is_empty() {
            return Err(OpenDataProblem::InvalidData(join_display(errs)));
        }
    }
    fill_managed_fields(proto, &mut data, cases)?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

fn resolve_predecessor_for_open<'a>(
    proto: &ProtocolSpec,
    data: &DataMap,
    cases: &'a BTreeMap<CaseId, CaseRecord>,
) -> Result<Option<&'a CaseRecord>, OpenDataProblem> {
    let Some(expected_proto) = &proto.predecessor_protocol else {
        return Ok(None);
    };
    let Some(pf) = proto.predecessor_field.as_deref() else {
        return Ok(None);
    };
    let needs_pred = proto
        .engine_managed_fields
        .values()
        .any(|p| matches!(p.source, ManagedFieldSource::FromPredecessor(_)));
    let Some(raw_val) = data.get(pf) else {
        return if needs_pred {
            Err(OpenDataProblem::InvalidData(format!(
                "missing predecessor field {pf:?}"
            )))
        } else {
            Ok(None)
        };
    };
    let raw = raw_val
        .as_str()
        .ok_or_else(|| OpenDataProblem::InvalidData(format!("invalid predecessor field {pf:?}")))?;
    let pred_id = CaseId::new(raw)
        .map_err(|e| OpenDataProblem::InvalidData(format!("invalid predecessor {pf:?}: {e}")))?;
    let pred = cases
        .get(&pred_id)
        .ok_or_else(|| OpenDataProblem::UnknownCase(raw.to_owned()))?;
    if pred.snapshot.phase() != CasePhase::Closed {
        return Err(OpenDataProblem::PredecessorNotClosed(raw.to_owned()));
    }
    if pred.snapshot.protocol() != expected_proto {
        return Err(OpenDataProblem::PredecessorProtocolMismatch {
            case_id: raw.to_owned(),
            expected: expected_proto.as_str().to_owned(),
            actual: pred.snapshot.protocol().as_str().to_owned(),
        });
    }
    Ok(Some(pred))
}

fn fill_managed_fields(
    proto: &ProtocolSpec,
    data: &mut DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
) -> Result<(), OpenDataProblem> {
    let pred = resolve_predecessor_for_open(proto, data, cases)?;
    for (field, policy) in &proto.engine_managed_fields {
        if data.contains_key(field) {
            continue;
        }
        let value = match &policy.source {
            ManagedFieldSource::Unsourced | ManagedFieldSource::DigestOf(_) => continue,
            ManagedFieldSource::Default(v) => v.clone(),
            ManagedFieldSource::ByField {
                field: key_field,
                values,
                default,
            } => data
                .get(key_field.as_str())
                .and_then(ExactJson::as_str)
                .and_then(|k| values.get(k))
                .unwrap_or(default)
                .clone(),
            ManagedFieldSource::FromPredecessor(src_field) => {
                let Some(target) = pred else {
                    return Err(OpenDataProblem::InvalidData(String::from(
                        "missing predecessor case",
                    )));
                };
                target
                    .snapshot
                    .data()
                    .get(src_field.as_str())
                    .cloned()
                    .ok_or_else(|| OpenDataProblem::PredecessorFieldMissing {
                        case_id: target.snapshot.id().as_str().to_owned(),
                        field: src_field.as_str().to_owned(),
                    })?
            }
        };
        data.insert(field.clone(), value);
    }
    fill_digests(proto, data).map_err(|e| OpenDataProblem::InvalidData(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorizationProof {
    pub class: ClassName,
    pub by_seat: SeatId,
    pub by_role: RoleName,
    pub on_behalf_of: Option<RoleName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorizationWithEvidence {
    pub proof: AuthorizationProof,
    pub evidence: Vec<EvidenceRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AuthorizationFailure {
    Unauthorized,
    MissingEvidence {
        for_role: RoleName,
        field: NonEmptyString,
        kinds: Vec<NonEmptyString>,
    },
}

pub(super) fn authorize_seat(
    seat: EligibleSeat<'_>,
    class: &ClassName,
    table: &CaseTable,
    spec: &CasesSpec,
) -> Result<AuthorizationProof, String> {
    let decl = spec
        .classes()
        .get(class)
        .ok_or_else(|| format!("unknown class {class}"))?;
    let authority = decl
        .role_authority(seat.role(), |role| table.role_available(role))
        .ok_or_else(|| format!("role {} is not authorized for class {class}", seat.role()))?;
    Ok(AuthorizationProof {
        class: class.clone(),
        by_seat: seat.id().clone(),
        by_role: seat.role().clone(),
        on_behalf_of: match authority {
            ClassAuthority::Own => None,
            ClassAuthority::OnBehalfOf(role)
            | ClassAuthority::OnBehalfOfWithEvidence { for_role: role, .. } => Some(role.clone()),
        },
    })
}

pub(super) fn authorize_seat_with_evidence(
    seat: EligibleSeat<'_>,
    class: &ClassName,
    table: &CaseTable,
    spec: &CasesSpec,
    payload: &DataMap,
) -> Result<AuthorizationWithEvidence, AuthorizationFailure> {
    let decl = spec
        .classes()
        .get(class)
        .ok_or(AuthorizationFailure::Unauthorized)?;
    let authority = decl
        .role_authority(seat.role(), |role| table.role_available(role))
        .ok_or(AuthorizationFailure::Unauthorized)?;
    let (on_behalf_of, evidence) = match authority {
        ClassAuthority::Own => (None, Vec::new()),
        ClassAuthority::OnBehalfOf(role) => (Some(role.clone()), Vec::new()),
        ClassAuthority::OnBehalfOfWithEvidence {
            for_role,
            field,
            kinds,
        } => {
            let refs = extract_authorization_evidence(payload, field, kinds);
            if refs.is_empty() {
                return Err(AuthorizationFailure::MissingEvidence {
                    for_role: for_role.clone(),
                    field: field.clone(),
                    kinds: kinds.to_vec(),
                });
            }
            (Some(for_role.clone()), refs)
        }
    };
    Ok(AuthorizationWithEvidence {
        proof: AuthorizationProof {
            class: class.clone(),
            by_seat: seat.id().clone(),
            by_role: seat.role().clone(),
            on_behalf_of,
        },
        evidence,
    })
}

pub(super) fn verify_recorded_authorization(
    seat: EligibleSeat<'_>,
    class: &ClassName,
    (on_behalf_of, evidence): (&Option<RoleName>, &[EvidenceRef]),
    answer_payload: Option<&DataMap>,
    (table, spec): (&CaseTable, &CasesSpec),
) -> Result<AuthorizationProof, String> {
    let decl = spec
        .classes()
        .get(class)
        .ok_or_else(|| format!("unknown class {class}"))?;
    let authority = decl
        .role_authority(seat.role(), |role| table.role_available(role))
        .ok_or_else(|| format!("role {} is not authorized for class {class}", seat.role()))?;
    let expected_for = match authority {
        ClassAuthority::Own => {
            if !evidence.is_empty() {
                return Err(String::from("unexpected authorization evidence"));
            }
            None
        }
        ClassAuthority::OnBehalfOf(role) => {
            if !evidence.is_empty() {
                return Err(String::from("unexpected authorization evidence"));
            }
            Some(role.clone())
        }
        ClassAuthority::OnBehalfOfWithEvidence {
            for_role,
            field,
            kinds,
        } => {
            verify_evidence_refs(evidence, answer_payload, field, kinds)?;
            Some(for_role.clone())
        }
    };
    if expected_for != *on_behalf_of {
        return Err(String::from("on_behalf_of mismatch"));
    }
    Ok(AuthorizationProof {
        class: class.clone(),
        by_seat: seat.id().clone(),
        by_role: seat.role().clone(),
        on_behalf_of: expected_for,
    })
}

fn non_blank(val: Option<&NonEmptyString>) -> bool {
    val.is_some_and(|s| !s.as_str().trim().is_empty())
}

fn verify_evidence_refs(
    evidence: &[EvidenceRef],
    answer_payload: Option<&DataMap>,
    field: &NonEmptyString,
    kinds: &[NonEmptyString],
) -> Result<(), String> {
    if evidence.is_empty() {
        return Err(format!("missing authorization evidence at {field}"));
    }
    let valid = evidence.iter().all(|r| {
        kinds.contains(&r.kind) && (non_blank(r.id.as_ref()) || non_blank(r.url.as_ref()))
    });
    if !valid {
        return Err(String::from(
            "authorization evidence carries disallowed kind or empty reference",
        ));
    }
    let Some(payload) = answer_payload else {
        return Err(String::from(
            "authorization evidence requires a preceding answer in the same batch",
        ));
    };
    let expected = extract_authorization_evidence(payload, field, kinds);
    if evidence != expected.as_slice() {
        return Err(String::from(
            "authorization evidence does not match answer payload",
        ));
    }
    Ok(())
}

pub(super) fn extract_authorization_evidence(
    payload: &DataMap,
    field: &NonEmptyString,
    kinds: &[NonEmptyString],
) -> Vec<EvidenceRef> {
    let segments: Vec<&str> = field.as_str().split(['.', '/']).collect();
    let Some((&first, rest)) = segments.split_first() else {
        return Vec::new();
    };
    let Some(root) = payload.get(first) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_at_path(root, rest, kinds, &mut out);
    out
}

fn collect_at_path(
    value: &ExactJson,
    segments: &[&str],
    kinds: &[NonEmptyString],
    out: &mut Vec<EvidenceRef>,
) {
    let Some((&seg, rest)) = segments.split_first() else {
        collect_evidence_refs(value, kinds, out);
        return;
    };
    if seg == "*" {
        if let ExactJson::Array(items) = value {
            for item in items {
                collect_at_path(item, rest, kinds, out);
            }
        }
        return;
    }
    if let ExactJson::Object(map) = value
        && let Some(next) = map.get(seg)
    {
        collect_at_path(next, rest, kinds, out);
    }
}

fn collect_evidence_refs(value: &ExactJson, kinds: &[NonEmptyString], out: &mut Vec<EvidenceRef>) {
    match value {
        ExactJson::Array(items) => {
            for item in items {
                push_candidate_ref(item, kinds, out);
            }
        }
        ExactJson::Object(_) => push_candidate_ref(value, kinds, out),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {}
    }
}

fn push_candidate_ref(value: &ExactJson, kinds: &[NonEmptyString], out: &mut Vec<EvidenceRef>) {
    if let Some(evidence) = candidate_evidence_ref(value, kinds)
        && !out.contains(&evidence)
    {
        out.push(evidence);
    }
}

fn candidate_evidence_ref(value: &ExactJson, kinds: &[NonEmptyString]) -> Option<EvidenceRef> {
    let obj = value.as_object()?;
    let kind = NonEmptyString::new(obj.get("kind")?.as_str()?).ok()?;
    if !kinds.iter().any(|allowed| allowed == &kind) {
        return None;
    }
    let id = obj
        .get("id")
        .and_then(ExactJson::as_str)
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| NonEmptyString::new(s).ok());
    let url = obj
        .get("url")
        .and_then(ExactJson::as_str)
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| NonEmptyString::new(s).ok());
    if id.is_none() && url.is_none() {
        return None;
    }
    Some(EvidenceRef::new(kind, id, url))
}

fn effective_limit(bspec: &BoundSpec, data: &DataMap) -> BoundLimit {
    if let Some(bf) = &bspec.by_field
        && let Some(ExactJson::String(val)) = data.get(&bf.field)
        && let Some(&lim) = bf.values.get(val)
    {
        return lim;
    }
    bspec.max
}

pub(super) fn resolve_effective_bounds(
    proto: &ProtocolSpec,
    data: &DataMap,
) -> BTreeMap<BoundKey, BoundLimit> {
    let mut out = BTreeMap::new();
    for (name, bspec) in &proto.bounds {
        out.insert(BoundKey::Shared(name.clone()), effective_limit(bspec, data));
    }
    for step in &proto.steps {
        if let Some(StepBound::Inline(bspec)) = &step.bound {
            out.insert(
                BoundKey::Inline(step.name.clone()),
                effective_limit(bspec, data),
            );
        }
    }
    out
}

pub(super) fn admit_child_open_data(
    proto: &ProtocolSpec,
    mut data: DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<AdmittedCaseData, OpenDataProblem> {
    for (field, policy) in &proto.engine_managed_fields {
        if data.contains_key(field) && !policy.allow_from_parent_effect {
            return Err(OpenDataProblem::ForbiddenField(field.clone()));
        }
    }
    fill_managed_fields(proto, &mut data, cases)?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

pub(super) fn derive_step_effect_from_role(
    batch_answer: Option<&BatchAnswer>,
    batch_message: Option<&BatchMessage>,
    case_for_role: Option<&RoleName>,
) -> Option<RoleName> {
    batch_answer
        .map(|a| a.role.clone())
        .or_else(|| batch_message.and_then(|m| m.from_role.clone()))
        .or_else(|| case_for_role.cloned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::case) enum PendingEffect {
    RecordData {
        case_id: CaseId,
        field: String,
        mode: RecordMode,
        value: ExactJson,
    },
    OpenChild {
        spec_version: CasesHash,
        parent_case_id: CaseId,
        attach_parent_id: CaseId,
        parent_step: StepName,
        protocol: ProtocolName,
        for_role: RoleName,
        scope: Option<NonEmptyString>,
        data: DataMap,
    },
    EmitMessage {
        case_id: CaseId,
        step: StepName,
        from_role: Option<RoleName>,
        to_role: RoleName,
        message_kind: MessageKindName,
        payload: DataMap,
        rendered: String,
    },
    OpenForMiss {
        spec_version: CasesHash,
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        parent: CaseId,
        protocol: ProtocolName,
        for_role: RoleName,
        data: DataMap,
    },
    MissOpenRefused {
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        code: NonEmptyString,
        problems: Vec<NonEmptyString>,
    },
    CallAction {
        case_id: CaseId,
        step: StepName,
        action: ActionId,
        args: DataMap,
    },
    CancelChild {
        owner_case_id: CaseId,
        child_case_id: CaseId,
        reason: NonEmptyString,
    },
    CancelChildEnded {
        owner_case_id: CaseId,
        parent_case_id: CaseId,
        child_case_id: CaseId,
        protocol: ProtocolName,
    },
}

impl PendingEffect {
    pub(super) const fn owner_case_id(&self) -> &CaseId {
        match self {
            Self::RecordData { case_id, .. }
            | Self::EmitMessage { case_id, .. }
            | Self::OpenForMiss { case_id, .. }
            | Self::MissOpenRefused { case_id, .. }
            | Self::CallAction { case_id, .. } => case_id,
            Self::OpenChild { parent_case_id, .. } => parent_case_id,
            Self::CancelChild { owner_case_id, .. }
            | Self::CancelChildEnded { owner_case_id, .. } => owner_case_id,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ChildOpenPolicy<'a> {
    pub adopted: Option<&'a CasesSpec>,
    pub rule_version: RuleVersion,
}

pub(super) struct ChildOpenTarget<'a> {
    pub parent: Option<(&'a CasesSpec, &'a ProtocolSpec)>,
    pub protocol: &'a ProtocolName,
    pub for_role: &'a RoleName,
    pub scope_field: Option<&'a str>,
}

fn struct_fields<'a>(
    spec: &'a CasesSpec,
    schema: &SchemaName,
) -> Option<&'a BTreeMap<String, FieldSchema>> {
    let mut cur = spec.schemas().get(schema);
    let mut seen = BTreeSet::new();
    while let Some(TypeSchema {
        kind: TypeSchemaKind::Ref(target),
        ..
    }) = cur
    {
        if !seen.insert(target) {
            return None;
        }
        cur = spec.schemas().get(target);
    }
    if let Some(TypeSchemaKind::Struct { fields, .. }) = cur.map(|s| &s.kind) {
        Some(fields)
    } else {
        None
    }
}

fn struct_has_field(spec: &CasesSpec, schema: &SchemaName, field: &str) -> bool {
    struct_fields(spec, schema).is_some_and(|fields| fields.contains_key(field))
}

fn needs_compatible_with_child(
    needs: &[NeedSpec],
    child_protocol: &ProtocolName,
    child_proto: &ProtocolSpec,
    adopted: &CasesSpec,
) -> bool {
    needs.iter().all(|need| match need {
        NeedSpec::Any { of } => {
            needs_compatible_with_child(of, child_protocol, child_proto, adopted)
        }
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            ..
        } if protocol.as_ref().is_none_or(|p| p == child_protocol) => {
            let cond_ok = match condition {
                ChildrenCondition::Ended => true,
                ChildrenCondition::State(st) => child_proto.states.contains(st),
                ChildrenCondition::EndedIn(states) | ChildrenCondition::AnyEndedIn(states) => {
                    states.iter().all(|fs| child_proto.is_final(fs.as_state()))
                }
            };
            let filter_ok = filter.as_ref().is_none_or(|f| {
                struct_has_field(adopted, &child_proto.data_schema, f.child_field().as_str())
            });
            cond_ok && filter_ok
        }
        NeedSpec::Children { .. }
        | NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. } => true,
    })
}

fn parent_children_needs_compatible(
    parent_proto: &ProtocolSpec,
    child_protocol: &ProtocolName,
    child_proto: &ProtocolSpec,
    adopted: &CasesSpec,
) -> bool {
    parent_proto.children.contains(child_protocol)
        && parent_proto.steps.iter().all(|step| {
            needs_compatible_with_child(&step.needs, child_protocol, child_proto, adopted)
        })
}

fn parent_has_needed_fields(
    needs: &[NeedSpec],
    (parent_spec, parent_proto): (&CasesSpec, &ProtocolSpec),
) -> bool {
    needs.iter().all(|need| match need {
        NeedSpec::Any { of } => parent_has_needed_fields(of, (parent_spec, parent_proto)),
        NeedSpec::Parent(p) => struct_has_field(
            parent_spec,
            &parent_proto.data_schema,
            p.parent_field().as_str(),
        ),
        NeedSpec::Children { .. }
        | NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Slot { .. } => true,
    })
}

pub(super) fn child_fits_parent(
    parent: Option<(&CasesSpec, &ProtocolSpec)>,
    child_protocol: &ProtocolName,
    child_proto: &ProtocolSpec,
    adopted: &CasesSpec,
) -> bool {
    parent.is_none_or(|(parent_spec, parent_proto)| {
        parent_children_needs_compatible(parent_proto, child_protocol, child_proto, adopted)
            && (child_proto.steps.iter())
                .all(|step| parent_has_needed_fields(&step.needs, (parent_spec, parent_proto)))
    })
}

fn resolve_scope_field(
    admitted: &DataMap,
    scope_field: Option<&str>,
) -> Result<Option<NonEmptyString>, EffectProblem> {
    scope_field
        .map(|sf| {
            let s = admitted
                .get(sf)
                .and_then(ExactJson::as_str)
                .ok_or_else(|| format!("missing child string scope field {sf:?}"))?;
            NonEmptyString::new(s).map_err(|e| EffectProblem::Unjustified(e.to_string()))
        })
        .transpose()
}

#[derive(Clone, Copy, Default)]
pub(super) enum OpenChildInput<'a> {
    Full(Option<&'a BatchAnswer>),
    Answer(&'a AnswerEvidence),
    #[default]
    PreAnswer,
}

enum EvaluatedChildData {
    Complete(DataMap),
    Partial {
        known: DataMap,
        deferred: BTreeSet<String>,
    },
}

pub(super) struct ResolvedOpenChild {
    pub attach_parent_id: CaseId,
    pub spec_version: CasesHash,
    pub data: DataMap,
    pub scope: Option<NonEmptyString>,
}

pub(super) enum OpenChildResolution {
    Resolved(ResolvedOpenChild),
    Deferred,
}

pub(super) type ResolvedChildOpen = (CasesHash, DataMap, Option<NonEmptyString>);

fn managed_fills_field(proto: &ProtocolSpec, name: &str) -> bool {
    proto
        .engine_managed_fields
        .get(name)
        .is_some_and(|p| !matches!(p.source, ManagedFieldSource::Unsourced))
}

fn check_partial_child_data(
    child_proto: &ProtocolSpec,
    (known, deferred): (&DataMap, &BTreeSet<String>),
    cases: &BTreeMap<CaseId, CaseRecord>,
    (cand, validators): (&CasesSpec, &ValidatorRegistry),
    scope_field: Option<&str>,
) -> Result<(), EffectProblem> {
    for (field, policy) in &child_proto.engine_managed_fields {
        if !policy.allow_from_parent_effect
            && (known.contains_key(field) || deferred.contains(field))
        {
            return Err(EffectProblem::ChildOpen(OpenDataProblem::ForbiddenField(
                field.clone(),
            )));
        }
    }
    if let Some(pf) = child_proto.predecessor_field.as_deref()
        && !deferred.contains(pf)
    {
        resolve_predecessor_for_open(child_proto, known, cases)
            .map_err(EffectProblem::ChildOpen)?;
    }
    if let Some(fields) = struct_fields(cand, &child_proto.data_schema) {
        validate_partial_struct_fields(child_proto, fields, (known, deferred), (cand, validators))?;
    }
    if let Some(sf) = scope_field
        && !deferred.contains(sf)
        && !managed_fills_field(child_proto, sf)
    {
        resolve_scope_field(known, Some(sf))?;
    }
    Ok(())
}

fn validate_partial_struct_fields(
    child_proto: &ProtocolSpec,
    fields: &BTreeMap<String, FieldSchema>,
    (known, deferred): (&DataMap, &BTreeSet<String>),
    (cand, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<(), EffectProblem> {
    for key in known.keys().chain(deferred.iter()) {
        if !fields.contains_key(key) {
            return Err(EffectProblem::ChildOpen(OpenDataProblem::InvalidData(
                format!("unknown field {key:?}"),
            )));
        }
    }
    for (name, field) in fields {
        if let Some(val) = known.get(name) {
            let errs = validate_value(&field.schema, val, cand.schemas(), validators);
            if !errs.is_empty() {
                return Err(EffectProblem::ChildOpen(OpenDataProblem::InvalidData(
                    join_display(errs),
                )));
            }
        } else if !field.optional
            && !deferred.contains(name)
            && !managed_fills_field(child_proto, name)
        {
            return Err(EffectProblem::ChildOpen(OpenDataProblem::InvalidData(
                format!("missing field {name:?}"),
            )));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CandidateFit {
    Adopted,
    ParentPinned,
}

fn check_candidate_spec(
    target: &ChildOpenTarget<'_>,
    evaluated: &EvaluatedChildData,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (cand, validators): (&CasesSpec, &ValidatorRegistry),
    fit: CandidateFit,
) -> Result<Option<ResolvedChildOpen>, EffectProblem> {
    let child_proto = cand
        .protocols()
        .get(target.protocol)
        .ok_or_else(|| format!("unknown child protocol {}", target.protocol))?;
    if !cand.roles().contains_key(target.for_role) {
        return Err(EffectProblem::Unjustified(format!(
            "unknown role {} on parent spec {}",
            target.for_role,
            cand.cases_hash()
        )));
    }
    if fit == CandidateFit::Adopted
        && !child_fits_parent(target.parent, target.protocol, child_proto, cand)
    {
        return Err(EffectProblem::Unjustified(format!(
            "adopted child {} does not fit attachment parent",
            target.protocol
        )));
    }
    match evaluated {
        EvaluatedChildData::Complete(raw_data) => {
            let admitted =
                admit_child_open_data(child_proto, raw_data.clone(), cases, (cand, validators))
                    .map_err(EffectProblem::ChildOpen)?
                    .into_inner();
            let scope = resolve_scope_field(&admitted, target.scope_field)?;
            Ok(Some((cand.cases_hash().clone(), admitted, scope)))
        }
        EvaluatedChildData::Partial { known, deferred } => {
            check_partial_child_data(
                child_proto,
                (known, deferred),
                cases,
                (cand, validators),
                target.scope_field,
            )?;
            Ok(None)
        }
    }
}

fn try_adopt_child_open(
    target: &ChildOpenTarget<'_>,
    raw_data: &DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (adopted, validators): (&CasesSpec, &ValidatorRegistry),
) -> Option<ResolvedChildOpen> {
    let evaluated = EvaluatedChildData::Complete(raw_data.clone());
    check_candidate_spec(
        target,
        &evaluated,
        cases,
        (adopted, validators),
        CandidateFit::Adopted,
    )
    .ok()
    .flatten()
}

fn resolve_child_for_candidates(
    target: &ChildOpenTarget<'_>,
    evaluated: &EvaluatedChildData,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (attach_spec, validators): (&CasesSpec, &ValidatorRegistry),
    policy: ChildOpenPolicy<'_>,
) -> Result<Option<ResolvedChildOpen>, EffectProblem> {
    if policy.rule_version.adopts_child_version()
        && let Some(adopted) = policy.adopted
        && adopted.cases_hash() != attach_spec.cases_hash()
        && let Ok(resolved) = check_candidate_spec(
            target,
            evaluated,
            cases,
            (adopted, validators),
            CandidateFit::Adopted,
        )
    {
        return Ok(resolved);
    }
    check_candidate_spec(
        target,
        evaluated,
        cases,
        (attach_spec, validators),
        CandidateFit::ParentPinned,
    )
}

pub(super) fn resolve_miss_open(
    target: &ChildOpenTarget<'_>,
    raw_data: DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (owner_spec, attach_spec, validators): (&CasesSpec, Option<&CasesSpec>, &ValidatorRegistry),
    policy: ChildOpenPolicy<'_>,
) -> Result<ResolvedChildOpen, OpenDataProblem> {
    if !policy.rule_version.adopts_child_version() {
        let child_proto = owner_spec.protocols().get(target.protocol).ok_or_else(|| {
            OpenDataProblem::InvalidData(format!("unknown child protocol {}", target.protocol))
        })?;
        let admitted =
            admit_child_open_data(child_proto, raw_data, cases, (owner_spec, validators))?
                .into_inner();
        return Ok((owner_spec.cases_hash().clone(), admitted, None));
    }
    let candidates = [policy.adopted, attach_spec, Some(owner_spec)];
    let mut tried: Vec<&CasesHash> = Vec::new();
    for spec in candidates.into_iter().flatten() {
        if tried.contains(&spec.cases_hash()) {
            continue;
        }
        tried.push(spec.cases_hash());
        if let Some(resolved) = try_adopt_child_open(target, &raw_data, cases, (spec, validators)) {
            return Ok(resolved);
        }
    }
    if let Some(child_proto) = owner_spec.protocols().get(target.protocol) {
        admit_child_open_data(child_proto, raw_data, cases, (owner_spec, validators))?;
    }
    Err(OpenDataProblem::InvalidData(format!(
        "no spec version compatible with attachment parent for child protocol {}",
        target.protocol
    )))
}

pub(super) struct EffectContext<'a> {
    pub case_id: &'a CaseId,
    pub proto: &'a ProtocolSpec,
    pub case_data: &'a DataMap,
    pub case_for_role: Option<&'a RoleName>,
    pub batch_answer: Option<&'a BatchAnswer>,
    pub batch_message: Option<&'a BatchMessage>,
}

pub(super) type EffectWorld<'a> = (
    &'a BTreeMap<CasesHash, CasesSpec>,
    &'a BTreeMap<CaseId, CaseRecord>,
);

pub(super) fn recompute_step_effects(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    world: EffectWorld<'_>,
    seams: (&CasesSpec, &ValidatorRegistry),
    policy: ChildOpenPolicy<'_>,
) -> Result<Vec<PendingEffect>, EffectProblem> {
    let mut out = Vec::new();
    for effect in &step.then {
        recompute_one_effect(
            (step, effect),
            ctx,
            world,
            (seams.0, seams.1, policy),
            &mut out,
        )?;
    }
    Ok(out)
}

fn recompute_one_effect(
    (step, effect): (&StepSpec, &EffectSpec),
    ctx: &EffectContext<'_>,
    world @ (_, cases): EffectWorld<'_>,
    seams @ (spec, validators, _): (&CasesSpec, &ValidatorRegistry, ChildOpenPolicy<'_>),
    out: &mut Vec<PendingEffect>,
) -> Result<(), EffectProblem> {
    let eff = match effect {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => PendingEffect::RecordData {
            case_id: ctx.case_id.clone(),
            field: target_field.clone(),
            mode: *mode,
            value: eval_record_source(source, (ctx.case_id, ctx.case_data), ctx.batch_answer)?,
        },
        EffectSpec::OpenChild {
            protocol,
            under,
            for_role,
            seat_scope_from_field: sf,
            data_map,
        } => build_open_child(
            (&step.name, ctx),
            (protocol, under.as_ref(), for_role, sf.as_deref(), data_map),
            world,
            seams,
        )?,
        EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => build_emit_message(
            step,
            ctx,
            (message_kind, to_role, payload_map),
            spec,
            validators,
        )?,
        EffectSpec::CallAction { action, args } => {
            build_call_action(step, ctx, (action, args), spec, validators)?
        }
        EffectSpec::CancelChildren { reason } => {
            return append_cancel_children(ctx, reason, cases, out);
        }
    };
    out.push(eff);
    Ok(())
}

fn append_cancel_children(
    ctx: &EffectContext<'_>,
    reason_arg: &ArgValue,
    cases: &BTreeMap<CaseId, CaseRecord>,
    out: &mut Vec<PendingEffect>,
) -> Result<(), EffectProblem> {
    let val = eval_arg(reason_arg, (ctx.case_id, ctx.case_data), ctx.batch_answer)?;
    let raw = val
        .as_str()
        .ok_or_else(|| String::from("cancel-children reason must be a string"))?;
    let reason = NonEmptyString::new(raw).map_err(|e| EffectProblem::Unjustified(e.to_string()))?;
    for child_case_id in collect_cancel_descendants(cases, ctx.case_id) {
        out.push(PendingEffect::CancelChild {
            owner_case_id: ctx.case_id.clone(),
            child_case_id,
            reason: reason.clone(),
        });
    }
    Ok(())
}

fn collect_cancel_descendants(cases: &BTreeMap<CaseId, CaseRecord>, root: &CaseId) -> Vec<CaseId> {
    let mut out = Vec::new();
    if let Some(rec) = cases.get(root) {
        for child_id in &rec.children {
            collect_cancel_descendants_rec(cases, child_id, &mut out);
        }
    }
    out
}

fn collect_cancel_descendants_rec(
    cases: &BTreeMap<CaseId, CaseRecord>,
    case_id: &CaseId,
    out: &mut Vec<CaseId>,
) {
    let Some(rec) = cases.get(case_id) else {
        return;
    };
    if !matches!(
        rec.snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return;
    }
    for child_id in &rec.children {
        collect_cancel_descendants_rec(cases, child_id, out);
    }
    out.push(case_id.clone());
}

#[derive(Clone, Copy)]
pub(super) struct CausalMeta<'a> {
    pub fact: &'a FactId,
    pub seat_id: &'a SeatId,
    pub role: &'a RoleName,
}

impl<'a> CausalMeta<'a> {
    fn from_answer(ans: &'a BatchAnswer) -> Self {
        Self {
            fact: &ans.fact,
            seat_id: &ans.seat_id,
            role: &ans.role,
        }
    }
}

pub(super) struct WithdrawEffectContext<'a> {
    pub case_id: &'a CaseId,
    pub case_data: &'a DataMap,
    pub causal: CausalMeta<'a>,
    pub reason: &'a NonEmptyString,
}

pub(super) fn recompute_withdraw_effects(
    withdraw: &WithdrawSpec,
    ctx: &WithdrawEffectContext<'_>,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<Vec<PendingEffect>, EffectProblem> {
    let step = StepName::new("withdraw").map_err(|e| EffectProblem::Unjustified(e.to_string()))?;
    let mut out = Vec::new();
    for effect in &withdraw.then {
        recompute_one_withdraw_effect((&step, effect), ctx, (spec, validators), &mut out)?;
    }
    for child_case_id in collect_cancel_descendants(cases, ctx.case_id) {
        out.push(PendingEffect::CancelChild {
            owner_case_id: ctx.case_id.clone(),
            child_case_id,
            reason: ctx.reason.clone(),
        });
    }
    Ok(out)
}

fn recompute_one_withdraw_effect(
    (step, effect): (&StepName, &EffectSpec),
    ctx: &WithdrawEffectContext<'_>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    out: &mut Vec<PendingEffect>,
) -> Result<(), EffectProblem> {
    let causal = Some(ctx.causal);
    match effect {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => out.push(PendingEffect::RecordData {
            case_id: ctx.case_id.clone(),
            field: target_field.clone(),
            mode: *mode,
            value: eval_record_source_with(source, (ctx.case_id, ctx.case_data), None, causal)?,
        }),
        EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => out.push(build_emit_message_with(
            (ctx.case_id, step, Some(ctx.causal.role.clone())),
            (ctx.case_data, None, causal),
            (message_kind, to_role, payload_map),
            (spec, validators),
        )?),
        EffectSpec::CallAction { action, args } => out.push(build_call_action_with(
            (ctx.case_id, step),
            (ctx.case_data, None, causal),
            (action, args),
            (spec, validators),
        )?),
        EffectSpec::OpenChild { .. } | EffectSpec::CancelChildren { .. } => {
            return Err(EffectProblem::Unjustified(String::from(
                "withdraw.then cannot open or explicitly cancel children",
            )));
        }
    }
    Ok(())
}

fn eval_arg(
    arg: &ArgValue,
    case: (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
) -> Result<ExactJson, String> {
    eval_arg_with(arg, case, ans, ans.map(CausalMeta::from_answer))
}

fn eval_arg_with(
    arg: &ArgValue,
    (case_id, data): (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
    causal: Option<CausalMeta<'_>>,
) -> Result<ExactJson, String> {
    let text = |value: &str| ExactJson::String(value.to_owned());
    let need_causal = || causal.ok_or_else(|| String::from("$seat and $cause need a causal seat"));
    match arg {
        ArgValue::Field(f) => data
            .get(f)
            .cloned()
            .ok_or_else(|| format!("missing case field {f:?}")),
        ArgValue::Answer(f) => ans
            .and_then(|a| a.payload.get(f))
            .cloned()
            .ok_or_else(|| format!("missing answer field {f:?}")),
        ArgValue::Literal(v) => Ok(v.clone()),
        ArgValue::Seat(SeatField::Id) => need_causal().map(|c| text(c.seat_id.as_str())),
        ArgValue::Seat(SeatField::Role) => need_causal().map(|c| text(c.role.as_str())),
        ArgValue::Cause(CauseField::Fact) => need_causal().map(|c| text(c.fact.as_str())),
        ArgValue::Case(CaseField::Id) => Ok(text(case_id.as_str())),
    }
}

fn eval_arg_map(
    map: &BTreeMap<String, ArgValue>,
    case: (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
) -> Result<DataMap, String> {
    eval_arg_map_with(map, case, ans, ans.map(CausalMeta::from_answer))
}

fn eval_arg_map_with(
    map: &BTreeMap<String, ArgValue>,
    case: (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
    causal: Option<CausalMeta<'_>>,
) -> Result<DataMap, String> {
    map.iter()
        .map(|(k, v)| Ok((k.clone(), eval_arg_with(v, case, ans, causal)?)))
        .collect()
}

fn eval_record_source(
    source: &RecordDataSource,
    case: (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
) -> Result<ExactJson, String> {
    eval_record_source_with(source, case, ans, ans.map(CausalMeta::from_answer))
}

fn eval_record_source_with(
    source: &RecordDataSource,
    case: (&CaseId, &DataMap),
    ans: Option<&BatchAnswer>,
    causal: Option<CausalMeta<'_>>,
) -> Result<ExactJson, String> {
    match source {
        RecordDataSource::FromAnswerField(f) => ans
            .and_then(|a| a.payload.get(f))
            .cloned()
            .ok_or_else(|| format!("missing answer field {f:?}")),
        RecordDataSource::Value(arg) => eval_arg_with(arg, case, ans, causal),
        RecordDataSource::ValueMap(map) => Ok(ExactJson::Object(eval_arg_map_with(
            map, case, ans, causal,
        )?)),
    }
}

type ChildSpecTuple<'a> = (
    &'a ProtocolName,
    Option<&'a ProtocolName>,
    &'a RoleName,
    Option<&'a str>,
    &'a BTreeMap<String, ArgValue>,
);
type EmitSpecTuple<'a> = (
    &'a MessageKindName,
    &'a RoleName,
    &'a BTreeMap<String, ArgValue>,
);

fn find_open_ancestor<'a>(
    cases: &'a BTreeMap<CaseId, CaseRecord>,
    case_id: &CaseId,
    target_proto: &ProtocolName,
) -> Option<&'a CaseRecord> {
    let mut cur = cases.get(case_id)?.snapshot.parent.as_ref();
    let mut seen = BTreeSet::new();
    while let Some(pid) = cur {
        if !seen.insert(pid) {
            break;
        }
        let rec = cases.get(pid)?;
        if &rec.snapshot.protocol == target_proto && rec.snapshot.phase == CasePhase::Open {
            return Some(rec);
        }
        cur = rec.snapshot.parent.as_ref();
    }
    None
}

type AttachTarget<'a> = (CaseId, &'a CasesSpec, &'a ProtocolSpec);

pub(super) struct OpenChildRequest<'a> {
    pub case_id: &'a CaseId,
    pub spec: &'a CasesSpec,
    pub proto: &'a ProtocolSpec,
    pub case_data: &'a DataMap,
    pub effect: ChildSpecTuple<'a>,
    pub input: OpenChildInput<'a>,
}

fn eval_child_data(
    data_map: &BTreeMap<String, ArgValue>,
    case: (&CaseId, &DataMap),
    input: OpenChildInput<'_>,
) -> Result<EvaluatedChildData, EffectProblem> {
    match input {
        OpenChildInput::Full(ans) => eval_arg_map(data_map, case, ans)
            .map(EvaluatedChildData::Complete)
            .map_err(EffectProblem::Unjustified),
        OpenChildInput::Answer(evidence) => {
            let ans = BatchAnswer {
                fact: FactId::from_counter(1),
                evidence: evidence.clone(),
            };
            eval_arg_map(data_map, case, Some(&ans))
                .map(EvaluatedChildData::Complete)
                .map_err(EffectProblem::Unjustified)
        }
        OpenChildInput::PreAnswer => eval_pre_answer_data(data_map, case),
    }
}

fn eval_pre_answer_data(
    data_map: &BTreeMap<String, ArgValue>,
    case: (&CaseId, &DataMap),
) -> Result<EvaluatedChildData, EffectProblem> {
    let mut known = DataMap::new();
    let mut deferred = BTreeSet::new();
    for (key, arg) in data_map {
        match arg {
            ArgValue::Field(_) | ArgValue::Literal(_) | ArgValue::Case(_) => {
                let value = eval_arg(arg, case, None).map_err(EffectProblem::Unjustified)?;
                known.insert(key.clone(), value);
            }
            ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_) => {
                deferred.insert(key.clone());
            }
        }
    }
    if deferred.is_empty() {
        Ok(EvaluatedChildData::Complete(known))
    } else {
        Ok(EvaluatedChildData::Partial { known, deferred })
    }
}

pub(super) fn resolve_open_child(
    req: &OpenChildRequest<'_>,
    world @ (_, cases): EffectWorld<'_>,
    validators: &ValidatorRegistry,
    policy: ChildOpenPolicy<'_>,
) -> Result<OpenChildResolution, EffectProblem> {
    let (protocol, under, for_role, scope_field, data_map) = req.effect;
    let (attach_parent_id, attach_spec, attach_proto) =
        resolve_attach_parent((req.case_id, req.proto), (protocol, under), world, req.spec)?;
    let evaluated = eval_child_data(data_map, (req.case_id, req.case_data), req.input)?;
    let target = ChildOpenTarget {
        parent: Some((attach_spec, attach_proto)),
        protocol,
        for_role,
        scope_field,
    };
    let resolved = resolve_child_for_candidates(
        &target,
        &evaluated,
        cases,
        (attach_spec, validators),
        policy,
    )?;
    Ok(match resolved {
        Some((spec_version, data, scope)) => OpenChildResolution::Resolved(ResolvedOpenChild {
            attach_parent_id,
            spec_version,
            data,
            scope,
        }),
        None => OpenChildResolution::Deferred,
    })
}

pub(super) fn step_open_child_problem(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (case_id, step): (&CaseId, &StepSpec),
    input: OpenChildInput<'_>,
    validators: &ValidatorRegistry,
    policy: Option<ChildOpenPolicy<'_>>,
) -> Option<EffectProblem> {
    let rec = table.cases.get(case_id)?;
    let spec = artifacts.get(&rec.snapshot.spec_version)?;
    let proto = spec.protocols().get(&rec.snapshot.protocol)?;
    let policy = policy.unwrap_or_else(|| table.child_open_policy(artifacts));
    for effect in &step.then {
        let EffectSpec::OpenChild {
            protocol,
            under,
            for_role,
            seat_scope_from_field,
            data_map,
        } = effect
        else {
            continue;
        };
        let req = OpenChildRequest {
            case_id,
            spec,
            proto,
            case_data: &rec.snapshot.data,
            effect: (
                protocol,
                under.as_ref(),
                for_role,
                seat_scope_from_field.as_deref(),
                data_map,
            ),
            input,
        };
        if let Err(problem) =
            resolve_open_child(&req, (artifacts, &table.cases), validators, policy)
        {
            return Some(problem);
        }
    }
    None
}

pub(super) fn step_open_child_blocked(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    target: (&CaseId, &StepSpec),
    validators: &ValidatorRegistry,
) -> bool {
    matches!(
        step_open_child_problem(world, target, OpenChildInput::PreAnswer, validators, None),
        Some(problem)
            if !matches!(
                problem,
                EffectProblem::ChildOpen(OpenDataProblem::PredecessorNotClosed(_))
            )
    )
}

fn resolve_under_ancestor<'a>(
    (case_id, protocol, target_proto): (&CaseId, &ProtocolName, &ProtocolName),
    (artifacts, cases): EffectWorld<'a>,
) -> Result<AttachTarget<'a>, String> {
    let ancestor = find_open_ancestor(cases, case_id, target_proto)
        .ok_or_else(|| format!("no open ancestor of protocol {target_proto}"))?;
    let attach_spec = artifacts
        .get(&ancestor.snapshot.spec_version)
        .ok_or_else(|| format!("missing spec artifact {}", ancestor.snapshot.spec_version))?;
    let attach_proto = attach_spec
        .protocols()
        .get(&ancestor.snapshot.protocol)
        .ok_or_else(|| format!("unknown protocol {}", ancestor.snapshot.protocol))?;
    if !attach_proto.children.contains(protocol) {
        return Err(format!(
            "{protocol} is not a declared child of {} on {}",
            ancestor.snapshot.protocol, ancestor.snapshot.id
        ));
    }
    Ok((ancestor.snapshot.id.clone(), attach_spec, attach_proto))
}

fn resolve_attach_parent<'a>(
    (parent_case_id, parent_proto): (&CaseId, &'a ProtocolSpec),
    (protocol, under): (&ProtocolName, Option<&ProtocolName>),
    world: EffectWorld<'a>,
    spec: &'a CasesSpec,
) -> Result<AttachTarget<'a>, EffectProblem> {
    let Some(target_proto) = under else {
        return Ok((parent_case_id.clone(), spec, parent_proto));
    };
    resolve_under_ancestor((parent_case_id, protocol, target_proto), world)
        .map_err(EffectProblem::Unjustified)
}

fn build_open_child(
    (parent_step, ctx): (&StepName, &EffectContext<'_>),
    effect @ (protocol, _, for_role, _, _): ChildSpecTuple<'_>,
    world: EffectWorld<'_>,
    (spec, validators, policy): (&CasesSpec, &ValidatorRegistry, ChildOpenPolicy<'_>),
) -> Result<PendingEffect, EffectProblem> {
    let req = OpenChildRequest {
        case_id: ctx.case_id,
        spec,
        proto: ctx.proto,
        case_data: ctx.case_data,
        effect,
        input: OpenChildInput::Full(ctx.batch_answer),
    };
    let OpenChildResolution::Resolved(resolved) =
        resolve_open_child(&req, world, validators, policy)?
    else {
        return Err(EffectProblem::Unjustified(String::from(
            "child open data could not be resolved",
        )));
    };
    Ok(PendingEffect::OpenChild {
        spec_version: resolved.spec_version,
        parent_case_id: ctx.case_id.clone(),
        attach_parent_id: resolved.attach_parent_id,
        parent_step: parent_step.clone(),
        protocol: protocol.clone(),
        for_role: for_role.clone(),
        scope: resolved.scope,
        data: resolved.data,
    })
}

fn build_emit_message(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    emit: EmitSpecTuple<'_>,
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<PendingEffect, String> {
    let from_role =
        derive_step_effect_from_role(ctx.batch_answer, ctx.batch_message, ctx.case_for_role);
    let causal = ctx.batch_answer.map(CausalMeta::from_answer);
    build_emit_message_with(
        (ctx.case_id, &step.name, from_role),
        (ctx.case_data, ctx.batch_answer, causal),
        emit,
        (spec, validators),
    )
}

type EvalEnv<'a> = (&'a DataMap, Option<&'a BatchAnswer>, Option<CausalMeta<'a>>);

fn build_emit_message_with(
    (case_id, step, from_role): (&CaseId, &StepName, Option<RoleName>),
    (case_data, ans, causal): EvalEnv<'_>,
    (kind, to_role, payload_map): EmitSpecTuple<'_>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<PendingEffect, String> {
    let decl = spec
        .messages()
        .get(kind)
        .ok_or_else(|| format!("unknown message kind {kind}"))?;
    let payload = eval_arg_map_with(payload_map, (case_id, case_data), ans, causal)?;
    let errs = validate_data_map(&decl.payload_schema, &payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(join_display(errs));
    }
    Ok(PendingEffect::EmitMessage {
        case_id: case_id.clone(),
        step: step.clone(),
        from_role,
        to_role: to_role.clone(),
        message_kind: kind.clone(),
        rendered: decl.parsed_template.render_with_validators(
            &payload,
            &decl.payload_schema,
            spec.schemas(),
            validators,
        )?,
        payload,
    })
}

fn build_call_action(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    action_args: (&ActionId, &BTreeMap<String, ArgValue>),
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<PendingEffect, String> {
    let causal = ctx.batch_answer.map(CausalMeta::from_answer);
    build_call_action_with(
        (ctx.case_id, &step.name),
        (ctx.case_data, ctx.batch_answer, causal),
        action_args,
        (spec, validators),
    )
}

fn build_call_action_with(
    (case_id, step): (&CaseId, &StepName),
    (case_data, ans, causal): EvalEnv<'_>,
    (action, args): (&ActionId, &BTreeMap<String, ArgValue>),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<PendingEffect, String> {
    let decl = spec
        .actions()
        .get(action)
        .ok_or_else(|| format!("unknown action {action}"))?;
    let evaluated = eval_arg_map_with(args, (case_id, case_data), ans, causal)?;
    let errs = validate_data_map(&decl.input_schema, &evaluated, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(join_display(errs));
    }
    Ok(PendingEffect::CallAction {
        case_id: case_id.clone(),
        step: step.clone(),
        action: action.clone(),
        args: evaluated,
    })
}
