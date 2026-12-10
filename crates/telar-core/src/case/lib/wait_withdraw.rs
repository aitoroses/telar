use super::checkpoint::wait_targets_serde;
use super::computed::{CaseEvaluator, CaseSeams};
use super::effects::{
    CausalMeta, EffectProblem, WithdrawEffectContext, recompute_withdraw_effects,
};
use super::engine::Engine;
use super::engine_errors::EngineError;
use super::engine_ops::{check_case_and_seat, pinned_spec};
use super::engine_stager::{StagedBatch, Stager};
use super::needs::{PeerEval, case_awaited_cases};
use super::queries::{DebtSubject, Listing, compute_case_debts};
use super::table_apply::{proto_for, require_pinned_case, validate_check_observation};
use super::{
    CasePhase, CaseRecord, CaseTable, CheckArgProblem, ExactCheckArgs, ReplayError, Seams,
};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, EvaluatorId, FactId, NonEmptyString,
    RoleName, ValidatorRegistry, WithdrawSpec, cmp_data_map,
};
use crate::seat::{SeatId, SeatRecord, seat_eligible_for_case};
use crate::trail::{ChildEndOutcome, Entry, Fact, TrailStore, WaitClearCause, WaitTarget};
use crate::world::{CheckEvaluator, Clock, Evaluation, EvaluatorError};
use core::cmp::Ordering;
use core::fmt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

struct CaseEvaluatorCheck<'a>(&'a mut dyn CaseEvaluator);

impl fmt::Debug for CaseEvaluatorCheck<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CaseEvaluatorCheck")
    }
}

impl CheckEvaluator for CaseEvaluatorCheck<'_> {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        self.0
            .evaluate_case(id, args)?
            .ok_or_else(|| EvaluatorError {
                evaluator: id.clone(),
                reason: String::from("not recorded"),
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveWait {
    pub by_seat: SeatId,
    pub by_role: RoleName,
    #[serde(with = "wait_targets_serde")]
    pub targets: Vec<WaitTarget>,
    pub reason: Option<NonEmptyString>,
}

fn inv_wait(case_id: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidWait {
        case_id: case_id.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn inv_withdraw(case_id: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidWithdraw {
        case_id: case_id.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn target_eq(a: &WaitTarget, b: &WaitTarget) -> bool {
    match (a, b) {
        (WaitTarget::Case { case_id: x }, WaitTarget::Case { case_id: y }) => x == y,
        (
            WaitTarget::Check {
                check: cx,
                args: ax,
            },
            WaitTarget::Check {
                check: cy,
                args: ay,
            },
        ) => cx == cy && cmp_data_map(ax, ay) == Ordering::Equal,
        (WaitTarget::Case { .. }, WaitTarget::Check { .. })
        | (WaitTarget::Check { .. }, WaitTarget::Case { .. }) => false,
    }
}

fn has_duplicate_target(targets: &[WaitTarget]) -> bool {
    targets.iter().enumerate().any(|(i, a)| {
        targets
            .iter()
            .skip(i.saturating_add(1))
            .any(|b| target_eq(a, b))
    })
}

fn find_wait_cycle(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    case_id: &CaseId,
    targets: &[WaitTarget],
    eval: &mut PeerEval<'_>,
) -> Option<String> {
    let mut visited = BTreeSet::new();
    let mut queue: VecDeque<Vec<CaseId>> = VecDeque::new();
    for target in targets {
        if let WaitTarget::Case { case_id: target_id } = target {
            if target_id == case_id {
                return Some(format!("{case_id} -> {case_id}"));
            }
            queue.push_back(vec![case_id.clone(), target_id.clone()]);
        }
    }
    while let Some(path) = queue.pop_front() {
        let Some(cur) = path.last() else {
            continue;
        };
        if !visited.insert(cur.clone()) {
            continue;
        }
        for next in case_awaited_cases(world, cur, eval) {
            let mut next_path = path.clone();
            next_path.push(next.clone());
            if &next == case_id {
                let text = next_path
                    .iter()
                    .map(CaseId::as_str)
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Some(text);
            }
            queue.push_back(next_path);
        }
    }
    None
}

fn validate_live_targets(
    world @ (_, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    (case_id, rec): (&CaseId, &CaseRecord),
    targets: &[WaitTarget],
    eval: &mut PeerEval<'_>,
) -> Result<(), EngineError> {
    if targets.is_empty() {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("wait requires at least one target"),
        });
    }
    if has_duplicate_target(targets) {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("wait targets must be unique"),
        });
    }
    for target in targets {
        validate_live_target(table, (spec, validators), (case_id, rec), target)?;
    }
    if let Some(cycle) = find_wait_cycle(world, case_id, targets, eval) {
        return Err(EngineError::WaitCycle {
            case_id: case_id.as_str().to_owned(),
            cycle,
        });
    }
    Ok(())
}

fn validate_live_target(
    table: &CaseTable,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    (case_id, rec): (&CaseId, &CaseRecord),
    target: &WaitTarget,
) -> Result<(), EngineError> {
    match target {
        WaitTarget::Case { case_id: target_id } => {
            validate_live_case_target(table, case_id, target_id)
        }
        WaitTarget::Check { check, args } => {
            validate_live_check_target((spec, validators), (case_id, rec), check, args)
        }
    }
}

fn validate_live_case_target(
    table: &CaseTable,
    case_id: &CaseId,
    target_id: &CaseId,
) -> Result<(), EngineError> {
    if target_id == case_id {
        return Err(EngineError::WaitCycle {
            case_id: case_id.as_str().to_owned(),
            cycle: format!("{case_id} -> {case_id}"),
        });
    }
    let target_rec = table
        .cases
        .get(target_id)
        .ok_or_else(|| EngineError::UnknownCase {
            case_id: target_id.as_str().to_owned(),
        })?;
    if target_rec.snapshot.phase() != CasePhase::Open {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: format!("target case {target_id} is not open"),
        });
    }
    Ok(())
}

fn validate_live_check_target(
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    (case_id, rec): (&CaseId, &CaseRecord),
    check: &CheckId,
    args: &DataMap,
) -> Result<(), EngineError> {
    let decl = spec
        .checks()
        .get(check)
        .ok_or_else(|| EngineError::UnknownCheck {
            check: check.as_str().to_owned(),
        })?;
    if decl.kind != CheckKind::Observed {
        return Err(EngineError::ComputedCheckNotObservable {
            check: check.as_str().to_owned(),
        });
    }
    validate_check_observation(spec, check, args, validators).map_err(|err| match err {
        CheckArgProblem::UnknownCheck => EngineError::UnknownCheck {
            check: check.as_str().to_owned(),
        },
        CheckArgProblem::InvalidArgs(message) => EngineError::InvalidCheckArgs {
            check: check.as_str().to_owned(),
            message,
        },
    })?;
    let key = (check.clone(), ExactCheckArgs(args.clone()));
    if rec.observations.get(&key) == Some(&true) {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: format!("check {check} already passed in this visit"),
        });
    }
    Ok(())
}

