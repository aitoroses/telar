use super::delivery::AckStatus;
use super::effects::{child_fits_parent, resolve_effective_bounds};
use super::engine_errors::EngineError;
use super::engine_stager::{StagedBatch, Stager};
use super::table_apply::{join_display, resolve_args, validate_check_observation};
use super::wait_withdraw::ActiveWait;
use super::{CasePhase, CaseRecord, CaseTable, ReplayError, WaitClearMode};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, MessageKindName, NeedSpec,
    ProtocolName, ProtocolSpec, RoleName, StateName, UpcasterId, ValidatorRegistry, cmp_exact_json,
    validate_data_map,
};
use crate::trail::{CaseUpcast, Fact, WaitClearCause, WaitTarget};
use core::cmp::Ordering;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

const MOVE_METHOD: &str = "move";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveProblem {
    NotOpen,
    InFlight,
    ProtocolGone { protocol: ProtocolName },
    StateGone { state: StateName },
    StateFinal { state: StateName },
    DataInvalid { problems: String },
    NeedProtocolGone { protocol: ProtocolName },
    MessageGone { kind: MessageKindName },
    ReceiptChanged { kind: MessageKindName },
    RoleGone { role: RoleName },
    ParentMismatch { parent: CaseId },
    ChildMismatch { child: CaseId },
    DebtUnresolved { role: RoleName },
    CheckArgs { check: CheckId },
    Upcast(UpcastProblem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpcastProblem {
    Undeclared { upcaster: UpcasterId },
    Touched { upcaster: UpcasterId, field: String },
}

impl fmt::Display for UpcastProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undeclared { upcaster } => {
                write!(
                    f,
                    "the adopted protocol does not declare upcaster {upcaster}"
                )
            }
            Self::Touched { upcaster, field } => write!(
                f,
                "upcaster {upcaster} changes field {field}, which the adopted schema accepts"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseMove {
    pub case: CaseId,
    pub upcast: Option<CaseUpcast>,
}

impl CaseMove {
    #[must_use]
    pub const fn plain(case: CaseId) -> Self {
        Self { case, upcast: None }
    }
}

impl fmt::Display for MoveProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOpen => write!(f, "the case is not open"),
            Self::InFlight => write!(f, "the case has a pending bound, action or effect"),
            Self::ProtocolGone { protocol } => {
                write!(f, "protocol {protocol} is gone from the adopted spec")
            }
            Self::StateGone { state } => {
                write!(f, "state {state} is gone from the adopted protocol")
            }
            Self::StateFinal { state } => {
                write!(f, "state {state} is final in the adopted protocol")
            }
            Self::ReceiptChanged { kind } => {
                write!(
                    f,
                    "the acknowledgement of open message kind {kind} changes in the adopted spec"
                )
            }
            Self::DataInvalid { problems } => {
                write!(f, "data invalid under the adopted schema: {problems}")
            }
            Self::NeedProtocolGone { protocol } => {
                write!(
                    f,
                    "a need names protocol {protocol}, gone from the adopted spec"
                )
            }
            Self::MessageGone { kind } => {
                write!(f, "open message kind {kind} is gone from the adopted spec")
            }
            Self::RoleGone { role } => write!(f, "role {role} is gone from the adopted spec"),
            Self::ParentMismatch { parent } => {
                write!(f, "the adopted protocol does not fit parent {parent}")
            }
            Self::ChildMismatch { child } => {
                write!(f, "open child {child} does not fit the adopted protocol")
            }
            Self::DebtUnresolved { role } => {
                write!(f, "an answer of role {role} resolves to no adopted step")
            }
            Self::CheckArgs { check } => {
                write!(
                    f,
                    "check {check} args do not resolve under the adopted spec"
                )
            }
            Self::Upcast(problem) => problem.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedCase {
    pub case: CaseId,
    pub version: CasesHash,
    pub problem: MoveProblem,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MovePlan {
    pub moves: Vec<CaseId>,
    pub pinned: Vec<PinnedCase>,
}

pub(super) type MoveWorld<'a> = (&'a BTreeMap<CasesHash, CasesSpec>, &'a CaseTable);

pub(super) fn plan_moves(
    world: MoveWorld<'_>,
    next: &CasesSpec,
    validators: &ValidatorRegistry,
) -> MovePlan {
    let mut plan = MovePlan::default();
    let stale = (world.1.cases.values()).filter(|rec| {
        rec.snapshot.phase == CasePhase::Open && rec.snapshot.spec_version != *next.cases_hash()
    });
    for rec in stale {
        match move_problem(world, rec, (next, validators)) {
            None => plan.moves.push(rec.snapshot.id.clone()),
            Some(problem) => plan.pinned.push(PinnedCase {
                case: rec.snapshot.id.clone(),
                version: rec.snapshot.spec_version.clone(),
                problem,
            }),
        }
    }
    plan
}

pub(super) fn move_problem(
    world @ (_, table): MoveWorld<'_>,
    rec: &CaseRecord,
    (next, validators): (&CasesSpec, &ValidatorRegistry),
) -> Option<MoveProblem> {
    let snap = &rec.snapshot;
    if snap.phase != CasePhase::Open {
        return Some(MoveProblem::NotOpen);
    }
    if in_flight(table, rec) {
        return Some(MoveProblem::InFlight);
    }
    let Some(proto) = next.protocols().get(&snap.protocol) else {
        return Some(MoveProblem::ProtocolGone {
            protocol: snap.protocol.clone(),
        });
    };
    if !proto.states.contains(&snap.state) {
        return Some(MoveProblem::StateGone {
            state: snap.state.clone(),
        });
    }
    if proto.is_final(&snap.state) {
        return Some(MoveProblem::StateFinal {
            state: snap.state.clone(),
        });
    }
    let errs = validate_data_map(&proto.data_schema, &snap.data, next.schemas(), validators);
    if !errs.is_empty() {
        return Some(MoveProblem::DataInvalid {
            problems: join_display(errs),
        });
    }
    names_problem(rec, (next, proto))
        .or_else(|| receipt_problem(world, rec, next))
        .or_else(|| lineage_problem(world, rec, (next, proto)))
        .or_else(|| answer_problem(rec, (next, proto)))
        .or_else(|| check_problem(rec, (next, proto), validators))
}

fn in_flight(table: &CaseTable, rec: &CaseRecord) -> bool {
    let id = &rec.snapshot.id;
    rec.pending_bound.is_some()
        || table.pending_actions.values().any(|p| p.case_id() == id)
        || table
            .pending_effects
            .iter()
            .any(|e| e.owner_case_id() == id)
}

fn outgoing_needs<'a>(proto: &'a ProtocolSpec, state: &'a StateName) -> Vec<&'a NeedSpec> {
    let mut out = Vec::new();
    let mut stack: Vec<&NeedSpec> = (proto.steps.iter())
        .filter(|step| &step.from == state)
        .flat_map(|step| step.needs.iter())
        .collect();
    while let Some(need) = stack.pop() {
        if let NeedSpec::Any { of } = need {
            stack.extend(of.iter());
        }
        out.push(need);
    }
    out
}

fn names_problem(
    rec: &CaseRecord,
    (next, proto): (&CasesSpec, &ProtocolSpec),
) -> Option<MoveProblem> {
    let gone_need = outgoing_needs(proto, &rec.snapshot.state)
        .into_iter()
        .find_map(|need| {
            let NeedSpec::Children {
                protocol: Some(protocol),
                ..
            } = need
            else {
                return None;
            };
            (!next.protocols().contains_key(protocol)).then(|| protocol.clone())
        });
    if let Some(protocol) = gone_need {
        return Some(MoveProblem::NeedProtocolGone { protocol });
    }
    let open = rec
        .messages
        .iter()
        .filter(|m| m.ack_status == AckStatus::Open);
    if let Some(msg) = open
        .into_iter()
        .find(|m| !next.messages().contains_key(&m.message_kind))
    {
        return Some(MoveProblem::MessageGone {
            kind: msg.message_kind.clone(),
        });
    }
    (rec.snapshot.for_role.as_ref())
        .filter(|role| !next.roles().contains_key(*role))
        .map(|role| MoveProblem::RoleGone { role: role.clone() })
}

fn receipt_problem(
    (artifacts, _): MoveWorld<'_>,
    rec: &CaseRecord,
    next: &CasesSpec,
) -> Option<MoveProblem> {
    let current = artifacts.get(&rec.snapshot.spec_version)?;
    let protocol = &rec.snapshot.protocol;
    rec.messages
        .iter()
        .filter(|m| matches!(m.ack_status, AckStatus::Open | AckStatus::Withheld))
        .find(|m| {
            current.effective_ack(protocol, &m.message_kind)
                != next.effective_ack(protocol, &m.message_kind)
        })
        .map(|m| MoveProblem::ReceiptChanged {
            kind: m.message_kind.clone(),
        })
}

fn lineage_problem(
    (artifacts, table): MoveWorld<'_>,
    rec: &CaseRecord,
    (next, proto): (&CasesSpec, &ProtocolSpec),
) -> Option<MoveProblem> {
    let open_rec = |id: &CaseId| {
        table
            .cases
            .get(id)
            .filter(|r| r.snapshot.phase == CasePhase::Open)
    };
    let spec_proto = |r: &CaseRecord| {
        let spec = artifacts.get(&r.snapshot.spec_version)?;
        Some((spec, spec.protocols().get(&r.snapshot.protocol)?))
    };
    if let Some(parent) = rec.snapshot.parent.as_ref().and_then(&open_rec)
        && let Some(owner) = spec_proto(parent)
        && !child_fits_parent(Some(owner), &rec.snapshot.protocol, proto, next)
    {
        return Some(MoveProblem::ParentMismatch {
            parent: parent.snapshot.id.clone(),
        });
    }
    rec.children.iter().filter_map(open_rec).find_map(|child| {
        let (child_spec, child_proto) = spec_proto(child)?;
        let fits = child_fits_parent(
            Some((next, proto)),
            &child.snapshot.protocol,
            child_proto,
            child_spec,
        );
        (!fits).then(|| MoveProblem::ChildMismatch {
            child: child.snapshot.id.clone(),
        })
    })
}

fn answer_problem(
    rec: &CaseRecord,
    (next, proto): (&CasesSpec, &ProtocolSpec),
) -> Option<MoveProblem> {
    (proto.role_answer_shapes.iter())
        .filter(|((state, _), _)| state == &rec.snapshot.state)
        .find_map(|((_, role), shape)| {
            let steps = shape.variant_steps().values().chain(shape.catch_all_step());
            let resolves = next.roles().contains_key(role)
                && steps
                    .into_iter()
                    .all(|step| proto.step_by_name(step).is_some());
            (!resolves).then(|| MoveProblem::DebtUnresolved { role: role.clone() })
        })
}

fn check_problem(
    rec: &CaseRecord,
    (next, proto): (&CasesSpec, &ProtocolSpec),
    validators: &ValidatorRegistry,
) -> Option<MoveProblem> {
    outgoing_needs(proto, &rec.snapshot.state)
        .into_iter()
        .find_map(|need| {
            let NeedSpec::Check { check, args, .. } = need else {
                return None;
            };
            let data = &rec.snapshot.data;
            let known = next.checks().contains_key(check);
            let valid = resolve_args(args, &rec.snapshot.id, data).is_some_and(|resolved| {
                validate_check_observation(next, check, &resolved, validators).is_ok()
            });
            (!(known && valid)).then(|| MoveProblem::CheckArgs {
                check: check.clone(),
            })
        })
}

pub(super) fn apply_move(rec: &mut CaseRecord, (next, proto): (&CasesSpec, &ProtocolSpec)) {
    rec.snapshot.spec_version = next.cases_hash().clone();
    rec.effective_bounds = resolve_effective_bounds(proto, &rec.snapshot.data);
    rec.rules.bound_rule = rec.rules.version.bound_rule(proto);
    rec.observations.clear();
    rec.late_advisory_checks.clear();
    rec.spent_loops.clear();
}

fn failing_fields(proto: &ProtocolSpec, data: &DataMap, adopted: Adopted<'_>) -> BTreeSet<String> {
    let (next, validators) = adopted;
    let errs = validate_data_map(&proto.data_schema, data, next.schemas(), validators);
    (errs.into_iter())
        .filter_map(|err| {
            let first = err.path.split('/').next()?;
            Some(first.replace("~1", "/").replace("~0", "~"))
        })
        .collect()
}

type Adopted<'a> = (&'a CasesSpec, &'a ValidatorRegistry);

fn upcast_record(
    rec: &CaseRecord,
    upcast: Option<&CaseUpcast>,
    adopted: Adopted<'_>,
) -> Result<CaseRecord, MoveProblem> {
    let mut out = rec.clone();
    let Some(up) = upcast else {
        return Ok(out);
    };
    let protocol = &rec.snapshot.protocol;
    let proto = (adopted.0.protocols().get(protocol)).ok_or_else(|| MoveProblem::ProtocolGone {
        protocol: protocol.clone(),
    })?;
    if proto.upcaster.as_ref() != Some(&up.upcaster) {
        return Err(MoveProblem::Upcast(UpcastProblem::Undeclared {
            upcaster: up.upcaster.clone(),
        }));
    }
    let old = &rec.snapshot.data;
    let failing = failing_fields(proto, old, adopted);
    let same = |key: &String| match (old.get(key), up.data.get(key)) {
        (Some(was), Some(now)) => cmp_exact_json(was, now) == Ordering::Equal,
        (was, now) => was.is_none() && now.is_none(),
    };
    let touched =
        (old.keys().chain(up.data.keys())).find(|key| !same(key) && !failing.contains(*key));
    if let Some(field) = touched {
        return Err(MoveProblem::Upcast(UpcastProblem::Touched {
            upcaster: up.upcaster.clone(),
            field: field.clone(),
        }));
    }
    out.snapshot.data = (up.data.iter())
        .map(|(key, now)| {
            let kept = old.get(key).filter(|_| same(key)).unwrap_or(now);
            (key.clone(), kept.clone())
        })
        .collect();
    Ok(out)
}

pub(super) fn move_case(
    world: MoveWorld<'_>,
    mv: &CaseMove,
    adopted @ (next, _): Adopted<'_>,
) -> Result<CaseRecord, String> {
    let rec = (world.1.cases.get(&mv.case)).ok_or_else(|| String::from("the case is unknown"))?;
    if rec.snapshot.spec_version == *next.cases_hash() {
        return Err(String::from("the case already runs the adopted version"));
    }
    let mut moved = upcast_record(rec, mv.upcast.as_ref(), adopted).map_err(|p| p.to_string())?;
    if let Some(problem) = move_problem(world, &moved, adopted) {
        return Err(problem.to_string());
    }
    let proto = (next.protocols().get(&rec.snapshot.protocol))
        .ok_or_else(|| String::from("the protocol is gone"))?;
    apply_move(&mut moved, (next, proto));
    Ok(moved)
}

pub(super) fn apply_case_moved(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    (spec, adopted): (&CasesSpec, Option<&CasesSpec>),
    fact: &Fact,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseMoved {
        case_id,
        from,
        to,
        upcast,
    } = fact
    else {
        return Ok(());
    };
    let invalid = |reason: String| ReplayError::InvalidCaseMove {
        case_id: case_id.as_str().to_owned(),
        reason,
    };
    let current = table.cases.get(case_id).map(|r| &r.snapshot.spec_version);
    if current != Some(from) {
        return Err(invalid(format!("{from} is not the case's version")));
    }
    if spec.cases_hash() != to || adopted.map(CasesSpec::cases_hash) != Some(to) {
        return Err(invalid(format!("{to} is not the adopted version")));
    }
    let mv = CaseMove {
        case: case_id.clone(),
        upcast: upcast.clone(),
    };
    let mut moved = move_case((artifacts, table), &mv, (spec, validators)).map_err(invalid)?;
    if upcast
        .as_ref()
        .is_some_and(|up| up.data != moved.snapshot.data)
    {
        return Err(invalid(String::from(
            "the recorded upcast data is not the data the move applies",
        )));
    }
    update_moved_slot_visits(artifacts, spec, from, &mut moved);
    record_moved_wait_state(
        table,
        case_id,
        moved.active_wait.as_ref(),
        (spec, validators),
    );
    table.cases.insert(case_id.clone(), moved);
    Ok(())
}

fn wait_targets_valid(wait: &ActiveWait, spec: &CasesSpec, validators: &ValidatorRegistry) -> bool {
    wait.targets.iter().all(|target| match target {
        WaitTarget::Case { .. } => true,
        WaitTarget::Check { check, args } => {
            spec.checks()
                .get(check)
                .is_some_and(|decl| decl.kind == CheckKind::Observed)
                && validate_check_observation(spec, check, args, validators).is_ok()
        }
    })
}

fn record_moved_wait_state(
    table: &mut CaseTable,
    case_id: &CaseId,
    wait: Option<&ActiveWait>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) {
    let Some(wait) = wait else {
        return;
    };
    table.batch_moved_with_wait.insert(case_id.clone());
    match table.wait_clear_mode {
        WaitClearMode::LegacyStepTaken => {
            table
                .pending_wait_clears
                .entry(case_id.clone())
                .or_insert(WaitClearCause::StepTaken);
        }
        WaitClearMode::Current => {
            if !wait_targets_valid(wait, spec, validators) {
                table
                    .pending_wait_clears
                    .entry(case_id.clone())
                    .or_insert(WaitClearCause::SpecMoved);
            }
        }
    }
}

pub(super) fn apply_projected_case_moved(
    arts: &BTreeMap<CasesHash, CasesSpec>,
    tbl: &mut CaseTable,
    sp: &CasesSpec,
    fact: &Fact,
) {
    if let Fact::CaseMoved {
        case_id,
        from,
        to,
        upcast,
    } = fact
        && let Some(mut moved) = tbl.cases.remove(case_id)
    {
        if let Some(up) = upcast {
            moved.snapshot.data = up.data.clone();
        }
        if let Some(proto) = sp.protocols().get(&moved.snapshot.protocol) {
            apply_move(&mut moved, (sp, proto));
            update_moved_slot_visits(arts, sp, from, &mut moved);
        } else {
            moved.snapshot.spec_version = to.clone();
        }
        tbl.cases.insert(case_id.clone(), moved);
        tbl.sync_open_acks(case_id);
    }
}

fn update_moved_slot_visits(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    next: &CasesSpec,
    from: &CasesHash,
    moved: &mut CaseRecord,
) {
    let Some(new_proto) = next.protocols().get(&moved.snapshot.protocol) else {
        return;
    };
    let old_proto = artifacts
        .get(from)
        .and_then(|s| s.protocols().get(&moved.snapshot.protocol));
    let state = &moved.snapshot.state;
    for (slot, states) in &new_proto.slots {
        let was_in = old_proto.is_some_and(|p| p.slot_contains(slot, state));
        if !was_in && states.contains(state) {
            let count = moved.slot_visits.entry(slot.clone()).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
}

pub(super) fn stage_move(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    mv: &CaseMove,
) -> Result<(), EngineError> {
    let refused = |reason| EngineError::CaseMoveRefused {
        case_id: mv.case.as_str().to_owned(),
        reason,
    };
    let world = (writer.artifacts, &staged.table);
    let moved = move_case(world, mv, (writer.cases, writer.validators)).map_err(refused)?;
    let from = (staged.table.cases.get(&mv.case))
        .map(|rec| rec.snapshot.spec_version.clone())
        .ok_or_else(|| refused(String::from("the case is unknown")))?;
    let fact = Fact::CaseMoved {
        case_id: mv.case.clone(),
        from,
        upcast: (mv.upcast.as_ref()).map(|up| CaseUpcast {
            upcaster: up.upcaster.clone(),
            data: moved.snapshot.data.clone(),
        }),
        to: moved.snapshot.spec_version,
    };
    writer.stage(staged, MOVE_METHOD, fact)
}
