use super::computed::{
    CaseField, CauseField, CheckKind, EvaluatorId, RoleSeatLabels, SeatField, SeatLabel,
};
use super::grants::{RawGranteeGrants, convert_roster_grants};
use super::ids::{
    ActionId, BoundName, CasesHash, CheckId, ClassName, FieldName, LabelKey, LabelValue,
    MessageKindName, ObserverId, ProtocolName, RoleName, RosterHash, SchemaName, SlotLimit,
    SlotName, StateName, StepName, UpcasterId, is_identifier,
};
use super::jcs::{ExactJson, JsonInteger};
use super::problems::NonEmptyVec;
use super::schema::{TypeSchema, decode_type_schema};
use super::spec::{
    ActionDecl, CasesSpec, CasesSpecParts, CheckDecl, CheckObserveDecl, ClassDecl, HooksDecl,
    RoleBinding, RosterSpec, SeatBinding, SpecProblem, SpecProblemKind,
};
use super::spec_protocol::{
    AckDecl, ArgValue, AuthorizationTarget, BoundByField, BoundLimit, BoundSpec, BriefPiece,
    ChildFilter, ChildrenCondition, DisplaySectionSpec, DisplaySpec, DurationMs, EffectSpec,
    EngineManagedFieldPolicy, FinalStateName, ManagedFieldSource, MessageDecl, MessageField,
    MissAction, MissArg, MissPolicy, NeedSpec, ParentNeed, ParentOp, ProtocolSpec,
    RecordDataSource, RecordMode, RoleProtocolBriefSpec, SectionArg, StepBound, StepSpec, ViewKind,
    ViewPolicy, WithdrawSpec,
};
use super::template::{GuideTemplate, ParsedTemplate};
use core::num::NonZeroU64;
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::{BTreeMap, BTreeSet};

fn map_views(raw: BTreeMap<RoleName, RawViewPolicy>) -> BTreeMap<RoleName, ViewPolicy> {
    BTreeMap::from_iter(raw.into_iter().map(|(k, v)| (k, convert_view_policy(&v))))
}

type RoleProtocolBriefs = BTreeMap<RoleName, BTreeMap<ProtocolName, RoleProtocolBriefSpec>>;

type RoleDecls = (
    BTreeMap<RoleName, ViewPolicy>,
    BTreeMap<RoleName, RoleSeatLabels>,
    BTreeMap<RoleName, GuideTemplate>,
    BTreeMap<RoleName, Vec<BriefPiece>>,
    RoleProtocolBriefs,
);

fn map_roles(raw: BTreeMap<RoleName, RawRoleDecl>) -> Result<RoleDecls, Vec<SpecProblem>> {
    let mut views = BTreeMap::new();
    let mut labels = BTreeMap::new();
    let mut guides = BTreeMap::new();
    let mut briefs = BTreeMap::new();
    let mut proto_briefs = BTreeMap::new();
    for (role, decl) in raw {
        let view = convert_view_policy(&RawViewPolicy {
            view: decl.view,
            include_predecessor: decl.include_predecessor,
        });
        let set = decl
            .seat_labels
            .into_iter()
            .map(|(key, values)| (key, values.into_iter().collect::<BTreeSet<_>>()))
            .collect();
        views.insert(role.clone(), view);
        labels.insert(role.clone(), RoleSeatLabels::new(set));
        if let Some(guide) = decl.guide {
            guides.insert(role.clone(), GuideTemplate::unparsed(guide));
        }
        match decl.brief {
            Some(RawRoleBrief::Pieces(pieces)) => {
                briefs.insert(role, pieces);
            }
            Some(RawRoleBrief::Protocols(map)) => {
                let converted = convert_role_protocol_briefs(&role, map)?;
                proto_briefs.insert(role, converted);
            }
            None => {}
        }
    }
    Ok((views, labels, guides, briefs, proto_briefs))
}

type ProtocolBriefMap = BTreeMap<ProtocolName, RoleProtocolBriefSpec>;

fn convert_role_protocol_briefs(
    role: &RoleName,
    raw: BTreeMap<ProtocolName, RawProtocolBriefDecl>,
) -> Result<ProtocolBriefMap, Vec<SpecProblem>> {
    try_map(raw, |pname, decl| {
        let base = format!("roles.{role}.brief.{pname}");
        let sections = convert_display_sections(decl.sections, &format!("{base}.sections"))?;
        Ok(RoleProtocolBriefSpec {
            fields: decl.fields,
            sections,
        })
    })
}

fn convert_display(raw: RawDisplayDecl, path: &str) -> Result<DisplaySpec, SpecProblem> {
    let sections = convert_display_sections(raw.sections, &format!("{path}.sections"))?;
    Ok(DisplaySpec {
        title: raw.title.map(GuideTemplate::unparsed),
        prompt: raw.prompt.map(GuideTemplate::unparsed),
        link: raw.link.map(GuideTemplate::unparsed),
        fields: raw.fields,
        sections,
    })
}

fn convert_display_sections(
    raw: Vec<RawDisplaySectionDecl>,
    path: &str,
) -> Result<Vec<DisplaySectionSpec>, SpecProblem> {
    raw.into_iter()
        .enumerate()
        .map(|(i, sec)| convert_display_section(sec, &format!("{path}[{i}]")))
        .collect()
}

fn convert_display_section(
    raw: RawDisplaySectionDecl,
    path: &str,
) -> Result<DisplaySectionSpec, SpecProblem> {
    if !is_identifier(&raw.view) {
        return Err(wire_err(
            &format!("{path}.view"),
            format!("invalid view identifier {:?}", raw.view),
        ));
    }
    let mut args = BTreeMap::new();
    for (k, v) in raw.args {
        args.insert(
            k.clone(),
            convert_section_arg(v, &format!("{path}.args.{k}"))?,
        );
    }
    let limit = raw
        .limit
        .map(|n| {
            NonZeroU64::new(n)
                .ok_or_else(|| wire_err(&format!("{path}.limit"), "section limit must be >= 1"))
        })
        .transpose()?;
    Ok(DisplaySectionSpec {
        view: raw.view,
        args,
        show: raw.show,
        limit,
    })
}

