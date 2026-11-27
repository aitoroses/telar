use super::ids::{MessageKindName, ProtocolName, RoleName, SchemaName, StateName, StepName};
use super::schema::{FieldSchema, TypeSchema, ValidatorRegistry, validate_value};
use super::spec::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, CasesSpec, ChildrenCondition,
    EffectSpec, NeedSpec, ProtocolSpec, RecordDataSource, RecordMode, RoleAnswerShapeMap,
    SpecProblem, SpecProblemKind, StepBound, StepSpec,
};
use super::template::ParsedTemplate;
use std::collections::{BTreeMap, BTreeSet};

type AnswerNeedRef<'a> = (&'a SchemaName, Option<&'a [String]>);
type VariantStep<'a> = (Option<&'a [String]>, &'a StepName);
type FieldMap = BTreeMap<String, FieldSchema>;
type ArgMap = BTreeMap<String, ArgValue>;
type RoleAccMap = BTreeMap<(StateName, RoleName), RoleShapeAcc>;

struct Verifier<'a> {
    cases: &'a CasesSpec,
    problems: &'a mut Vec<SpecProblem>,
}

struct StepCtx<'a> {
    proto: &'a ProtocolSpec,
    data: &'a FieldMap,
    answer: Option<AnswerNeedRef<'a>>,
}

struct RoleShapeAcc {
    shape: SchemaName,
    variant_steps: BTreeMap<String, StepName>,
    catch_all: Option<StepName>,
}

#[derive(Clone, Copy)]
enum StrKind {
    Strict,
    OrEnum,
}

impl<'a> Verifier<'a> {
    fn unknown(&mut self, p: &str, m: impl Into<String>) {
        self.problems
            .push(SpecProblem::new(p, m, SpecProblemKind::UnknownReference));
    }

    fn viol(&mut self, p: &str, m: impl Into<String>) {
        self.problems
            .push(SpecProblem::new(p, m, SpecProblemKind::SchemaViolation));
    }

    fn ambig(&mut self, p: &str, m: impl Into<String>) {
        self.problems.push(SpecProblem::new(
            p,
            m,
            SpecProblemKind::AmbiguousRoleDebtShape,
        ));
    }