fn seat_holds_waiting_state_debt(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (case_id, seat_id): (&CaseId, &SeatId),
    seams: Seams<'_>,
) -> bool {
    let mut cloned;
    let eval_table = match table
        .cases
        .get(case_id)
        .and_then(|r| r.active_wait.as_ref())
    {
        Some(wait) if &wait.by_seat != seat_id => return false,
        Some(_) => {
            cloned = table.clone();
            if let Some(rec) = cloned.cases.get_mut(case_id) {
                rec.active_wait = None;
            }
            &cloned
        }
        None => table,
    };
    let Ok((_, eligible)) = check_case_and_seat(eval_table, case_id, seat_id) else {
        return false;
    };
    let role = eligible.role();
    compute_case_debts(
        artifacts,
        eval_table,
        (case_id, Some(eligible), Listing::Owed),
        seams,
    )
    .iter()
    .any(|d| d.subject() == &DebtSubject::State && d.role() == role && d.is_waiting())
}

fn validate_live_wait_caller(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (case_id, seat_id): (&CaseId, &SeatId),
    seams: Seams<'_>,
) -> Result<RoleName, EngineError> {
    let (rec, eligible) = check_case_and_seat(table, case_id, seat_id)?;
    let role = eligible.role().clone();
    if let Some(wait) = &rec.active_wait
        && &wait.by_seat != seat_id
    {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: format!(
                "active wait on {case_id} is owned by seat {} and cannot be replaced by {seat_id}",
                wait.by_seat
            ),
        });
    }
    if !seat_holds_waiting_state_debt(artifacts, table, (case_id, seat_id), seams) {
        return Err(EngineError::InvalidWait {
            case_id: case_id.as_str().to_owned(),
            reason: format!("role {role} has no waiting state debt on {case_id}"),
        });
    }
    Ok(role)
}