fn convert_section_arg(raw: RawSectionArg, path: &str) -> Result<SectionArg, SpecProblem> {
    match raw {
        RawSectionArg::Token(tok) if tok == "$case" => Ok(SectionArg::Case),
        RawSectionArg::Token(tok) if tok == "$parent" => Ok(SectionArg::Parent),
        RawSectionArg::Token(tok) => Err(wire_err(
            path,
            format!(
                "unknown section arg {tok:?}; expected \"$case\", \"$parent\", or {{\"$field\": \"<name>\"}}"
            ),
        )),
        RawSectionArg::Field { field } => Ok(SectionArg::Field(field)),
    }
}

fn convert_seat_label(raw: RawSeatLabel, path: &str) -> Result<SeatLabel, SpecProblem> {
    SeatLabel::new(raw.key, raw.values.into_iter().collect()).ok_or_else(|| {
        wire_err(
            &format!("{path}.values"),
            "seatLabel needs at least one value",
        )
    })
}

type MapRes<K, V> = Result<BTreeMap<K, V>, Vec<SpecProblem>>;

fn try_map<K: Ord, R, V>(
    raw: BTreeMap<K, R>,
    f: impl Fn(&K, R) -> Result<V, SpecProblem>,
) -> MapRes<K, V> {
    raw.into_iter()
        .map(|(k, v)| f(&k, v).map(|val| (k, val)).map_err(|p| vec![p]))
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawSpec {
    #[serde(rename = "format")]
    _format: String,
    #[serde(default, rename = "profile")]
    _profile: Option<String>,
    name: String,
    #[serde(rename = "schemas")]
    _schemas: IgnoredAny,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, RawRoleDecl>,
    checks: BTreeMap<CheckId, RawCheckDecl>,
    actions: BTreeMap<ActionId, ActionDecl>,
    messages: BTreeMap<MessageKindName, RawMessage>,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, RawProtocol>,
    #[serde(default)]
    hooks: HooksDecl,
    #[serde(default)]
    roster: RawRoster,
    #[serde(default, rename = "rules")]
    _rules: IgnoredAny,
    #[serde(default, rename = "governedBy")]
    _governed_by: IgnoredAny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCheckDecl {
    input: SchemaName,
    evaluator: Option<EvaluatorId>,
    #[serde(rename = "observe")]
    _observe: Option<IgnoredAny>,
    #[serde(default)]
    advisory: bool,
    guide: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    payload: SchemaName,
    template: String,
    #[serde(rename = "ack")]
    _ack: IgnoredAny,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawViewPolicy {
    view: ViewKind,
    #[serde(default)]
    include_predecessor: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawSectionArg {
    Token(String),
    Field {
        #[serde(rename = "$field")]
        field: FieldName,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplaySectionDecl {
    view: String,
    #[serde(default)]
    args: BTreeMap<String, RawSectionArg>,
    show: Option<Vec<String>>,
    limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplayDecl {
    title: Option<String>,
    prompt: Option<String>,
    link: Option<String>,
    #[serde(default)]
    fields: Vec<FieldName>,
    #[serde(default)]
    sections: Vec<RawDisplaySectionDecl>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProtocolBriefDecl {
    #[serde(default)]
    fields: Vec<FieldName>,
    #[serde(default)]
    sections: Vec<RawDisplaySectionDecl>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawRoleBrief {
    Pieces(Vec<BriefPiece>),
    Protocols(BTreeMap<ProtocolName, RawProtocolBriefDecl>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRoleDecl {
    view: ViewKind,
    #[serde(default)]
    include_predecessor: bool,
    #[serde(default)]
    seat_labels: BTreeMap<LabelKey, Vec<LabelValue>>,
    guide: Option<String>,
    brief: Option<RawRoleBrief>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSeatLabel {
    key: LabelKey,
    values: Vec<LabelValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawEngineManagedFieldPolicy {
    #[serde(rename = "default")]
    _default: Option<IgnoredAny>,
    digest_of: Option<FieldName>,
    #[serde(rename = "byField")]
    _by_field: Option<IgnoredAny>,
    from_predecessor: Option<FieldName>,
    #[serde(default)]
    allow_from_parent_effect: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawProtocol {
    order_by: Option<String>,
    states: Vec<StateName>,
    start: StateName,
    #[serde(rename = "final")]
    final_states: Vec<StateName>,
    #[serde(default)]
    standing: Vec<StateName>,
    #[serde(default)]
    slots: BTreeMap<SlotName, Vec<StateName>>,
    data: SchemaName,
    open_data: Option<SchemaName>,
    #[serde(default)]
    engine_managed_fields: BTreeMap<String, RawEngineManagedFieldPolicy>,
    predecessor_field: Option<String>,
    predecessor_protocol: Option<ProtocolName>,
    #[serde(default)]
    role_views: BTreeMap<RoleName, RawViewPolicy>,
    brief: Option<Vec<BriefPiece>>,
    #[serde(default)]
    role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    display: Option<RawDisplayDecl>,
    guide: Option<String>,
    children: Vec<ProtocolName>,
    #[serde(default, rename = "bounds")]
    _bounds: Option<IgnoredAny>,
    #[serde(default, rename = "acks")]
    _acks: Option<IgnoredAny>,
    steps: Vec<RawStep>,
    #[serde(default)]
    withdraw: Option<RawWithdraw>,
    upcaster: Option<UpcasterId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWithdraw {
    roles: Vec<RoleName>,
    states: Option<Vec<StateName>>,
    #[serde(default)]
    then: Vec<RawEffect>,
    guide: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    #[serde(default)]
    order: Option<FieldName>,
    name: StepName,
    from: StateName,
    to: StateName,
    needs: Vec<RawNeed>,
    then: Vec<RawEffect>,
    #[serde(rename = "bound")]
    _bound: Option<IgnoredAny>,
    #[serde(default)]
    optional: bool,
    guide: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RawChildrenCondition {
    Ended,
    State,
    EndedIn,
    AnyEndedIn,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawChildFilter {
    child_field: FieldName,
    parent_field: FieldName,
}

impl RawParentNeed {
    fn admit(self) -> ParentNeed {
        ParentNeed::new_admitted(self.parent_field, self.op, self.child_field)
    }
}

const fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum RawNeed {
    Check {
        check: CheckId,
        #[serde(rename = "args")]
        _args: IgnoredAny,
        #[serde(default = "default_true")]
        expect: bool,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    Any {
        of: Vec<Self>,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    Answer {
        roles: Vec<RoleName>,
        shape: SchemaName,
        variants: Option<Vec<String>>,
        seat_label: Option<RawSeatLabel>,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    Authorization {
        class: Option<ClassName>,
        class_from_case_field: Option<String>,
        #[serde(default)]
        allowed_classes: Vec<ClassName>,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    Children(RawChildrenNeed),
    Message {
        message_kind: MessageKindName,
        from_roles: Vec<RoleName>,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    BoundReached {
        step: StepName,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    CasesEnded {
        field: FieldName,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
    Parent(RawParentNeed),
    Slot {
        slot: SlotName,
        #[serde(rename = "guide")]
        _guide: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawChildrenNeed {
    protocol: Option<ProtocolName>,
    condition: RawChildrenCondition,
    state: Option<StateName>,
    states: Option<Vec<StateName>>,
    #[serde(rename = "where")]
    filter: Option<RawChildFilter>,
    allow_empty: bool,
    replacements: Option<FieldName>,
    #[serde(rename = "guide")]
    _guide: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawParentNeed {
    parent_field: FieldName,
    op: ParentOp,
    child_field: FieldName,
    #[serde(rename = "guide")]
    _guide: Option<String>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum RawEffect {
    RecordData {
        mode: RecordMode,
        target_field: String,
        from_answer_field: Option<String>,
        #[serde(rename = "value")]
        _value: Option<IgnoredAny>,
        #[serde(rename = "valueMap")]
        _value_map: Option<IgnoredAny>,
    },
    OpenChild {
        protocol: ProtocolName,
        #[serde(default)]
        under: Option<ProtocolName>,
        for_role: RoleName,
        seat_scope_from_field: Option<String>,
        #[serde(rename = "dataMap")]
        _data_map: IgnoredAny,
    },
    EmitMessage {
        message_kind: MessageKindName,
        to_role: RoleName,
        #[serde(default, rename = "payloadMap")]
        _payload_map: Option<IgnoredAny>,
    },
    CallAction {
        action: ActionId,
        #[serde(rename = "args")]
        _args: IgnoredAny,
    },
    CancelChildren {
        #[serde(rename = "reason")]
        _reason: IgnoredAny,
    },
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRoster {
    seating: BTreeMap<RoleName, SeatBinding>,
    #[serde(default)]
    bindings: BTreeMap<RoleName, RoleBinding>,
    caps: BTreeMap<String, f64>,
    spend_cap_usd: Option<f64>,
    grants: BTreeMap<String, RawGranteeGrants>,
    #[serde(default, rename = "slots")]
    _slots: Option<IgnoredAny>,
}

fn wire_err(path: &str, msg: impl Into<String>) -> SpecProblem {
    SpecProblem::new(path, msg, SpecProblemKind::SchemaViolation)
}

pub(super) type BuiltSpec = (CasesSpec, RosterSpec);

pub(super) type HashParts = (String, CasesHash, String, RosterHash);

pub(super) fn convert_raw_spec(
    raw: RawSpec,
    exact: &ExactJson,
    (canonical_cases_json, cases_hash, canonical_roster_json, roster_hash): HashParts,
) -> Result<BuiltSpec, Vec<SpecProblem>> {
    let schemas = decode_exact_schemas(exact.get("schemas"))?;
    let exact_protos = exact.get("protocols");
    let protocols = try_map(raw.protocols, |k, v| {
        convert_protocol(k, v, exact_protos.and_then(|p| p.get(k.as_str())))
    })?;
    let exact_checks = exact.get("checks");
    let checks = try_map(raw.checks, |k, v| {
        convert_check(k, v, exact_checks.and_then(|c| c.get(k.as_str())))
    })?;
    let messages = convert_messages(raw.messages, exact.get("messages"))?;
    let (roles, role_seat_labels, role_guides, role_briefs, role_protocol_briefs) =
        map_roles(raw.roles)?;
    let cases = CasesSpec::from_parts(CasesSpecParts {
        name: raw.name,
        schemas,
        roles,
        role_seat_labels,
        role_guides,
        role_briefs,
        role_protocol_briefs,
        classes: raw.classes,
        checks,
        actions: raw.actions,
        messages,
        root: raw.root,
        protocols,
        hooks: raw.hooks,
        canonical_cases_json,
        cases_hash,
    });
    let roster = RosterSpec {
        seating: raw.roster.seating,
        bindings: raw.roster.bindings,
        caps: raw.roster.caps,
        spend_cap_usd: raw.roster.spend_cap_usd,
        grants: convert_roster_grants(raw.roster.grants)?,
        slots: convert_roster_slots(exact.get("roster"))?,
        canonical_roster_json,
        roster_hash,
    };
    Ok((cases, roster))
}

type MessageDeclMap = BTreeMap<MessageKindName, MessageDecl>;

fn convert_messages(
    raw: BTreeMap<MessageKindName, RawMessage>,
    exact_msgs: Option<&ExactJson>,
) -> Result<MessageDeclMap, Vec<SpecProblem>> {
    try_map(raw, |k, v| {
        let path = format!("messages.{k}.ack");
        let ack = exact_msgs.and_then(|m| m.get(k.as_str())?.get("ack"));
        Ok(MessageDecl {
            payload_schema: v.payload,
            template: v.template,
            parsed_template: ParsedTemplate::uninitialized(),
            ack: convert_ack(ack, &path)?,
        })
    })
}

type SlotLimits = BTreeMap<SlotName, SlotLimit>;

fn convert_roster_slots(exact_roster: Option<&ExactJson>) -> Result<SlotLimits, Vec<SpecProblem>> {
    let Some(raw_slots) = exact_roster.and_then(|r| r.get("slots")) else {
        return Ok(BTreeMap::new());
    };
    let map = raw_slots
        .as_object()
        .ok_or_else(|| vec![wire_err("roster.slots", "slots must be an object")])?;
    let mut out = BTreeMap::new();
    for (name_raw, val) in map {
        let spath = format!("roster.slots.{name_raw}");
        let name = SlotName::new(name_raw).map_err(|e| vec![wire_err(&spath, e.to_string())])?;
        let limit = SlotLimit::from_exact(val).ok_or_else(|| {
            vec![wire_err(
                &spath,
                "slot capacity must be a positive safe integer or {limit, reserved} with 0 <= reserved <= limit",
            )]
        })?;
        out.insert(name, limit);
    }
    Ok(out)
}

fn convert_check(
    cid: &CheckId,
    raw: RawCheckDecl,
    exact_check: Option<&ExactJson>,
) -> Result<CheckDecl, SpecProblem> {
    let exact_obs = exact_check.and_then(|c| c.get("observe"));
    if raw.evaluator.is_some() && exact_obs.is_some() {
        return Err(wire_err(
            &format!("checks.{cid}.observe"),
            "check cannot declare both evaluator and observe",
        ));
    }
    let observe = exact_obs
        .map(|obs| convert_check_observe(obs, &format!("checks.{cid}.observe")))
        .transpose()?;
    Ok(CheckDecl {
        input_schema: raw.input,
        kind: CheckKind::from_evaluator(raw.evaluator),
        observe,
        advisory: raw.advisory,
        guide: raw.guide.map(GuideTemplate::unparsed),
    })
}

fn convert_check_observe(exact: &ExactJson, path: &str) -> Result<CheckObserveDecl, SpecProblem> {
    let obj = exact
        .as_object()
        .ok_or_else(|| wire_err(path, "observe must be an object"))?;
    let obs_raw = obj
        .get("observer")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| wire_err(&format!("{path}.observer"), "missing observer"))?;
    let observer = ObserverId::new(obs_raw)
        .map_err(|err| wire_err(&format!("{path}.observer"), err.to_string()))?;
    let params = obj
        .get("params")
        .and_then(ExactJson::as_object)
        .ok_or_else(|| wire_err(&format!("{path}.params"), "params must be an object"))?
        .clone();
    validate_observe_refs(
        &ExactJson::Object(params.clone()),
        &format!("{path}.params"),
    )?;
    Ok(CheckObserveDecl { observer, params })
}

fn validate_observe_refs(value: &ExactJson, path: &str) -> Result<(), SpecProblem> {
    match value {
        ExactJson::Object(map) => {
            if let Some(target) = map.get("$check") {
                if map.len() != 1 {
                    return Err(wire_err(
                        path,
                        "$check reference must be a single-key object",
                    ));
                }
                if target.as_str().is_none_or(str::is_empty) {
                    return Err(wire_err(
                        &format!("{path}.$check"),
                        "$check reference must name a non-empty check input field",
                    ));
                }
                return Ok(());
            }
            for (key, val) in map {
                validate_observe_refs(val, &format!("{path}.{key}"))?;
            }
        }
        ExactJson::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                validate_observe_refs(item, &format!("{path}[{idx}]"))?;
            }
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {}
    }
    Ok(())
}

const fn convert_view_policy(raw: &RawViewPolicy) -> ViewPolicy {
    let policy = ViewPolicy::new(raw.view);
    if raw.include_predecessor {
        policy.with_predecessor()
    } else {
        policy
    }
}

fn convert_protocol(
    pname: &ProtocolName,
    raw: RawProtocol,
    exact_proto: Option<&ExactJson>,
) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
    let bounds = convert_protocol_bounds(exact_proto, &ppath)?;
    let steps = convert_protocol_steps(raw.steps, exact_proto, &ppath)?;
    let engine_managed_fields =
        convert_managed_fields(raw.engine_managed_fields, exact_proto, &ppath)?;
    let acks = convert_protocol_acks(exact_proto, &ppath)?;
    let exact_w = exact_proto.and_then(|p| p.get("withdraw"));
    let withdraw = raw
        .withdraw
        .map(|w| convert_withdraw(w, exact_w, &format!("{ppath}.withdraw")))
        .transpose()?;
    let display = raw
        .display
        .map(|d| convert_display(d, &format!("{ppath}.display")))
        .transpose()?;
    Ok(ProtocolSpec {
        order_by: raw.order_by,
        states: raw.states,
        start: raw.start,
        final_states: raw.final_states,
        standing_states: raw.standing,
        slots: raw.slots,
        data_schema: raw.data,
        open_data: raw.open_data,
        engine_managed_fields,
        predecessor_field: raw.predecessor_field,
        predecessor_protocol: raw.predecessor_protocol,
        role_views: map_views(raw.role_views),
        brief: raw.brief,
        role_briefs: raw.role_briefs,
        display,
        guide: raw.guide.map(GuideTemplate::unparsed),
        children: raw.children,
        bounds,
        steps,
        withdraw,
        role_answer_shapes: BTreeMap::new(),
        deciding_states: BTreeSet::new(),
        linked_bounds: BTreeSet::new(),
        acks,
        upcaster: raw.upcaster,
    })
}

fn convert_protocol_steps(
    raw_steps: Vec<RawStep>,
    exact_proto: Option<&ExactJson>,
    ppath: &str,
) -> Result<Vec<StepSpec>, SpecProblem> {
    let exact_steps = exact_proto.and_then(|p| p.get("steps")?.as_array());
    raw_steps
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            convert_step(
                s,
                exact_steps.and_then(|a| a.get(i)),
                &format!("{ppath}.steps[{i}]"),
            )
        })
        .collect()
}

fn convert_withdraw(
    raw: RawWithdraw,
    exact: Option<&ExactJson>,
    wpath: &str,
) -> Result<WithdrawSpec, SpecProblem> {
    let roles = NonEmptyVec::from_vec(raw.roles).ok_or_else(|| {
        wire_err(
            &format!("{wpath}.roles"),
            "withdraw roles must not be empty",
        )
    })?;
    let exact_then = exact.and_then(|w| w.get("then")?.as_array());
    let then = raw
        .then
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            convert_effect(
                e,
                exact_then.and_then(|a| a.get(i)),
                &format!("{wpath}.then[{i}]"),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(WithdrawSpec {
        roles,
        states: raw.states,
        then,
        guide: raw.guide.map(GuideTemplate::unparsed),
    })
}

fn convert_protocol_acks(
    exact_proto: Option<&ExactJson>,
    ppath: &str,
) -> Result<BTreeMap<MessageKindName, AckDecl>, SpecProblem> {
    let Some(map) = exact_proto
        .and_then(|p| p.get("acks"))
        .and_then(ExactJson::as_object)
    else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (kind_raw, val) in map {
        let apath = format!("{ppath}.acks.{kind_raw}");
        let kind = MessageKindName::new(kind_raw).map_err(|e| wire_err(&apath, e.to_string()))?;
        out.insert(kind, convert_ack(Some(val), &apath)?);
    }
    Ok(out)
}

fn convert_ack(exact: Option<&ExactJson>, path: &str) -> Result<AckDecl, SpecProblem> {
    let obj = exact
        .and_then(ExactJson::as_object)
        .ok_or_else(|| wire_err(path, "ack must be an object"))?;
    let kind = obj.get("kind").and_then(ExactJson::as_str);
    if kind == Some("none") {
        return Ok(AckDecl::None);
    }
    let within = obj
        .get("within")
        .and_then(JsonInteger::from_exact)
        .and_then(DurationMs::from_json_integer)
        .ok_or_else(|| {
            wire_err(
                &format!("{path}.within"),
                "within must be a positive integer",
            )
        })?;
    let on_miss = convert_miss_policy(obj.get("onMiss"), &format!("{path}.onMiss"))?;
    match kind {
        Some("read") => Ok(AckDecl::Read { within, on_miss }),
        Some("answer") => {
            let shape = obj
                .get("shape")
                .and_then(ExactJson::as_str)
                .ok_or_else(|| wire_err(&format!("{path}.shape"), "missing shape"))?;
            let shape = SchemaName::new(shape)
                .map_err(|e| wire_err(&format!("{path}.shape"), e.to_string()))?;
            Ok(AckDecl::Answer {
                shape,
                within,
                on_miss,
            })
        }
        _ => Err(wire_err(&format!("{path}.kind"), "unknown ack kind")),
    }
}

fn convert_miss_policy(exact: Option<&ExactJson>, path: &str) -> Result<MissPolicy, SpecProblem> {
    let items = exact
        .and_then(ExactJson::as_array)
        .ok_or_else(|| wire_err(path, "onMiss must be an array"))?;
    let actions = items
        .iter()
        .enumerate()
        .map(|(i, a)| convert_miss_action(a, &format!("{path}[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    MissPolicy::new(actions).ok_or_else(|| wire_err(path, "onMiss must not be empty"))
}

fn convert_miss_action(exact: &ExactJson, path: &str) -> Result<MissAction, SpecProblem> {
    let field = |k: &str| exact.get(k).and_then(ExactJson::as_str);
    match field("kind") {
        Some("redeliver") => Ok(MissAction::Redeliver),
        Some("open") => {
            let protocol = ProtocolName::new(field("protocol").unwrap_or_default())
                .map_err(|e| wire_err(&format!("{path}.protocol"), e.to_string()))?;
            let for_role = RoleName::new(field("forRole").unwrap_or_default())
                .map_err(|e| wire_err(&format!("{path}.forRole"), e.to_string()))?;
            let mut data_map = BTreeMap::new();
            for (k, v) in exact
                .get("dataMap")
                .and_then(ExactJson::as_object)
                .into_iter()
                .flatten()
            {
                data_map.insert(
                    k.clone(),
                    convert_miss_arg(v, &format!("{path}.dataMap.{k}"))?,
                );
            }
            Ok(MissAction::Open {
                protocol,
                for_role,
                data_map,
            })
        }
        _ => Err(wire_err(&format!("{path}.kind"), "unknown miss action")),
    }
}

fn convert_miss_arg(exact: &ExactJson, path: &str) -> Result<MissArg, SpecProblem> {
    if let Some(lit) = exact.get("$literal") {
        return Ok(MissArg::Literal(lit.clone()));
    }
    exact
        .get("$message")
        .and_then(ExactJson::as_str)
        .and_then(MessageField::parse)
        .map(MissArg::Message)
        .ok_or_else(|| {
            wire_err(
                path,
                "expected {\"$message\": id|kind|toRole|case} or {\"$literal\": v}",
            )
        })
}

fn convert_managed_fields(
    raw: BTreeMap<String, RawEngineManagedFieldPolicy>,
    exact_proto: Option<&ExactJson>,
    ppath: &str,
) -> Result<BTreeMap<String, EngineManagedFieldPolicy>, SpecProblem> {
    let exact_managed = exact_proto
        .and_then(|p| p.get("engineManagedFields"))
        .and_then(ExactJson::as_object);
    let mut out = BTreeMap::new();
    for (k, policy) in raw {
        let fpath = format!("{ppath}.engineManagedFields.{k}");
        let exact_f = exact_managed.and_then(|m| m.get(&k));
        let source = match policy.digest_of {
            Some(field) => {
                convert_digest_of(field, policy.from_predecessor.as_ref(), exact_f, &fpath)?
            }
            None => convert_managed_source(policy.from_predecessor, exact_f, &fpath)?,
        };
        out.insert(
            k,
            EngineManagedFieldPolicy {
                source,
                allow_from_parent_effect: policy.allow_from_parent_effect,
            },
        );
    }
    Ok(out)
}

fn convert_digest_of(
    field: FieldName,
    from_pred: Option<&FieldName>,
    exact_f: Option<&ExactJson>,
    fpath: &str,
) -> Result<ManagedFieldSource, SpecProblem> {
    let other = exact_f.is_some_and(|f| f.get("default").is_some() || f.get("byField").is_some());
    if other || from_pred.is_some() {
        return Err(wire_err(
            fpath,
            "digestOf excludes default, byField and fromPredecessor",
        ));
    }
    Ok(ManagedFieldSource::DigestOf(field))
}

fn convert_managed_source(
    from_pred: Option<FieldName>,
    exact_f: Option<&ExactJson>,
    fpath: &str,
) -> Result<ManagedFieldSource, SpecProblem> {
    let default = exact_f.and_then(|f| f.get("default")).cloned();
    let by_field = exact_f.and_then(|f| f.get("byField"));
    if let Some(bf) = by_field {
        if from_pred.is_some() {
            return Err(wire_err(
                fpath,
                "cannot combine byField and fromPredecessor",
            ));
        }
        let def = default
            .ok_or_else(|| wire_err(&format!("{fpath}.default"), "byField requires default"))?;
        return convert_managed_by_field(bf, def, &format!("{fpath}.byField"));
    }
    if let Some(fp) = from_pred {
        if default.is_some() {
            return Err(wire_err(
                &format!("{fpath}.default"),
                "fromPredecessor forbids default",
            ));
        }
        return Ok(ManagedFieldSource::FromPredecessor(fp));
    }
    Ok(default.map_or(ManagedFieldSource::Unsourced, ManagedFieldSource::Default))
}

fn convert_managed_by_field(
    bf: &ExactJson,
    default: ExactJson,
    path: &str,
) -> Result<ManagedFieldSource, SpecProblem> {
    let field_raw = bf
        .get("field")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| wire_err(&format!("{path}.field"), "missing byField.field"))?;
    let field =
        FieldName::new(field_raw).map_err(|e| wire_err(&format!("{path}.field"), e.to_string()))?;
    let values = bf
        .get("values")
        .and_then(ExactJson::as_object)
        .ok_or_else(|| wire_err(&format!("{path}.values"), "missing byField.values"))?
        .clone();
    Ok(ManagedFieldSource::ByField {
        field,
        values,
        default,
    })
}

fn convert_protocol_bounds(
    exact_proto: Option<&ExactJson>,
    ppath: &str,
) -> Result<BTreeMap<BoundName, BoundSpec>, SpecProblem> {
    let Some(map) = exact_proto
        .and_then(|p| p.get("bounds"))
        .and_then(ExactJson::as_object)
    else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (name_raw, val) in map {
        let bpath = format!("{ppath}.bounds.{name_raw}");
        let name = BoundName::new(name_raw).map_err(|e| wire_err(&bpath, e.to_string()))?;
        out.insert(name, convert_bound(val, &bpath)?);
    }
    Ok(out)
}

fn convert_step(
    raw: RawStep,
    exact_step: Option<&ExactJson>,
    spath: &str,
) -> Result<StepSpec, SpecProblem> {
    let exact_needs = exact_step.and_then(|s| s.get("needs")?.as_array());
    let mut need_guides = BTreeMap::new();
    let needs = raw
        .needs
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            let exact = exact_needs.and_then(|a| a.get(i));
            collect_need_guides(exact, &[i], &mut need_guides);
            convert_need(n, exact, &format!("{spath}.needs[{i}]"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let exact_then = exact_step.and_then(|s| s.get("then")?.as_array());
    let then = raw
        .then
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            convert_effect(
                e,
                exact_then.and_then(|a| a.get(i)),
                &format!("{spath}.then[{i}]"),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bound = exact_step
        .and_then(|s| s.get("bound"))
        .map(|b| convert_step_bound(b, &format!("{spath}.bound")))
        .transpose()?;
    if raw.order.is_some()
        && !needs
            .iter()
            .any(|need| matches!(need, NeedSpec::Answer { .. }))
    {
        return Err(wire_err(spath, "order requires a direct answer need"));
    }
    Ok(StepSpec {
        order: raw.order,
        name: raw.name,
        from: raw.from,
        to: raw.to,
        needs,
        then,
        bound,
        optional: raw.optional,
        guide: raw.guide.map(GuideTemplate::unparsed),
        need_guides,
    })
}

fn collect_need_guides(
    exact: Option<&ExactJson>,
    path: &[usize],
    out: &mut BTreeMap<Vec<usize>, GuideTemplate>,
) {
    let Some(obj) = exact else {
        return;
    };
    if let Some(guide) = obj.get("guide").and_then(ExactJson::as_str) {
        out.insert(path.to_vec(), GuideTemplate::unparsed(guide.to_owned()));
    }
    if let Some(of) = obj.get("of").and_then(ExactJson::as_array) {
        for (bi, branch) in of.iter().enumerate() {
            let mut next = path.to_vec();
            next.push(bi);
            collect_need_guides(Some(branch), &next, out);
        }
    }
}

fn convert_step_bound(exact: &ExactJson, bpath: &str) -> Result<StepBound, SpecProblem> {
    if let Some(ref_val) = exact.get("ref") {
        let raw_name = ref_val
            .as_str()
            .ok_or_else(|| wire_err(&format!("{bpath}.ref"), "bound ref must be a string"))?;
        let name = BoundName::new(raw_name)
            .map_err(|e| wire_err(&format!("{bpath}.ref"), e.to_string()))?;
        return Ok(StepBound::Shared(name));
    }
    convert_bound(exact, bpath).map(StepBound::Inline)
}

fn convert_bound(exact: &ExactJson, bpath: &str) -> Result<BoundSpec, SpecProblem> {
    let max = parse_bound_limit(exact.get("max"), &format!("{bpath}.max"))?;
    let on_limit = exact
        .get("onLimit")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| wire_err(&format!("{bpath}.onLimit"), "missing onLimit"))
        .and_then(|s| {
            RoleName::new(s).map_err(|e| wire_err(&format!("{bpath}.onLimit"), e.to_string()))
        })?;
    let by_field = exact
        .get("byField")
        .map(|bf| -> Result<BoundByField, SpecProblem> {
            let field = bf
                .get("field")
                .and_then(ExactJson::as_str)
                .ok_or_else(|| wire_err(&format!("{bpath}.byField.field"), "missing field"))?
                .to_owned();
            let mut values = BTreeMap::new();
            if let Some(map) = bf.get("values").and_then(ExactJson::as_object) {
                for (k, v) in map {
                    let lim = parse_bound_limit(Some(v), &format!("{bpath}.byField.values.{k}"))?;
                    values.insert(k.clone(), lim);
                }
            }
            Ok(BoundByField { field, values })
        })
        .transpose()?;
    let guide = exact
        .get("guide")
        .and_then(ExactJson::as_str)
        .map(|s| GuideTemplate::unparsed(s.to_owned()));
    Ok(BoundSpec {
        max,
        by_field,
        on_limit,
        guide,
    })
}

fn parse_bound_limit(raw: Option<&ExactJson>, path: &str) -> Result<BoundLimit, SpecProblem> {
    let err = || wire_err(path, "bound must be a positive safe integer");
    let num = raw.and_then(ExactJson::as_number).ok_or_else(err)?;
    let int = JsonInteger::from_number(num).ok_or_else(err)?;
    BoundLimit::from_json_integer(int).ok_or_else(|| wire_err(path, "bound must be >= 1"))
}

fn parse_arg_value(exact: &ExactJson, path: &str) -> Result<ArgValue, SpecProblem> {
    let obj = exact
        .as_object()
        .filter(|m| m.len() == 1)
        .ok_or_else(|| wire_err(path, "expected single-key arg value object"))?;
    if let Some(f) = obj.get("$field").and_then(ExactJson::as_str) {
        return Ok(ArgValue::Field(f.to_owned()));
    }
    if let Some(a) = obj.get("$answer").and_then(ExactJson::as_str) {
        return Ok(ArgValue::Answer(a.to_owned()));
    }
    if let Some(field) = obj.get("$seat") {
        return match field.as_str() {
            Some("id") => Ok(ArgValue::Seat(SeatField::Id)),
            Some("role") => Ok(ArgValue::Seat(SeatField::Role)),
            _ => Err(wire_err(path, "$seat must be \"id\" or \"role\"")),
        };
    }
    if let Some(field) = obj.get("$cause") {
        return match field.as_str() {
            Some("fact") => Ok(ArgValue::Cause(CauseField::Fact)),
            _ => Err(wire_err(path, "$cause must be \"fact\"")),
        };
    }
    if let Some(field) = obj.get("$case") {
        return match field.as_str() {
            Some("id") => Ok(ArgValue::Case(CaseField::Id)),
            _ => Err(wire_err(path, "$case must be \"id\"")),
        };
    }
    obj.get("$literal")
        .map(|lit| ArgValue::Literal(lit.clone()))
        .ok_or_else(|| wire_err(path, "invalid arg value"))
}

fn parse_arg_map(
    exact: Option<&ExactJson>,
    key: &str,
    base: &str,
) -> Result<BTreeMap<String, ArgValue>, SpecProblem> {
    let path = format!("{base}.{key}");
    let map = exact
        .and_then(|e| e.get(key)?.as_object())
        .ok_or_else(|| wire_err(&path, "expected arg map object"))?;
    map.iter()
        .map(|(k, v)| Ok((k.clone(), parse_arg_value(v, &format!("{path}.{k}"))?)))
        .collect()
}

fn decode_exact_schemas(raw: Option<&ExactJson>) -> MapRes<SchemaName, TypeSchema> {
    let map = raw
        .and_then(ExactJson::as_object)
        .ok_or_else(|| vec![wire_err("schemas", "expected schemas object")])?;
    map.iter()
        .map(|(k, v)| {
            let p = format!("schemas.{k}");
            let name = SchemaName::new(k).map_err(|e| vec![wire_err(&p, e.to_string())])?;
            Ok((
                name,
                decode_type_schema(v).map_err(|e| vec![wire_err(&p, e)])?,
            ))
        })
        .collect()
}

fn convert_need(
    raw: RawNeed,
    exact_need: Option<&ExactJson>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    match raw {
        RawNeed::Check { check, expect, .. } => {
            convert_check_need((check, expect), exact_need, npath)
        }
        RawNeed::Any { of, .. } => convert_any_need(of, exact_need, npath),
        RawNeed::Answer {
            roles,
            shape,
            variants,
            seat_label,
            ..
        } => Ok(NeedSpec::Answer {
            roles,
            shape,
            variants,
            seat_label: seat_label
                .map(|raw| convert_seat_label(raw, &format!("{npath}.seatLabel")))
                .transpose()?,
        }),
        RawNeed::Authorization {
            class,
            class_from_case_field,
            allowed_classes,
            ..
        } => convert_auth(class, class_from_case_field, allowed_classes, npath),
        RawNeed::Children(raw) => convert_children_need(raw, npath),
        RawNeed::Message {
            message_kind,
            from_roles,
            ..
        } => Ok(NeedSpec::Message {
            message_kind,
            from_roles,
        }),
        RawNeed::BoundReached { step, .. } => Ok(NeedSpec::BoundReached { step }),
        RawNeed::CasesEnded { field, .. } => Ok(NeedSpec::CasesEnded { field }),
        RawNeed::Parent(raw) => Ok(NeedSpec::Parent(raw.admit())),
        RawNeed::Slot { slot, .. } => Ok(NeedSpec::Slot { slot }),
    }
}

type RawChildCondInput = (
    RawChildrenCondition,
    Option<StateName>,
    Option<Vec<StateName>>,
    Option<FieldName>,
);

fn convert_children_need(raw: RawChildrenNeed, npath: &str) -> Result<NeedSpec, SpecProblem> {
    if matches!(raw.condition, RawChildrenCondition::AnyEndedIn) && raw.allow_empty {
        return Err(wire_err(
            &format!("{npath}.allowEmpty"),
            "allowEmpty cannot be true when children condition is \"any-ended-in\"",
        ));
    }
    let condition = (raw.condition, raw.state, raw.states, raw.replacements);
    Ok(NeedSpec::Children {
        protocol: raw.protocol,
        condition: convert_child_cond(condition, npath)?,
        filter: raw
            .filter
            .map(|f| ChildFilter::new_admitted(f.child_field, f.parent_field)),
        allow_empty: raw.allow_empty,
    })
}

fn convert_check_need(
    (check, expect): (CheckId, bool),
    exact: Option<&ExactJson>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    Ok(NeedSpec::Check {
        check,
        args: parse_arg_map(exact, "args", npath)?,
        expect,
    })
}

fn convert_any_need(
    of: Vec<RawNeed>,
    exact: Option<&ExactJson>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    let arr = exact.and_then(|n| n.get("of")?.as_array());
    let of = of
        .into_iter()
        .enumerate()
        .map(|(i, n)| convert_need(n, arr.and_then(|a| a.get(i)), &format!("{npath}.of[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(NeedSpec::Any { of })
}

fn convert_auth(
    class: Option<ClassName>,
    field: Option<String>,
    allowed_classes: Vec<ClassName>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    let target = match class {
        Some(c) => AuthorizationTarget::Fixed(c),
        None => AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| wire_err(npath, "missing classFromCaseField"))?,
            allowed_classes,
        },
    };
    Ok(NeedSpec::Authorization(target))
}

fn forbidden(npath: &str, field: &str, condition: &str) -> SpecProblem {
    wire_err(
        &format!("{npath}.{field}"),
        format!("{field} is forbidden when children condition is \"{condition}\""),
    )
}

fn convert_child_cond(
    (condition, state, states, replacements): RawChildCondInput,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    if replacements.is_some() && !matches!(condition, RawChildrenCondition::EndedIn) {
        return Err(wire_err(
            &format!("{npath}.replacements"),
            "replacements is allowed only when children condition is \"ended-in\"",
        ));
    }
    match condition {
        RawChildrenCondition::Ended if state.is_some() => Err(forbidden(npath, "state", "ended")),
        RawChildrenCondition::Ended if states.is_some() => Err(forbidden(npath, "states", "ended")),
        RawChildrenCondition::Ended => Ok(ChildrenCondition::Ended),
        RawChildrenCondition::State if states.is_some() => Err(forbidden(npath, "states", "state")),
        RawChildrenCondition::State => state
            .map(ChildrenCondition::State)
            .ok_or_else(|| wire_err(&format!("{npath}.state"), "children state required")),
        RawChildrenCondition::EndedIn => convert_child_final_states(state, states, npath)
            .map(|states| ChildrenCondition::EndedIn(states, replacements)),
        RawChildrenCondition::AnyEndedIn => {
            convert_child_final_states(state, states, npath).map(ChildrenCondition::AnyEndedIn)
        }
    }
}

fn convert_child_final_states(
    state: Option<StateName>,
    states: Option<Vec<StateName>>,
    npath: &str,
) -> Result<Vec<FinalStateName>, SpecProblem> {
    match (state, states) {
        (Some(_), Some(_)) => Err(wire_err(npath, "cannot specify both state and states")),
        (None, None) => Err(wire_err(
            &format!("{npath}.state"),
            "children state or states required",
        )),
        (Some(s), None) => Ok(vec![FinalStateName::new_admitted(s)]),
        (None, Some(list)) => {
            if list.is_empty() {
                return Err(wire_err(
                    &format!("{npath}.states"),
                    "children states must not be empty",
                ));
            }
            let mut seen = BTreeSet::new();
            let mut out = Vec::with_capacity(list.len());
            for (i, st) in list.into_iter().enumerate() {
                if !seen.insert(st.clone()) {
                    return Err(wire_err(
                        &format!("{npath}.states[{i}]"),
                        format!("duplicate children state {st}"),
                    ));
                }
                out.push(FinalStateName::new_admitted(st));
            }
            Ok(out)
        }
    }
}

fn convert_record_data(
    mode: RecordMode,
    target_field: String,
    from_answer_field: Option<String>,
    exact_eff: Option<&ExactJson>,
    epath: &str,
) -> Result<EffectSpec, SpecProblem> {
    let source = if let Some(f) = from_answer_field {
        RecordDataSource::FromAnswerField(f)
    } else if let Some(v) = exact_eff.and_then(|e| e.get("value")) {
        RecordDataSource::Value(parse_arg_value(v, &format!("{epath}.value"))?)
    } else if exact_eff.and_then(|e| e.get("valueMap")).is_some() {
        RecordDataSource::ValueMap(parse_arg_map(exact_eff, "valueMap", epath)?)
    } else {
        return Err(wire_err(epath, "missing record-data source"));
    };
    Ok(EffectSpec::RecordData {
        mode,
        target_field,
        source,
    })
}

fn convert_effect(
    raw: RawEffect,
    exact_eff: Option<&ExactJson>,
    epath: &str,
) -> Result<EffectSpec, SpecProblem> {
    match raw {
        RawEffect::RecordData {
            mode,
            target_field,
            from_answer_field,
            ..
        } => convert_record_data(mode, target_field, from_answer_field, exact_eff, epath),
        RawEffect::OpenChild {
            protocol,
            under,
            for_role,
            seat_scope_from_field,
            ..
        } => Ok(EffectSpec::OpenChild {
            protocol,
            under,
            for_role,
            seat_scope_from_field,
            data_map: parse_arg_map(exact_eff, "dataMap", epath)?,
        }),
        RawEffect::EmitMessage {
            message_kind,
            to_role,
            ..
        } => Ok(EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map: if exact_eff.and_then(|e| e.get("payloadMap")).is_some() {
                parse_arg_map(exact_eff, "payloadMap", epath)?
            } else {
                BTreeMap::new()
            },
        }),
        RawEffect::CallAction { action, .. } => Ok(EffectSpec::CallAction {
            action,
            args: parse_arg_map(exact_eff, "args", epath)?,
        }),
        RawEffect::CancelChildren { .. } => {
            let rpath = format!("{epath}.reason");
            let raw_reason = exact_eff
                .and_then(|e| e.get("reason"))
                .ok_or_else(|| wire_err(&rpath, "missing reason"))?;
            Ok(EffectSpec::CancelChildren {
                reason: parse_arg_value(raw_reason, &rpath)?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RawChildrenCondition, RawEffect, RawViewPolicy, convert_ack};
    use crate::protocol::lib::jcs::parse_exact_json;
    use crate::protocol::lib::schema::decode_type_schema;
    use crate::protocol::lib::spec::EffortLevel;
    use serde_json::from_str;

    #[test]
    fn closed_wire_enums_and_schema_reject_invalid_values() {
        assert!(from_str::<RawViewPolicy>(r#"{"view":"x"}"#).is_err());
        assert!(from_str::<EffortLevel>(r#""x""#).is_err());
        let ack = |s| convert_ack(Some(&parse_exact_json(s).unwrap()), "ack");
        assert!(ack(r#"{"kind":"x"}"#).is_err());
        assert!(ack(r#"{"kind":"read","within":1,"onMiss":[{"kind":"x"}]}"#).is_err());
        assert!(from_str::<RawChildrenCondition>(r#""x""#).is_err());
        let e = r#"{"kind":"record-data","mode":"x","targetField":"a","fromAnswerField":"b"}"#;
        assert!(from_str::<RawEffect>(e).is_err());
        let bad = |s| assert!(decode_type_schema(&parse_exact_json(s).unwrap()).is_err());
        bad(r#"{"kind":"ref","target":"x"}"#);
        bad(r#"{"kind":"array","item":{"kind":"string"},"minItems":1}"#);
        bad(r#"{"kind":"array","item":{"kind":"string"},"unique":true}"#);
    }
}