    fn resolve(&self, mut cur: &'a TypeSchema) -> Option<&'a TypeSchema> {
        let mut seen = BTreeSet::new();
        while let TypeSchema::Ref(name) = cur {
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

    fn struct_fields(&self, name: &SchemaName) -> Option<&'a FieldMap> {
        if let TypeSchema::Struct { fields, .. } = self.resolve_name(name)? {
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
            (self.resolve(&fs.schema), kind),
            (Some(TypeSchema::String { .. }), _) | (Some(TypeSchema::Enum { .. }), StrKind::OrEnum)
        );
        if !ok {
            self.viol(p, format!("field {f:?} must resolve to string"));
        }
    }

    fn verify_proto_fields(&mut self, proto: &ProtocolSpec, data: &FieldMap, pp: &str) {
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
            if let Some(v) = &pol.default
                && let Some(e) = validate_value(&fs.schema, v, self.cases.schemas(), &reg).first()
            {
                self.viol(&format!("{fp}.default"), format!("invalid default: {e}"));
            }
        }
        if let Some(pred) = &proto.predecessor_field {
            let p = format!("{pp}.predecessorField");
            self.check_str(data, pred, &p, StrKind::Strict);
        }
        for (bn, b) in &proto.bounds {
            if let Some(bf) = &b.by_field {
                let p = format!("{pp}.bounds.{bn}.byField.field");
                self.check_str(data, &bf.field, &p, StrKind::OrEnum);
            }
        }
        for (i, s) in proto.steps.iter().enumerate() {
            if let Some(StepBound::Inline(b)) = &s.bound
                && let Some(bf) = &b.by_field
            {
                let p = format!("{pp}.steps[{i}].bound.byField.field");
                self.check_str(data, &bf.field, &p, StrKind::OrEnum);
            }
        }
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

    fn verify_steps(&mut self, proto: &ProtocolSpec, data: &FieldMap, pp: &str) {
        for (i, step) in proto.steps.iter().enumerate() {
            let sp = format!("{pp}.steps[{i}]");
            let ctx = StepCtx {
                proto,
                data,
                answer: find_step_answer(&step.needs),
            };
            for (ni, n) in step.needs.iter().enumerate() {
                self.verify_need(&ctx, n, &format!("{sp}.needs[{ni}]"));
            }
            for (ei, e) in step.then.iter().enumerate() {
                self.verify_effect(&ctx, e, &format!("{sp}.then[{ei}]"));
            }
        }
    }

    fn verify_need(&mut self, ctx: &StepCtx<'_>, need: &NeedSpec, np: &str) {
        match need {
            NeedSpec::Check { args, .. } => {
                for (k, arg) in args.iter().filter(|(_, a)| matches!(a, ArgValue::Field(_))) {
                    self.verify_arg(ctx, arg, &format!("{np}.args.{k}"));
                }
            }
            NeedSpec::Any { of } => {
                for (i, sub) in of.iter().enumerate() {
                    self.verify_need(ctx, sub, &format!("{np}.of[{i}]"));
                }
            }
            NeedSpec::Authorization(AuthorizationTarget::FromCaseField { field, .. }) => {
                let p = format!("{np}.classFromCaseField");
                self.check_str(ctx.data, field, &p, StrKind::OrEnum);
            }
            NeedSpec::Children {
                protocol,
                condition,
                ..
            } => {
                self.verify_children_need(ctx, protocol.as_ref(), condition, np);
            }
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(AuthorizationTarget::Fixed(_))
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }

    fn verify_children_need(
        &mut self,
        ctx: &StepCtx<'_>,
        proto: Option<&ProtocolName>,
        cond: &ChildrenCondition,
        np: &str,
    ) {
        if let Some(p) = proto {
            if self.cases.protocols().contains_key(p) && !ctx.proto.children.contains(p) {
                self.unknown(&format!("{np}.protocol"), format!("{p} not in children"));
            }
            return;
        }
        let ChildrenCondition::State(st) = cond else {
            return;
        };
        let sp = format!("{np}.state");
        if ctx.proto.children.is_empty() {
            self.unknown(&sp, format!("state {st} requires declared children"));
        }
        for c in &ctx.proto.children {
            if self
                .cases
                .protocols()
                .get(c)
                .is_some_and(|cp| !cp.states.contains(st))
            {
                self.unknown(&sp, format!("unknown state {st} on child {c}"));
            }
        }
    }

    fn verify_effect(&mut self, ctx: &StepCtx<'_>, eff: &EffectSpec, ep: &str) {
        match eff {
            EffectSpec::RecordData {
                mode,
                target_field,
                source,
            } => {
                self.verify_record_data(ctx, (*mode, target_field), source, ep);
            }
            EffectSpec::OpenChild {
                protocol,
                seat_scope_from_field,
                data_map,
                ..
            } => {
                self.verify_open_child(
                    ctx,
                    (protocol, seat_scope_from_field.as_deref()),
                    data_map,
                    ep,
                );
            }
            EffectSpec::EmitMessage {
                message_kind,
                payload_map,
                ..
            } => {
                let pp = format!("{ep}.payloadMap");
                self.verify_args(ctx, payload_map, &pp);
                if let Some(fields) = self
                    .cases
                    .messages()
                    .get(message_kind)
                    .and_then(|m| self.struct_fields(&m.payload_schema))
                {
                    self.verify_map_struct(payload_map, fields, &pp);
                }
            }
            EffectSpec::CallAction { args, .. } => {
                self.verify_args(ctx, args, &format!("{ep}.args"));
            }
        }
    }

    fn verify_args(&mut self, ctx: &StepCtx<'_>, map: &ArgMap, base: &str) {
        for (k, arg) in map {
            self.verify_arg(ctx, arg, &format!("{base}.{k}"));
        }
    }

    fn verify_record_data(
        &mut self,
        ctx: &StepCtx<'_>,
        (mode, target): (RecordMode, &str),
        source: &RecordDataSource,
        ep: &str,
    ) {
        let tp = format!("{ep}.targetField");
        let Some(tf) = ctx.data.get(target) else {
            return self.unknown(&tp, format!("unknown targetField {target:?}"));
        };
        let elem = if mode == RecordMode::Append {
            if let Some(TypeSchema::Array { item, .. }) = self.resolve(&tf.schema) {
                Some(item.as_ref())
            } else {
                self.viol(&tp, format!("{target:?} must be array"));
                None
            }
        } else {
            Some(&tf.schema)
        };
        match source {
            RecordDataSource::FromAnswerField(f) => {
                self.verify_answer_field(ctx, f, &format!("{ep}.fromAnswerField"));
            }
            RecordDataSource::Value(arg) => self.verify_arg(ctx, arg, &format!("{ep}.value")),
            RecordDataSource::ValueMap(map) => {
                let vp = format!("{ep}.valueMap");
                self.verify_args(ctx, map, &vp);
                if let Some(TypeSchema::Struct { fields, .. }) = elem.and_then(|s| self.resolve(s))
                {
                    self.verify_map_struct(map, fields, &vp);
                }
            }
        }
    }

    fn verify_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Field(f) if !ctx.data.contains_key(f) => {
                self.unknown(p, format!("unknown $field {f:?}"));
            }
            ArgValue::Answer(f) => self.verify_answer_field(ctx, f, p),
            ArgValue::Field(_) | ArgValue::Literal(_) => {}
        }
    }

    fn verify_open_child(
        &mut self,
        ctx: &StepCtx<'_>,
        (child, scope_field): (&ProtocolName, Option<&str>),
        map: &ArgMap,
        ep: &str,
    ) {
        if !ctx.proto.children.contains(child) {
            let p = format!("{ep}.protocol");
            self.unknown(&p, format!("{child} not in children"));
        }
        self.verify_args(ctx, map, &format!("{ep}.dataMap"));
        let Some((cp, cf)) = self
            .cases
            .protocols()
            .get(child)
            .and_then(|cp| Some((cp, self.struct_fields(&cp.data_schema)?)))
        else {
            return;
        };
        self.verify_child_map(cp, cf, map, ep);
        if let Some(sf) = scope_field {
            let sp = format!("{ep}.seatScopeFromField");
            self.check_str(cf, sf, &sp, StrKind::OrEnum);
            if !map.contains_key(sf) {
                self.viol(&sp, format!("{sf:?} must be in dataMap"));
            }
        }
    }

    fn verify_child_map(&mut self, cp: &ProtocolSpec, cf: &FieldMap, map: &ArgMap, ep: &str) {
        let managed = &cp.engine_managed_fields;
        for k in map.keys() {
            let kp = format!("{ep}.dataMap.{k}");
            if !cf.contains_key(k) {
                self.unknown(&kp, format!("unknown child field {k:?}"));
            }
            if managed.get(k).is_some_and(|p| !p.allow_from_parent_effect) {
                self.viol(&kp, format!("managed field {k:?} forbids open-child"));
            }
        }
        let dp = format!("{ep}.dataMap");
        for (f, fs) in cf {
            if !fs.optional
                && !map.contains_key(f)
                && managed.get(f).is_none_or(|p| p.default.is_none())
            {
                self.viol(&dp, format!("missing child field {f:?}"));
            }
        }
    }

    fn verify_map_struct(&mut self, map: &ArgMap, fields: &FieldMap, p: &str) {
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

    fn verify_answer_field(&mut self, ctx: &StepCtx<'_>, field: &str, p: &str) {
        let Some((shape, variants)) = ctx.answer else {
            return self.viol(p, format!("$answer {field:?} requires answer need"));
        };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        if let TypeSchema::Struct { fields, .. } = res {
            if !fields.contains_key(field) {
                self.unknown(p, format!("unknown answer field {field:?} on {shape}"));
            }
        } else if let TypeSchema::Union { variants: uv, .. } = res {
            self.verify_union_field(uv, variants, field, p);
        }
    }

    fn verify_union_field(
        &mut self,
        uv: &'a BTreeMap<String, TypeSchema>,
        variants: Option<&[String]>,
        field: &str,
        p: &str,
    ) {
        let sel: Vec<&str> = variants.map_or_else(
            || uv.keys().map(String::as_str).collect(),
            |l| l.iter().map(String::as_str).collect(),
        );
        for v in sel {
            if let Some(TypeSchema::Struct { fields, .. }) = uv.get(v).and_then(|s| self.resolve(s))
                && !fields.contains_key(field)
            {
                self.unknown(p, format!("unknown answer field {field:?} on variant {v}"));
            }
        }
    }

    fn build_role_shapes(&mut self, proto: &ProtocolSpec, pp: &str) -> RoleAnswerShapeMap {
        let mut shapes = RoleAccMap::new();
        for (i, step) in proto.steps.iter().enumerate() {
            self.collect_step_shapes(step, &format!("{pp}.steps[{i}]"), &mut shapes);
        }
        shapes
            .into_iter()
            .map(|(k, a)| {
                (
                    k,
                    AdmittedRoleAnswerShape::new(a.shape, a.variant_steps, a.catch_all),
                )
            })
            .collect()
    }

    fn collect_step_shapes(&mut self, step: &StepSpec, sp: &str, shapes: &mut RoleAccMap) {
        for (ni, need) in step.needs.iter().enumerate() {
            let NeedSpec::Answer {
                roles,
                shape,
                variants,
            } = need
            else {
                continue;
            };
            let np = format!("{sp}.needs[{ni}]");
            self.verify_answer_variants(shape, variants.as_deref(), &np);
            for role in roles {
                let key = (step.from.clone(), role.clone());
                let acc = shapes.entry(key.clone()).or_insert_with(|| RoleShapeAcc {
                    shape: shape.clone(),
                    variant_steps: BTreeMap::new(),
                    catch_all: None,
                });
                self.record_role_entry(acc, (&key, shape), (variants.as_deref(), &step.name), &np);
            }
        }
    }

    fn verify_answer_variants(
        &mut self,
        shape: &SchemaName,
        variants: Option<&[String]>,
        np: &str,
    ) {
        let Some(list) = variants else { return };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        let TypeSchema::Union { variants: uv, .. } = res else {
            let p = format!("{np}.variants");
            return self.viol(&p, format!("variants require union, got {shape}"));
        };
        for (vi, v) in list.iter().enumerate() {
            if !uv.contains_key(v) {
                let p = format!("{np}.variants[{vi}]");
                self.unknown(&p, format!("unknown variant {v:?}"));
            }
        }
    }

    fn record_role_entry(
        &mut self,
        acc: &mut RoleShapeAcc,
        (key, shape): (&(StateName, RoleName), &SchemaName),
        (variants, step): VariantStep<'_>,
        np: &str,
    ) {
        let label = format!("({}, {})", key.0, key.1);
        if &acc.shape != shape {
            return self.ambig(
                &format!("{np}.shape"),
                format!("ambiguous shape for {label}"),
            );
        }
        match variants {
            Some(_) if acc.catch_all.is_some() => {
                self.ambig(np, format!("ambiguous variants for {label}"));
            }
            Some(list) => self.insert_variants(acc, list, step, np),
            None if acc.catch_all.is_some() || !acc.variant_steps.is_empty() => {
                self.ambig(np, format!("ambiguous step for {label}"));
            }
            None => acc.catch_all = Some(step.clone()),
        }
    }

    fn insert_variants(
        &mut self,
        acc: &mut RoleShapeAcc,
        list: &[String],
        step: &StepName,
        np: &str,
    ) {
        let vp = format!("{np}.variants");
        for v in list {
            if acc.variant_steps.insert(v.clone(), step.clone()).is_some() {
                self.ambig(&vp, format!("duplicate variant {v:?}"));
            }
        }
    }
}

fn find_step_answer(needs: &[NeedSpec]) -> Option<AnswerNeedRef<'_>> {
    needs.iter().find_map(|n| match n {
        NeedSpec::Answer {
            shape, variants, ..
        } => Some((shape, variants.as_deref())),
        NeedSpec::Check { .. }
        | NeedSpec::Any { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => None,
    })
}

pub(super) fn verify_and_compile_messages(
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<MessageKindName, ParsedTemplate> {
    let (mut v, mut out) = (Verifier { cases, problems }, BTreeMap::new());
    for (mid, msg) in cases.messages() {
        let Some(fields) = v.struct_fields(&msg.payload_schema) else {
            if cases.schemas().contains_key(&msg.payload_schema) {
                v.viol(
                    &format!("messages.{mid}.payload"),
                    "message payload must be struct",
                );
            }
            continue;
        };
        match ParsedTemplate::parse(&msg.template, fields) {
            Ok(parsed) => {
                out.insert(mid.clone(), parsed);
            }
            Err(err) => v.viol(&format!("messages.{mid}.template"), err),
        }
    }
    out
}

pub(super) fn verify_protocol_t5a(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> RoleAnswerShapeMap {
    let (mut v, pp) = (Verifier { cases, problems }, format!("protocols.{pname}"));
    let Some(data) = v.struct_fields(&proto.data_schema) else {
        if cases.schemas().contains_key(&proto.data_schema) {
            v.viol(&format!("{pp}.data"), "protocol data must be struct");
        }
        return BTreeMap::new();
    };
    v.verify_proto_fields(proto, data, &pp);
    v.verify_steps(proto, data, &pp);
    v.build_role_shapes(proto, &pp)
}