pub(super) fn run_record_wait<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    targets: Vec<WaitTarget>,
    reason: Option<NonEmptyString>,
) -> Result<Vec<Entry>, EngineError> {
    let mut staged = engine.begin_batch()?;
    let role = {
        let artifacts = engine.reducer().artifacts();
        let role = {
            let mut evals = engine.evaluators.borrow_mut();
            validate_live_wait_caller(
                artifacts,
                &staged.table,
                (case_id, seat_id),
                (engine.validators(), &mut **evals),
            )?
        };
        let (rec, _) = check_case_and_seat(&staged.table, case_id, seat_id)?;
        let spec = pinned_spec(engine, rec);
        engine.with_peer_eval(|eval| {
            validate_live_targets(
                (artifacts, &staged.table),
                (spec, engine.validators()),
                (case_id, rec),
                &targets,
                eval,
            )
        })?;
        role
    };
    stage_record_wait(
        &mut engine.stager(),
        &mut staged,
        (case_id, seat_id, &role),
        (targets, reason),
    )?;
    engine.commit_batch(staged)
}

pub(super) fn stage_record_wait(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (case_id, by_seat, by_role): (&CaseId, &SeatId, &RoleName),
    (targets, reason): (Vec<WaitTarget>, Option<NonEmptyString>),
) -> Result<(), EngineError> {
    if staged
        .table
        .cases
        .get(case_id)
        .is_some_and(|rec| rec.active_wait.is_some())
    {
        writer.stage(
            staged,
            "wait",
            Fact::CaseWaitCleared {
                case_id: case_id.clone(),
                cause: WaitClearCause::Replaced,
            },
        )?;
    }
    writer.stage(
        staged,
        "wait",
        Fact::CaseWaitRecorded {
            case_id: case_id.clone(),
            by_seat: by_seat.clone(),
            by_role: by_role.clone(),
            targets,
            reason,
        },
    )
}

fn check_replay_seat(
    table: &CaseTable,
    rec: &CaseRecord,
    (by_seat, by_role): (&SeatId, &RoleName),
    mk_err: impl Fn(String) -> ReplayError,
) -> Result<(), ReplayError> {
    let active = table
        .seats
        .get(by_seat)
        .and_then(SeatRecord::as_active)
        .ok_or_else(|| mk_err(format!("seat {by_seat} is unknown or closed")))?;
    if active.role() != by_role {
        return Err(mk_err(format!(
            "seat {by_seat} role {} disagrees with {by_role}",
            active.role()
        )));
    }
    if seat_eligible_for_case(active, rec.seating()).is_none() {
        return Err(mk_err(format!(
            "seat {by_seat} is not eligible for case {}",
            rec.snapshot.id()
        )));
    }
    Ok(())
}

