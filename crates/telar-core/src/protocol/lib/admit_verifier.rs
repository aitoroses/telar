use super::admit_computed::verify_digest_of;
use super::admit_verify::{check_role_exists, check_schema_exists};
use super::ids::{
    ClassName, FieldName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName, StepName,
};
use super::jcs::ExactJson;
use super::schema::{
    FieldSchema, LiteralValue, TypeSchema, TypeSchemaKind, ValidatorRegistry, validate_value,
};
use super::spec::{CasesSpec, SpecProblem, SpecProblemKind};
use super::spec_protocol::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, ChildrenCondition, EffectSpec,
    EngineManagedFieldPolicy, ManagedFieldSource, NeedSpec, ProtocolSpec, RecordDataSource,
    RecordMode, RoleAnswerShapeMap, StepBound, StepSpec,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const CASE_REF_BRAND: &str = "CaseRef";

type AnsRef<'a> = (&'a SchemaName, Option<&'a [String]>);
pub(super) type FieldMap = BTreeMap<String, FieldSchema>;
pub(super) type ArgMap = BTreeMap<String, ArgValue>;
pub(super) type RoleAccMap = BTreeMap<(StateName, RoleName), RoleShapeAcc>;
pub(super) type PinnedClassMap<'a> = BTreeMap<&'a str, BTreeSet<&'a ClassName>>;
pub(super) type AnsParts<'a> = (&'a [RoleName], &'a SchemaName, Option<&'a [String]>);
pub(super) type ChildVerifyRef<'a> = (&'a ProtocolName, Option<&'a ProtocolName>, Option<&'a str>);

#[derive(Clone, Copy)]
enum StrKind {
    Strict,
    OrEnum,
}

pub(super) struct RoleShapeAcc {
    shape: SchemaName,
    variant_steps: BTreeMap<String, StepName>,
    catch_all: Option<StepName>,
}

pub(super) struct StepCtx<'a> {
    pub(super) proto_name: &'a ProtocolName,
    pub(super) proto: &'a ProtocolSpec,
    pub(super) data: Option<&'a FieldMap>,
    pinned: &'a PinnedClassMap<'a>,
    answer: Option<AnsRef<'a>>,
    has_causal_seat: bool,
    step: Option<&'a StepSpec>,
}

impl<'a> StepCtx<'a> {
    pub(super) fn new(
        (pname, p): (&'a ProtocolName, &'a ProtocolSpec),
        d: Option<&'a FieldMap>,
        pin: &'a PinnedClassMap<'a>,
        s: &'a StepSpec,
    ) -> Self {
        let answer = s.needs.iter().find_map(|n| {
            if let NeedSpec::Answer {
                shape, variants, ..
            } = n
            {
                Some((shape, variants.as_deref()))
            } else {
                None
            }
        });
        Self {
            proto_name: pname,
            proto: p,
            data: d,
            pinned: pin,
            has_causal_seat: answer.is_some(),
            answer,
            step: Some(s),
        }
    }

    pub(super) const fn for_withdraw(
        (pname, p): (&'a ProtocolName, &'a ProtocolSpec),
        d: Option<&'a FieldMap>,
        pin: &'a PinnedClassMap<'a>,
    ) -> Self {
        Self {
            proto_name: pname,
            proto: p,
            data: d,
            pinned: pin,
            answer: None,
            has_causal_seat: true,
            step: None,
        }
    }
}

pub(super) struct Verifier<'a, 'b> {
    pub(super) cases: &'a CasesSpec,
    pub(super) problems: &'b mut Vec<SpecProblem>,
}

