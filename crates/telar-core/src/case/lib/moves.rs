use super::delivery::AckStatus;
use super::effects::{child_fits_parent, resolve_effective_bounds};
use super::engine_errors::EngineError;
use super::engine_stager::{StagedBatch, Stager};
use super::table_apply::{join_display, resolve_args, validate_check_observation};
use super::{CasePhase, CaseRecord, CaseTable, ReplayError};
use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, CheckId, MessageKindName, NeedSpec, ProtocolName,
    ProtocolSpec, RoleName, StateName, ValidatorRegistry, validate_data_map,
};
use crate::trail::Fact;
use core::fmt;
use std::collections::BTreeMap;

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
            let present = args.values().all(|arg| match arg {
                ArgValue::Field(field) => data.contains_key(field),
                ArgValue::Literal(_)
                | ArgValue::Answer(_)
                | ArgValue::Seat(_)
                | ArgValue::Cause(_) => true,
            });
            let valid = resolve_args(args, data).is_none_or(|resolved| {
                validate_check_observation(next, check, &resolved, validators).is_ok()
            });
            (!(known && present && valid)).then(|| MoveProblem::CheckArgs {
                check: check.clone(),
            })
        })
}

pub(super) fn apply_move(rec: &mut CaseRecord, (next, proto): (&CasesSpec, &ProtocolSpec)) {
    rec.snapshot.spec_version = next.cases_hash().clone();
    rec.effective_bounds = resolve_effective_bounds(proto, &rec.snapshot.data);
    rec.rules.bound_rule = rec.rules.version.bound_rule(proto);
    rec.observations.clear();
    rec.spent_loops.clear();
}

pub(super) fn move_case(
    world: MoveWorld<'_>,
    case_id: &CaseId,
    (next, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<CaseRecord, String> {
    let rec = (world.1.cases.get(case_id)).ok_or_else(|| String::from("the case is unknown"))?;
    if rec.snapshot.spec_version == *next.cases_hash() {
        return Err(String::from("the case already runs the adopted version"));
    }
    if let Some(problem) = move_problem(world, rec, (next, validators)) {
        return Err(problem.to_string());
    }
    let proto = (next.protocols().get(&rec.snapshot.protocol))
        .ok_or_else(|| String::from("the protocol is gone"))?;
    let mut moved = rec.clone();
    apply_move(&mut moved, (next, proto));
    Ok(moved)
}

pub(super) fn apply_case_moved(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    (spec, adopted): (&CasesSpec, Option<&CasesSpec>),
    fact: &Fact,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseMoved { case_id, from, to } = fact else {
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
    let moved = move_case((artifacts, table), case_id, (spec, validators)).map_err(invalid)?;
    table.cases.insert(case_id.clone(), moved);
    Ok(())
}

pub(super) fn stage_move(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    case_id: &CaseId,
) -> Result<(), EngineError> {
    let refused = |reason| EngineError::CaseMoveRefused {
        case_id: case_id.as_str().to_owned(),
        reason,
    };
    let world = (writer.artifacts, &staged.table);
    let moved = move_case(world, case_id, (writer.cases, writer.validators)).map_err(refused)?;
    let from = (staged.table.cases.get(case_id))
        .map(|rec| rec.snapshot.spec_version.clone())
        .ok_or_else(|| refused(String::from("the case is unknown")))?;
    let fact = Fact::CaseMoved {
        case_id: case_id.clone(),
        from,
        to: moved.snapshot.spec_version,
    };
    writer.stage(staged, MOVE_METHOD, fact)
}