fn validate_replay_target(
    table: &CaseTable,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    (case_id, rec): (&CaseId, &CaseRecord),
    target: &WaitTarget,
) -> Result<(), ReplayError> {
    match target {
        WaitTarget::Case { case_id: target_id } => {
            if target_id == case_id {
                return Err(inv_wait(case_id, "case cannot wait on itself"));
            }
            let Some(target_rec) = table.cases.get(target_id) else {
                return Err(inv_wait(
                    case_id,
                    format!("unknown target case {target_id}"),
                ));
            };
            if target_rec.snapshot.phase() != CasePhase::Open {
                return Err(inv_wait(
                    case_id,
                    format!("target case {target_id} is not open"),
                ));
            }
        }
        WaitTarget::Check { check, args } => {
            let Some(decl) = spec.checks().get(check) else {
                return Err(inv_wait(case_id, format!("unknown target check {check}")));
            };
            if decl.kind != CheckKind::Observed {
                return Err(inv_wait(
                    case_id,
                    format!("target check {check} is not observed"),
                ));
            }
            validate_check_observation(spec, check, args, validators).map_err(|_err| {
                inv_wait(case_id, format!("invalid target check args for {check}"))
            })?;
            let key = (check.clone(), ExactCheckArgs(args.clone()));
            if rec.observations.get(&key) == Some(&true) {
                return Err(inv_wait(
                    case_id,
                    format!("target check {check} already passed"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_replay_targets(
    world @ (_, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    (case_id, rec): (&CaseId, &CaseRecord),
    targets: &[WaitTarget],
    eval: &mut PeerEval<'_>,
) -> Result<(), ReplayError> {
    if targets.is_empty() || has_duplicate_target(targets) {
        return Err(inv_wait(
            case_id,
            "wait targets must be non-empty and unique",
        ));
    }
    for target in targets {
        validate_replay_target(table, (spec, validators), (case_id, rec), target)?;
    }
    if let Some(cycle) = find_wait_cycle(world, case_id, targets, eval) {
        return Err(inv_wait(case_id, format!("wait cycle: {cycle}")));
    }
    Ok(())
}

fn require_pinned_open<'a>(
    table: &'a CaseTable,
    case_id: &CaseId,
    spec: &CasesSpec,
    mk_err: impl FnOnce(&str) -> ReplayError,
) -> Result<&'a CaseRecord, ReplayError> {
    let rec = table
        .cases
        .get(case_id)
        .ok_or_else(|| ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    if &rec.snapshot.spec_version != spec.cases_hash() {
        return Err(ReplayError::PinnedVersionMismatch {
            case_id: case_id.as_str().to_owned(),
            expected: rec.snapshot.spec_version.as_str().to_owned(),
            actual: spec.cases_hash().as_str().to_owned(),
        });
    }
    if rec.snapshot.phase() != CasePhase::Open {
        return Err(mk_err("case is not open"));
    }
    Ok(rec)
}

fn validate_replay_wait(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    spec: &CasesSpec,
    (case_id, by_seat, by_role): (&CaseId, &SeatId, &RoleName),
    targets: &[WaitTarget],
    seams: &mut CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let rec = require_pinned_open(table, case_id, spec, |msg| inv_wait(case_id, msg))?;
    if rec.active_wait.is_some() {
        return Err(inv_wait(
            case_id,
            "active wait must be cleared before recording another",
        ));
    }
    check_replay_seat(table, rec, (by_seat, by_role), |msg| inv_wait(case_id, msg))?;
    let mut check_eval = CaseEvaluatorCheck(seams.1);
    if !seat_holds_waiting_state_debt(
        artifacts,
        table,
        (case_id, by_seat),
        (seams.0, &mut check_eval),
    ) {
        return Err(inv_wait(
            case_id,
            format!("seat {by_seat} has no waiting state debt"),
        ));
    }
    let mut eval = PeerEval::Case(seams.0, seams.1);
    validate_replay_targets(
        (artifacts, table),
        (spec, seams.0),
        (case_id, rec),
        targets,
        &mut eval,
    )
}

pub(super) fn apply_wait_recorded(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
    mut seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let Fact::CaseWaitRecorded {
        case_id,
        by_seat,
        by_role,
        targets,
        reason,
    } = fact
    else {
        return Ok(());
    };
    if let Some(prev_owner) = table.pending_wait_replace.remove(case_id)
        && &prev_owner != by_seat
    {
        return Err(inv_wait(
            case_id,
            format!("seat {by_seat} cannot replace active wait owned by {prev_owner}"),
        ));
    }
    validate_replay_wait(
        (artifacts, table),
        spec,
        (case_id, by_seat, by_role),
        targets,
        &mut seams,
    )?;
    if let Some(rec) = table.cases.get_mut(case_id) {
        rec.active_wait = Some(ActiveWait {
            by_seat: by_seat.clone(),
            by_role: by_role.clone(),
            targets: targets.clone(),
            reason: reason.clone(),
        });
    }
    table.batch_moved_with_wait.remove(case_id);
    table.batch_bound_with_wait.remove(case_id);
    Ok(())
}

fn consume_step_taken_wait_clear(table: &mut CaseTable, case_id: &CaseId) -> bool {
    if table.pending_wait_clears.get(case_id) == Some(&WaitClearCause::StepTaken) {
        table.pending_wait_clears.remove(case_id);
        return true;
    }
    if table.batch_moved_with_wait.remove(case_id) {
        if table.pending_wait_clears.get(case_id) == Some(&WaitClearCause::SpecMoved) {
            table.pending_wait_clears.remove(case_id);
        }
        return true;
    }
    if table.batch_bound_with_wait.remove(case_id) {
        if table.pending_wait_clears.get(case_id) == Some(&WaitClearCause::BoundLimit) {
            table.pending_wait_clears.remove(case_id);
        }
        return true;
    }
    false
}

fn verify_wait_clear_cause(
    table: &mut CaseTable,
    case_id: &CaseId,
    (phase, owner_seat): (CasePhase, SeatId),
    cause: WaitClearCause,
) -> Result<(), ReplayError> {
    match cause {
        WaitClearCause::Replaced => {
            if phase != CasePhase::Open {
                return Err(inv_wait(case_id, "cannot replace wait on non-open case"));
            }
            if table.pending_wait_clears.contains_key(case_id) {
                return Err(inv_wait(case_id, "cannot replace wait with pending clear"));
            }
            table
                .pending_wait_replace
                .insert(case_id.clone(), owner_seat);
        }
        WaitClearCause::Settled | WaitClearCause::SpecMoved | WaitClearCause::BoundLimit => {
            if phase != CasePhase::Open || table.pending_wait_clears.remove(case_id) != Some(cause)
            {
                return Err(inv_wait(
                    case_id,
                    format!("wait-cleared {} is not justified", cause.as_str()),
                ));
            }
        }
        WaitClearCause::StepTaken => {
            if !matches!(phase, CasePhase::Open | CasePhase::FinalPendingEffects)
                || !consume_step_taken_wait_clear(table, case_id)
            {
                return Err(inv_wait(
                    case_id,
                    "wait-cleared step-taken is not justified",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn apply_wait_cleared(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    cause: WaitClearCause,
) -> Result<(), ReplayError> {
    let (phase, owner_seat) = {
        let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
        (
            rec.snapshot.phase(),
            rec.active_wait.as_ref().map(|w| w.by_seat.clone()),
        )
    };
    let Some(owner_seat) = owner_seat else {
        return Err(inv_wait(case_id, "case has no active wait to clear"));
    };
    verify_wait_clear_cause(table, case_id, (phase, owner_seat), cause)?;
    table.batch_moved_with_wait.remove(case_id);
    table.batch_bound_with_wait.remove(case_id);
    if let Some(rec) = table.cases.get_mut(case_id) {
        rec.active_wait = None;
    }
    Ok(())
}

fn wait_is_settled(table: &CaseTable, rec: &CaseRecord, wait: &ActiveWait) -> bool {
    wait.targets.iter().all(|target| match target {
        WaitTarget::Case { case_id } => table.cases.get(case_id).is_some_and(|target_rec| {
            matches!(
                target_rec.snapshot.phase(),
                CasePhase::Closed | CasePhase::Cancelled
            )
        }),
        WaitTarget::Check { check, args } => {
            let key = (check.clone(), ExactCheckArgs(args.clone()));
            rec.observations.get(&key) == Some(&true)
        }
    })
}

pub(super) fn queue_settled_waits(table: &mut CaseTable) {
    let settled: Vec<CaseId> = table
        .cases
        .iter()
        .filter_map(|(cid, rec)| {
            let wait = rec.active_wait.as_ref()?;
            (rec.snapshot.phase() == CasePhase::Open && wait_is_settled(table, rec, wait))
                .then(|| cid.clone())
        })
        .collect();
    for cid in settled {
        table
            .pending_wait_clears
            .entry(cid)
            .or_insert(WaitClearCause::Settled);
    }
}

pub(super) fn run_withdraw_case<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    reason: Option<NonEmptyString>,
) -> Result<Vec<Entry>, EngineError> {
    let (role, reason) = {
        let table = engine.reducer().table();
        let (rec, eligible) = check_case_and_seat(table, case_id, seat_id)?;
        let spec = pinned_spec(engine, rec);
        let proto = spec
            .protocols()
            .get(rec.snapshot.protocol())
            .ok_or_else(|| EngineError::UnknownProtocol {
                protocol: rec.snapshot.protocol().as_str().to_owned(),
            })?;
        let Some(withdraw) = &proto.withdraw else {
            return Err(EngineError::WithdrawNotAllowed {
                protocol: rec.snapshot.protocol().as_str().to_owned(),
            });
        };
        let guide = withdraw
            .guide
            .as_ref()
            .map(|g| g.render_lenient(rec.snapshot.data()));
        if !withdraw.allows_role(eligible.role()) {
            return Err(EngineError::WrongRole {
                role: eligible.role().as_str().to_owned(),
                guide,
            });
        }
        if !withdraw.allows_state(rec.snapshot.state(), proto) {
            return Err(EngineError::WithdrawNotAllowedInState {
                case_id: case_id.as_str().to_owned(),
                state: rec.snapshot.state().as_str().to_owned(),
                guide,
            });
        }
        let resolved_reason = match reason {
            Some(r) => r,
            None => NonEmptyString::new("withdrawn").map_err(|e| EngineError::InvalidCancel {
                case_id: case_id.as_str().to_owned(),
                reason: e.to_string(),
            })?,
        };
        (eligible.role().clone(), resolved_reason)
    };
    let mut staged = engine.begin_batch()?;
    stage_withdraw(
        &mut engine.stager(),
        &mut staged,
        (case_id, seat_id, &role),
        &reason,
    )?;
    engine.commit_batch(staged)
}

pub(super) fn stage_withdraw(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (case_id, by_seat, by_role): (&CaseId, &SeatId, &RoleName),
    reason: &NonEmptyString,
) -> Result<(), EngineError> {
    writer.stage(
        staged,
        "withdraw",
        Fact::CaseWithdrawn {
            case_id: case_id.clone(),
            by_seat: by_seat.clone(),
            by_role: by_role.clone(),
            reason: reason.clone(),
        },
    )?;
    writer.drain_pending_effects(staged)?;
    let meta = staged
        .table
        .cases
        .get(case_id)
        .map(|r| (r.snapshot.parent().cloned(), r.snapshot.protocol().clone()));
    writer.stage(
        staged,
        "withdraw",
        Fact::CaseCancelled {
            case_id: case_id.clone(),
            reason: reason.clone(),
        },
    )?;
    if let Some((Some(pid), protocol)) = meta {
        writer.stage(
            staged,
            "child-ended",
            Fact::ChildEnded {
                parent_case_id: pid,
                child_case_id: case_id.clone(),
                protocol,
                outcome: ChildEndOutcome::Cancelled,
            },
        )?;
    }
    Ok(())
}

fn verify_withdraw_spec<'a>(
    spec: &'a CasesSpec,
    rec: &CaseRecord,
    by_role: &RoleName,
) -> Result<&'a WithdrawSpec, ReplayError> {
    let case_id = rec.snapshot.id();
    let proto = proto_for(spec, &rec.snapshot.protocol)?;
    let Some(withdraw) = &proto.withdraw else {
        return Err(inv_withdraw(
            case_id,
            format!(
                "protocol {} does not declare withdraw",
                rec.snapshot.protocol
            ),
        ));
    };
    if !withdraw.allows_role(by_role) {
        return Err(inv_withdraw(
            case_id,
            format!("role {by_role} is not allowed to withdraw"),
        ));
    }
    if !withdraw.allows_state(&rec.snapshot.state, proto) {
        return Err(inv_withdraw(
            case_id,
            format!("withdraw not allowed in state {}", rec.snapshot.state),
        ));
    }
    Ok(withdraw)
}

pub(super) fn apply_case_withdrawn(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, fact_id): (&Fact, &FactId),
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseWithdrawn {
        case_id,
        by_seat,
        by_role,
        reason,
    } = fact
    else {
        return Ok(());
    };
    let effects = {
        let rec = require_pinned_open(table, case_id, spec, |msg| inv_withdraw(case_id, msg))?;
        check_replay_seat(table, rec, (by_seat, by_role), |msg| {
            inv_withdraw(case_id, msg)
        })?;
        let withdraw = verify_withdraw_spec(spec, rec, by_role)?;
        let ctx = WithdrawEffectContext {
            case_id,
            case_data: rec.snapshot.data(),
            causal: CausalMeta {
                fact: fact_id,
                seat_id: by_seat,
                role: by_role,
            },
            reason,
        };
        recompute_withdraw_effects(withdraw, &ctx, &table.cases, (spec, validators)).map_err(
            |err| match err {
                EffectProblem::ChildOpen(e) => inv_withdraw(case_id, format!("{e:?}")),
                EffectProblem::Unjustified(msg) => inv_withdraw(case_id, msg),
            },
        )?
    };
    if let Some(rec) = table.cases.get_mut(case_id) {
        rec.snapshot.phase = CasePhase::FinalPendingEffects;
        rec.active_wait = None;
    }
    table.pending_wait_clears.remove(case_id);
    table.pending_effects.extend(effects);
    table
        .pending_withdraws
        .insert(case_id.clone(), reason.clone());
    Ok(())
}