impl<'a, 'b> Verifier<'a, 'b> {
    pub(super) const fn new(cases: &'a CasesSpec, problems: &'b mut Vec<SpecProblem>) -> Self {
        Self { cases, problems }
    }
    fn err(&mut self, p: &str, m: impl Into<String>, k: SpecProblemKind) {
        self.problems.push(SpecProblem::new(p, m, k));
    }
    pub(super) fn unknown(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::UnknownReference);
    }
    pub(super) fn viol(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::SchemaViolation);
    }
    fn ambig(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::AmbiguousRoleDebtShape);
    }
    fn resolve(&self, mut cur: &'a TypeSchema) -> Option<&'a TypeSchema> {
        let mut seen = BTreeSet::new();
        while let TypeSchemaKind::Ref(name) = &cur.kind {
            if !seen.insert(name) {
                return None;
            }
            cur = self.cases.schemas().get(name)?;
        }
        Some(cur)
    }
    fn resolve_name(&self, name: &SchemaName) -> Option<&'a TypeSchema> {
        self.cases.schemas().get(name).and_then(|s| self.resolve(s))
    }
    pub(super) fn struct_fields(&self, name: &SchemaName) -> Option<&'a FieldMap> {
        if let TypeSchemaKind::Struct { fields, .. } = &self.resolve_name(name)?.kind {
            Some(fields)
        } else {
            None
        }
    }
    fn check_str(&mut self, data: &FieldMap, f: &str, p: &str, kind: StrKind) {
        let Some(fs) = data.get(f) else {
            return self.unknown(p, format!("unknown field {f:?}"));
        };
        let ok = matches!(
            (self.resolve(&fs.schema).map(|s| &s.kind), kind),
            (Some(TypeSchemaKind::String { .. }), _)
                | (Some(TypeSchemaKind::Enum { .. }), StrKind::OrEnum)
        );
        if !ok {
            self.viol(p, format!("field {f:?} must resolve to string"));
        }
    }
    pub(super) fn verify_step_bound(
        &mut self,
        ctx: &StepCtx<'_>,
        bound: Option<&StepBound>,
        sp: &str,
    ) {
        if let Some(StepBound::Inline(b)) = bound {
            check_role_exists(
                self.cases,
                &b.on_limit,
                &format!("{sp}.bound.onLimit"),
                self.problems,
            );
            if let (Some(df), Some(bf)) = (ctx.data, &b.by_field) {
                self.check_str(
                    df,
                    &bf.field,
                    &format!("{sp}.bound.byField.field"),
                    StrKind::OrEnum,
                );
            }
        } else if let Some(StepBound::Shared(n)) = bound
            && !ctx.proto.bounds.contains_key(n)
        {
            self.unknown(
                &format!("{sp}.bound.ref"),
                format!("unknown shared bound {n}"),
            );
        }
    }
    pub(super) fn verify_proto_data(
        &mut self,
        proto: &ProtocolSpec,
        pp: &str,
    ) -> Option<&'a FieldMap> {
        let Some(data) = self.struct_fields(&proto.data_schema) else {
            if self.cases.schemas().contains_key(&proto.data_schema) {
                self.viol(&format!("{pp}.data"), "protocol data must be struct");
            }
            return None;
        };
        if let Some(field) = &proto.order_by {
            self.check_str(data, field, &format!("{pp}.orderBy"), StrKind::OrEnum);
        }
        if let Some(od) = &proto.open_data {
            self.verify_open_data(proto, od, data, &format!("{pp}.openData"));
        }
        let reg = ValidatorRegistry::new();
        for (f, pol) in &proto.engine_managed_fields {
            let fp = format!("{pp}.engineManagedFields.{f}");
            let Some(fs) = data.get(f) else {
                self.unknown(&fp, format!("unknown engineManagedField {f:?}"));
                continue;
            };
            self.verify_managed_field(proto, data, (f, fs, pol, &reg), &fp);
        }
        if let Some(pred) = &proto.predecessor_field {
            self.check_str(
                data,
                pred,
                &format!("{pp}.predecessorField"),
                StrKind::Strict,
            );
        }
        for (bn, b) in &proto.bounds {
            if let Some(bf) = &b.by_field {
                self.check_str(
                    data,
                    &bf.field,
                    &format!("{pp}.bounds.{bn}.byField.field"),
                    StrKind::OrEnum,
                );
            }
        }
        Some(data)
    }
    fn verify_managed_field(
        &mut self,
        proto: &ProtocolSpec,
        data: &FieldMap,
        (field, fs, pol, reg): (
            &str,
            &FieldSchema,
            &EngineManagedFieldPolicy,
            &ValidatorRegistry,
        ),
        fp: &str,
    ) {
        match &pol.source {
            ManagedFieldSource::Unsourced => {}
            ManagedFieldSource::Default(v) => {
                self.check_managed_val(fs, v, reg, &format!("{fp}.default"));
            }
            ManagedFieldSource::ByField {
                field,
                values,
                default,
            } => {
                if pol.allow_from_parent_effect {
                    self.viol(
                        &format!("{fp}.allowFromParentEffect"),
                        "byField cannot allowFromParentEffect",
                    );
                }
                let fpath = format!("{fp}.byField.field");
                self.check_str(data, field.as_str(), &fpath, StrKind::OrEnum);
                if proto.engine_managed_fields.contains_key(field.as_str()) {
                    self.viol(&fpath, "byField.field cannot be engine-managed");
                }
                self.check_managed_val(fs, default, reg, &format!("{fp}.default"));
                for (k, v) in values {
                    self.check_managed_val(fs, v, reg, &format!("{fp}.byField.values.{k}"));
                }
            }
            ManagedFieldSource::FromPredecessor(pred_field) => {
                if pol.allow_from_parent_effect {
                    self.viol(
                        &format!("{fp}.allowFromParentEffect"),
                        "fromPredecessor cannot allowFromParentEffect",
                    );
                }
                self.verify_from_predecessor(proto, fs, pred_field.as_str(), fp);
            }
            ManagedFieldSource::DigestOf(_) => {
                verify_digest_of(proto, data, (field, pol), self.problems, fp);
                self.check_str(data, field, fp, StrKind::Strict);
            }
        }
    }
    fn check_managed_val(
        &mut self,
        fs: &FieldSchema,
        v: &ExactJson,
        reg: &ValidatorRegistry,
        path: &str,
    ) {
        if let Some(e) = validate_value(&fs.schema, v, self.cases.schemas(), reg).first() {
            self.viol(path, format!("invalid managed value: {e}"));
        }
    }
    fn verify_from_predecessor(
        &mut self,
        proto: &ProtocolSpec,
        fs: &FieldSchema,
        pred_field: &str,
        fp: &str,
    ) {
        let ppath = format!("{fp}.fromPredecessor");
        if proto.predecessor_field.is_none() {
            return self.viol(&ppath, "fromPredecessor requires predecessorField");
        }
        let Some(pred_proto_name) = &proto.predecessor_protocol else {
            return self.viol(&ppath, "fromPredecessor requires predecessorProtocol");
        };
        let Some(pred_proto) = self.cases.protocols().get(pred_proto_name) else {
            return;
        };
        let Some(pred_fields) = self.struct_fields(&pred_proto.data_schema) else {
            return;
        };
        let Some(pred_fs) = pred_fields.get(pred_field) else {
            return self.unknown(
                &ppath,
                format!("unknown field {pred_field:?} on {pred_proto_name}"),
            );
        };
        if !self.schemas_equal(&pred_fs.schema, &fs.schema) {
            self.viol(
                &ppath,
                format!("type mismatch with {pred_proto_name}.{pred_field}"),
            );
        }
    }
    fn schemas_equal(&self, a: &'a TypeSchema, b: &'a TypeSchema) -> bool {
        let (Some(ra), Some(rb)) = (self.resolve(a), self.resolve(b)) else {
            return false;
        };
        match (&ra.kind, &rb.kind) {
            (
                TypeSchemaKind::Array {
                    item: ia,
                    non_empty: na,
                },
                TypeSchemaKind::Array {
                    item: ib,
                    non_empty: nb,
                },
            ) => na == nb && self.schemas_equal(ia, ib),
            (
                TypeSchemaKind::Struct {
                    fields: fa,
                    validator: va,
                },
                TypeSchemaKind::Struct {
                    fields: fb,
                    validator: vb,
                },
            ) => va == vb && self.field_maps_equal(fa, fb),
            (
                TypeSchemaKind::Union {
                    tag: ta,
                    variants: va,
                },
                TypeSchemaKind::Union {
                    tag: tb,
                    variants: vb,
                },
            ) => ta == tb && self.schema_maps_equal(va, vb),
            (l, r) => l == r,
        }
    }
    fn field_maps_equal(&self, fa: &'a FieldMap, fb: &'a FieldMap) -> bool {
        fa.len() == fb.len()
            && fa.iter().all(|(k, fsa)| {
                fb.get(k).is_some_and(|fsb| {
                    fsa.optional == fsb.optional && self.schemas_equal(&fsa.schema, &fsb.schema)
                })
            })
    }
    fn schema_maps_equal(
        &self,
        va: &'a BTreeMap<String, TypeSchema>,
        vb: &'a BTreeMap<String, TypeSchema>,
    ) -> bool {
        va.len() == vb.len()
            && va
                .iter()
                .all(|(k, sa)| vb.get(k).is_some_and(|sb| self.schemas_equal(sa, sb)))
    }
    fn verify_open_data(
        &mut self,
        proto: &ProtocolSpec,
        od: &SchemaName,
        data: &FieldMap,
        p: &str,
    ) {
        let Some(od_fields) = self.struct_fields(od) else {
            if self.cases.schemas().contains_key(od) {
                self.viol(p, format!("openData {od} must be struct"));
            }
            return;
        };
        for f in od_fields.keys() {
            if !data.contains_key(f) {
                self.unknown(p, format!("openData field {f:?} not in data"));
            }
            if proto.engine_managed_fields.contains_key(f) {
                self.viol(p, format!("openData {f:?} overlaps managed"));
            }
        }
    }
    pub(super) fn verify_auth_pinned(
        &mut self,
        ctx: &StepCtx<'_>,
        target: &AuthorizationTarget,
        np: &str,
    ) {
        let AuthorizationTarget::FromCaseField { field: f, .. } = target else {
            return;
        };
        let fp = format!("{np}.classFromCaseField");
        if let Some(df) = ctx.data {
            self.check_str(df, f, &fp, StrKind::OrEnum);
        }
        let Some(pol) = ctx.proto.engine_managed_fields.get(f) else {
            return self.viol(&fp, format!("{f:?} must be in engineManagedFields"));
        };
        if pol.allow_from_parent_effect {
            self.viol(&fp, format!("{f:?} cannot allowFromParentEffect"));
        }
    }
    pub(super) fn verify_cases_ended(&mut self, ctx: &StepCtx<'_>, field: &FieldName, np: &str) {
        let Some(data) = ctx.data else {
            return;
        };
        let is_refs = data
            .get(field.as_str())
            .is_some_and(|fs| self.is_case_ref_array(&fs.schema));
        if !is_refs {
            self.err(
                &format!("{np}.field"),
                format!(
                    "{}: field {name:?} is absent or not a CaseRef[] in this protocol's data (fix: declare {name:?} in the data schema as an array of strings branded {CASE_REF_BRAND:?}, or name a field that is)",
                    SpecProblemKind::CasesEndedFieldNotCaseRefs.code(),
                    name = field.as_str(),
                ),
                SpecProblemKind::CasesEndedFieldNotCaseRefs,
            );
        }
    }
    pub(super) fn verify_replacements(
        &mut self,
        ctx: &StepCtx<'_>,
        condition: &ChildrenCondition,
        np: &str,
    ) {
        let (ChildrenCondition::EndedIn(_, Some(field)), Some(data)) = (condition, ctx.data) else {
            return;
        };
        let is_pairs = data
            .get(field.as_str())
            .is_some_and(|fs| self.is_case_ref_pairs(&fs.schema));
        if !is_pairs {
            let kind = SpecProblemKind::ChildrenReplacementsFieldNotPairs;
            self.err(
                &format!("{np}.replacements"),
                format!(
                    "{}: field {name:?} is absent or not a {{part: CaseRef, by: CaseRef}}[] in this protocol's data (fix: declare {name:?} in the data schema as an array of structs whose required part and by are strings branded {CASE_REF_BRAND:?}, or name a field that is)",
                    kind.code(),
                    name = field.as_str(),
                ),
                kind,
            );
        }
    }
    fn array_item(&self, schema: &'a TypeSchema) -> Option<&'a TypeSchema> {
        let Some(TypeSchemaKind::Array { item, .. }) = self.resolve(schema).map(|s| &s.kind) else {
            return None;
        };
        Some(item)
    }
    fn is_case_ref(&self, schema: &'a TypeSchema) -> bool {
        matches!(
            self.resolve(schema).map(|s| &s.kind),
            Some(TypeSchemaKind::String { brand: Some(b), .. }) if b == CASE_REF_BRAND
        )
    }
    fn is_case_ref_array(&self, schema: &'a TypeSchema) -> bool {
        self.array_item(schema)
            .is_some_and(|item| self.is_case_ref(item))
    }
    fn is_case_ref_pairs(&self, schema: &'a TypeSchema) -> bool {
        let item = self.array_item(schema).and_then(|item| self.resolve(item));
        let Some(TypeSchemaKind::Struct { fields, .. }) = item.map(|s| &s.kind) else {
            return false;
        };
        ["part", "by"].iter().all(|name| {
            (fields.get(*name)).is_some_and(|f| !f.optional && self.is_case_ref(&f.schema))
        })
    }
    pub(super) fn record_ans(
        &mut self,
        ctx: &StepCtx<'_>,
        (roles, shape, vars): AnsParts<'_>,
        np: &str,
        sh: &mut RoleAccMap,
    ) {
        for (i, r) in roles.iter().enumerate() {
            check_role_exists(self.cases, r, &format!("{np}.roles[{i}]"), self.problems);
        }
        check_schema_exists(self.cases, shape, &format!("{np}.shape"), self.problems);
        self.verify_variants(shape, vars, np);
        let Some(step) = ctx.step else {
            return;
        };
        for role in roles {
            let key = (step.from.clone(), role.clone());
            let acc = sh.entry(key.clone()).or_insert_with(|| RoleShapeAcc {
                shape: shape.clone(),
                variant_steps: BTreeMap::new(),
                catch_all: None,
            });
            let label = format!("({}, {})", key.0, key.1);
            if &acc.shape == shape {
                self.record_role_vars(acc, (&label, &step.name), vars, np);
            } else {
                self.ambig(&format!("{np}.shape"), format!("ambiguous shape {label}"));
            }
        }
    }
    fn verify_variants(&mut self, shape: &SchemaName, vars: Option<&[String]>, np: &str) {
        let Some(list) = vars else { return };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        let TypeSchemaKind::Union { variants: uv, .. } = &res.kind else {
            return self.viol(
                &format!("{np}.variants"),
                format!("variants need union {shape}"),
            );
        };
        for (vi, v) in list.iter().enumerate() {
            if !uv.contains_key(v) {
                self.unknown(
                    &format!("{np}.variants[{vi}]"),
                    format!("unknown variant {v:?}"),
                );
            }
        }
    }
    fn record_role_vars(
        &mut self,
        acc: &mut RoleShapeAcc,
        (lbl, step): (&str, &StepName),
        vars: Option<&[String]>,
        np: &str,
    ) {
        let Some(list) = vars else {
            if acc.catch_all.is_some() || !acc.variant_steps.is_empty() {
                self.ambig(np, format!("ambiguous step {lbl}"));
            } else {
                acc.catch_all = Some(step.clone());
            }
            return;
        };
        if acc.catch_all.is_some() {
            return self.ambig(np, format!("ambiguous variants {lbl}"));
        }
        let vp = format!("{np}.variants");
        for v in list {
            if acc.variant_steps.insert(v.clone(), step.clone()).is_some() {
                self.ambig(&vp, format!("duplicate variant {v:?}"));
            }
        }
    }
    pub(super) fn finalize_shapes(&self, shapes: RoleAccMap) -> RoleAnswerShapeMap {
        shapes
            .into_iter()
            .map(|(k, a)| {
                let tag = if let Some(TypeSchemaKind::Union { tag, .. }) =
                    self.resolve_name(&a.shape).map(|s| &s.kind)
                {
                    Some(tag.clone())
                } else {
                    None
                };
                (
                    k,
                    AdmittedRoleAnswerShape::new(a.shape, tag, a.variant_steps, a.catch_all),
                )
            })
            .collect()
    }
    pub(super) fn verify_record(
        &mut self,
        ctx: &StepCtx<'_>,
        (mode, t): (RecordMode, &str),
        src: &RecordDataSource,
        ep: &str,
    ) {
        if let Some(allow) = ctx.pinned.get(t)
            && !(mode == RecordMode::Set
                && matches!(src, RecordDataSource::Value(ArgValue::Literal(ExactJson::String(s))) if allow.iter().any(|c| c.as_str() == s)))
        {
            self.viol(ep, format!("record-data to {t:?} requires literal class"));
        }
        if let Some(ManagedFieldSource::DigestOf(_)) = ctx
            .proto
            .engine_managed_fields
            .get(t)
            .map(|policy| &policy.source)
        {
            self.viol(ep, format!("record-data cannot write digestOf field {t:?}"));
        }
        let Some(df) = ctx.data else { return };
        let tp = format!("{ep}.targetField");
        let Some(tf) = df.get(t) else {
            return self.unknown(&tp, format!("unknown targetField {t:?}"));
        };
        let elem = if mode == RecordMode::Append {
            if let Some(TypeSchemaKind::Array { item, .. }) =
                self.resolve(&tf.schema).map(|s| &s.kind)
            {
                Some(item.as_ref())
            } else {
                self.viol(&tp, format!("{t:?} must be array"));
                None
            }
        } else {
            Some(&tf.schema)
        };
        match src {
            RecordDataSource::FromAnswerField(f) => {
                self.verify_ans_field(ctx, f, &format!("{ep}.fromAnswerField"));
            }
            RecordDataSource::Value(arg) => self.verify_arg(ctx, arg, &format!("{ep}.value")),
            RecordDataSource::ValueMap(map) => {
                let vp = format!("{ep}.valueMap");
                self.verify_args(ctx, map, &vp);
                if let Some(TypeSchemaKind::Struct { fields, .. }) =
                    elem.and_then(|s| self.resolve(s)).map(|s| &s.kind)
                {
                    self.verify_map_struct(map, fields, &vp);
                }
            }
        }
    }
    pub(super) fn verify_emit(
        &mut self,
        ctx: &StepCtx<'_>,
        k: &MessageKindName,
        map: &ArgMap,
        p: &str,
    ) {
        let pp = format!("{p}.payloadMap");
        self.verify_args(ctx, map, &pp);
        let Some(m) = self.cases.messages().get(k) else {
            return self.unknown(&format!("{p}.messageKind"), format!("unknown message {k}"));
        };
        if let Some(f) = self.struct_fields(&m.payload_schema) {
            self.verify_map_struct(map, f, &pp);
        }
    }
    pub(super) fn verify_child(
        &mut self,
        ctx: &StepCtx<'_>,
        (child, under, sf): ChildVerifyRef<'_>,
        map: &ArgMap,
        ep: &str,
    ) {
        let dp = format!("{ep}.dataMap");
        self.verify_args(ctx, map, &dp);
        let Some(cp) = self.cases.protocols().get(child) else {
            return self.unknown(
                &format!("{ep}.protocol"),
                format!("unknown protocol {child}"),
            );
        };
        self.verify_child_attach(ctx, child, under, ep);
        let Some(cf) = self.struct_fields(&cp.data_schema) else {
            return;
        };
        let m = &cp.engine_managed_fields;
        for k in map.keys() {
            if !cf.contains_key(k) {
                self.unknown(&format!("{dp}.{k}"), format!("unknown child field {k:?}"));
            }
            if m.get(k).is_some_and(|p| !p.allow_from_parent_effect) {
                self.viol(
                    &format!("{dp}.{k}"),
                    format!("managed field {k:?} forbids open-child"),
                );
            }
        }
        for (f, fs) in cf {
            if !fs.optional
                && !map.contains_key(f)
                && m.get(f)
                    .is_none_or(|p| p.source == ManagedFieldSource::Unsourced)
            {
                self.viol(&dp, format!("missing child field {f:?}"));
            }
        }
        if let Some(sf) = sf {
            let sp = format!("{ep}.seatScopeFromField");
            self.check_str(cf, sf, &sp, StrKind::OrEnum);
            if !map.contains_key(sf) {
                self.viol(&sp, format!("{sf:?} must be in dataMap"));
            }
        }
    }
    fn verify_child_attach(
        &mut self,
        ctx: &StepCtx<'_>,
        child: &ProtocolName,
        under: Option<&ProtocolName>,
        ep: &str,
    ) {
        let Some(target_proto) = under else {
            if !ctx.proto.children.contains(child) {
                self.unknown(
                    &format!("{ep}.protocol"),
                    format!("{child} not in children"),
                );
            }
            return;
        };
        let Some(target) = self.cases.protocols().get(target_proto) else {
            return self.unknown(
                &format!("{ep}.under"),
                format!("unknown under protocol {target_proto}"),
            );
        };
        if !target.children.contains(child) {
            self.unknown(
                &format!("{ep}.protocol"),
                format!("{child} not in children of {target_proto}"),
            );
        }
        if !is_strict_ancestor(self.cases, target_proto, ctx.proto_name) {
            self.viol(
                &format!("{ep}.under"),
                format!("{target_proto} is not an ancestor of {}", ctx.proto_name),
            );
        }
    }
    pub(super) fn verify_cancel_children(
        &mut self,
        ctx: &StepCtx<'_>,
        index: usize,
        reason: &ArgValue,
        p: &str,
    ) {
        let Some(step) = ctx.step else {
            return;
        };
        if !ctx.proto.is_final(&step.to) {
            self.viol(
                p,
                format!(
                    "cancel-children requires a final target state, not {}",
                    step.to
                ),
            );
        }
        let dup =
            (step.then.iter().take(index)).any(|e| matches!(e, EffectSpec::CancelChildren { .. }));
        if dup {
            self.viol(p, "duplicate cancel-children effect on step");
        }
        if (step.then.iter()).any(|e| matches!(e, EffectSpec::OpenChild { .. })) {
            self.viol(p, "cancel-children cannot be combined with open-child");
        }
        let rpath = format!("{p}.reason");
        self.verify_arg(ctx, reason, &rpath);
        self.verify_non_empty_string_arg(ctx, reason, &rpath);
    }
    fn verify_non_empty_string_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Literal(ExactJson::String(s)) if !s.is_empty() => {}
            ArgValue::Literal(_) => {
                self.viol(p, "cancel-children reason must be a non-empty string");
            }
            ArgValue::Field(f) => {
                if let Some(fs) = ctx.data.and_then(|df| df.get(f))
                    && !self.is_required_non_empty_string(fs)
                {
                    self.viol(
                        p,
                        format!(
                            "cancel-children reason field {f:?} must be a required non-empty string"
                        ),
                    );
                }
            }
            ArgValue::Answer(f) => self.verify_non_empty_ans_field(ctx, f, p),
            ArgValue::Seat(_) | ArgValue::Cause(_) | ArgValue::Case(_) => {}
        }
    }
    fn verify_non_empty_ans_field(&mut self, ctx: &StepCtx<'_>, field: &str, p: &str) {
        let Some((shape, vars)) = ctx.answer else {
            return;
        };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        match &res.kind {
            TypeSchemaKind::Struct { fields, .. } => {
                if let Some(fs) = fields.get(field)
                    && !self.is_required_non_empty_string(fs)
                {
                    self.viol(
                        p,
                        format!("cancel-children reason answer field {field:?} must be a required non-empty string"),
                    );
                }
            }
            TypeSchemaKind::Union { variants, .. } => {
                self.verify_non_empty_union_field(variants, vars, field, p);
            }
            TypeSchemaKind::String { .. }
            | TypeSchemaKind::Number { .. }
            | TypeSchemaKind::Boolean { .. }
            | TypeSchemaKind::Literal(_)
            | TypeSchemaKind::Enum { .. }
            | TypeSchemaKind::Array { .. }
            | TypeSchemaKind::Ref(_) => {
                self.viol(
                    p,
                    format!(
                        "cancel-children reason answer shape {shape} must be a struct or union"
                    ),
                );
            }
        }
    }
    fn verify_non_empty_union_field(
        &mut self,
        variants: &'a BTreeMap<String, TypeSchema>,
        selected: Option<&[String]>,
        field: &str,
        p: &str,
    ) {
        let sel: Vec<&str> = selected.map_or_else(
            || variants.keys().map(String::as_str).collect(),
            |l| l.iter().map(String::as_str).collect(),
        );
        for v in sel {
            let Some(resolved) = variants.get(v).and_then(|s| self.resolve(s)) else {
                continue;
            };
            let TypeSchemaKind::Struct { fields, .. } = &resolved.kind else {
                self.viol(
                    p,
                    format!("cancel-children reason answer variant {v} must be a struct"),
                );
                continue;
            };
            if let Some(fs) = fields.get(field)
                && !self.is_required_non_empty_string(fs)
            {
                self.viol(
                    p,
                    format!("cancel-children reason answer field {field:?} on variant {v} must be a required non-empty string"),
                );
            }
        }
    }
    fn is_required_non_empty_string(&self, fs: &'a FieldSchema) -> bool {
        if fs.optional {
            return false;
        }
        match self.resolve(&fs.schema).map(|s| &s.kind) {
            Some(TypeSchemaKind::String { non_empty, .. }) => *non_empty,
            Some(TypeSchemaKind::Enum { values }) => {
                !values.is_empty() && values.iter().all(|v| !v.is_empty())
            }
            Some(TypeSchemaKind::Literal(LiteralValue::String(s))) => !s.is_empty(),
            Some(
                TypeSchemaKind::Literal(LiteralValue::Number(_) | LiteralValue::Bool(_))
                | TypeSchemaKind::Number { .. }
                | TypeSchemaKind::Boolean { .. }
                | TypeSchemaKind::Array { .. }
                | TypeSchemaKind::Struct { .. }
                | TypeSchemaKind::Union { .. }
                | TypeSchemaKind::Ref(_),
            )
            | None => false,
        }
    }
    pub(super) fn verify_args(&mut self, ctx: &StepCtx<'_>, map: &ArgMap, base: &str) {
        for (k, arg) in map {
            self.verify_arg(ctx, arg, &format!("{base}.{k}"));
        }
    }
    fn verify_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Field(f) if ctx.data.is_some_and(|d| !d.contains_key(f)) => {
                self.unknown(p, format!("unknown $field {f:?}"));
            }
            ArgValue::Answer(f) => self.verify_ans_field(ctx, f, p),
            ArgValue::Seat(_) | ArgValue::Cause(_) if !ctx.has_causal_seat => {
                self.viol(p, "$seat and $cause require answer need");
            }
            ArgValue::Field(_)
            | ArgValue::Literal(_)
            | ArgValue::Seat(_)
            | ArgValue::Cause(_)
            | ArgValue::Case(_) => {}
        }
    }
    pub(super) fn verify_check_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Field(_) => self.verify_arg(ctx, arg, p),
            ArgValue::Seat(_) | ArgValue::Cause(_) => {
                self.viol(p, "$seat and $cause are not allowed in check args");
            }
            ArgValue::Answer(_) | ArgValue::Literal(_) | ArgValue::Case(_) => {}
        }
    }
    pub(super) fn verify_map_struct(&mut self, map: &ArgMap, fields: &FieldMap, p: &str) {
        for k in map.keys() {
            if !fields.contains_key(k) {
                self.unknown(&format!("{p}.{k}"), format!("unknown field {k:?}"));
            }
        }
        for (f, fs) in fields {
            if !fs.optional && !map.contains_key(f) {
                self.viol(p, format!("missing required field {f:?}"));
            }
        }
    }
    pub(super) fn verify_ans_field(&mut self, ctx: &StepCtx<'_>, field: &str, p: &str) {
        let Some((shape, vars)) = ctx.answer else {
            return self.viol(p, format!("$answer {field:?} requires answer need"));
        };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        if let TypeSchemaKind::Struct { fields, .. } = &res.kind {
            if !fields.contains_key(field) {
                self.unknown(p, format!("unknown answer field {field:?} on {shape}"));
            }
            return;
        }
        let TypeSchemaKind::Union { variants: uv, .. } = &res.kind else {
            return;
        };
        let sel: Vec<&str> = vars.map_or_else(
            || uv.keys().map(String::as_str).collect(),
            |l| l.iter().map(String::as_str).collect(),
        );
        for v in sel {
            if let Some(TypeSchemaKind::Struct { fields, .. }) =
                uv.get(v).and_then(|s| self.resolve(s)).map(|s| &s.kind)
                && !fields.contains_key(field)
            {
                self.unknown(p, format!("unknown answer field {field:?} on variant {v}"));
            }
        }
    }
}

fn is_strict_ancestor(
    cases: &CasesSpec,
    ancestor: &ProtocolName,
    descendant: &ProtocolName,
) -> bool {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for (pname, proto) in cases.protocols() {
        if proto.children.contains(descendant) && visited.insert(pname) {
            queue.push_back(pname);
        }
    }
    while let Some(cur) = queue.pop_front() {
        if cur == ancestor {
            return true;
        }
        for (pname, proto) in cases.protocols() {
            if proto.children.contains(cur) && visited.insert(pname) {
                queue.push_back(pname);
            }
        }
    }
    false
}
