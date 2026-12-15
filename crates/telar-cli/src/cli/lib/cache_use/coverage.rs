use super::super::config::SeatingConfig;
use super::super::disposable_caches::{DisposableCache, DisposableOwner};
use super::super::files_bridge::{authorize_grantee_root, resolve_granted_root_readonly};
use super::super::home::{SEAT_ROOTS_DIR, SeatRunnerEntry};
use super::capability::CheckedInstallation;
use super::contain::{is_physically_contained, verify_target_physical_path};
use super::physical::{
    PhysicalWitness, compare_historical_target_to_prospective_path, compare_prospective_witnesses,
    compare_witness_to_open_object, compare_witness_to_prospective_path, folded_path,
    witness_absolute, witness_target,
};
use super::reconcile::generation_key;
use super::store::ENROLLMENT_DIR;
use super::{
    AttemptEvidence, ChildRetainedObjects, Confinement, DeferReason, DenyReason, Mediation,
    ObservedConsumers, PolicyOutcome, PublisherParticipation, PublisherState, RouteOutputSet,
    Subject, TargetSpec, WorkerOutput,
};
use core::iter::once;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use telar_core::protocol::{ExactJson, FilesGrantMode};
use telar_core::seat::SeatId;
use telar_powers::files::{Binding, FilesPower, Pending, Reserve, ReservedPath};
use telar_std::host::WorldRoots;

const RESERVED_STATE_DIRS: [&str; 8] = [
    "reserve",
    "retire",
    "seats",
    "turns",
    "holds",
    "requests",
    "shared-caches",
    ENROLLMENT_DIR,
];

#[derive(Debug, Clone)]
pub(super) struct ResolvedTarget {
    pub grantee: String,
    pub root_name: String,
    pub relative: String,
    pub key: String,
    pub owner: DisposableOwner,
    pub owner_seat: Option<SeatId>,
    pub out_power: FilesPower,
    pub full_path: PathBuf,
    pub witness: PhysicalWitness,
    pub expected_generation: Option<u64>,
}

impl ResolvedTarget {
    pub(super) fn to_reserve(&self) -> Reserve {
        Reserve {
            out: self.out_power.clone(),
            key: self.key.clone(),
            relative: self.relative.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum UserStatus {
    PotentialGated,
    Outstanding(DeferReason),
}

#[derive(Debug, Clone)]
pub(in super::super) struct ConsumerRecord {
    pub actor: String,
    pub route: String,
    pub paths: Vec<PathBuf>,
    pub status: UserStatus,
}

#[derive(Debug, Clone)]
pub(super) struct CoveragePlan {
    pub targets: Vec<ResolvedTarget>,
    pub consumers: Vec<ConsumerRecord>,
    pub seat_ids: BTreeSet<SeatId>,
    pub overlapping_uses: Vec<Binding>,
    pub overlapping_pending: Vec<Pending>,
    pub protected_witnesses: Vec<PhysicalWitness>,
}

pub(super) fn build_coverage(
    inst: &CheckedInstallation<'_>,
    consumers: &ObservedConsumers,
    specs: &[TargetSpec],
    worker_outputs: &[WorkerOutput],
    (uses, pending): (&[Binding], &[Pending]),
) -> Result<CoveragePlan, PolicyOutcome> {
    if let Some(reason) = &consumers.unknown_reach {
        return Err(PolicyOutcome::Denied(DenyReason::UnknownReach(
            reason.clone(),
        )));
    }
    if specs.is_empty() {
        return Err(PolicyOutcome::Denied(DenyReason::InvalidTarget(
            String::from("at least one concrete target path is required"),
        )));
    }
    let targets = resolve_targets(inst, specs)?;
    check_host_overlaps(inst, &targets)?;
    verify_targets_physical(&targets)?;
    check_grant_and_plugin_overlaps(inst, consumers, &targets)?;
    check_process_grants(inst, consumers)?;
    check_publishers_denied(consumers, &targets)?;
    check_worker_outputs(inst.roots(), &targets, worker_outputs)?;
    check_seating_config_paths(inst, &targets)?;
    let (overlapping_uses, overlapping_pending) =
        join_durable_obligations(&targets, uses, pending)?;
    let protected_witnesses =
        collect_protected_witnesses(&targets, &overlapping_uses, &overlapping_pending);
    let mut plan = CoveragePlan {
        targets,
        consumers: Vec::new(),
        seat_ids: BTreeSet::new(),
        overlapping_uses,
        overlapping_pending,
        protected_witnesses,
    };
    collect_plan_seats_and_consumers(inst, consumers, &mut plan)?;
    Ok(plan)
}

fn resolve_targets(
    inst: &CheckedInstallation<'_>,
    specs: &[TargetSpec],
) -> Result<Vec<ResolvedTarget>, PolicyOutcome> {
    let mut out = Vec::with_capacity(specs.len());
    let mut seen = BTreeSet::new();
    for spec in specs {
        let resolved = resolve_one_target(inst, spec)?;
        let folded = folded_path(&resolved.full_path);
        if !seen.insert(folded) {
            return Err(PolicyOutcome::Denied(DenyReason::InvalidTarget(format!(
                "duplicate or aliased concrete target {}",
                resolved.full_path.display()
            ))));
        }
        out.push(resolved);
    }
    for (i, a) in out.iter().enumerate() {
        for b in out.iter().skip(i.saturating_add(1)) {
            if compare_prospective_witnesses(&a.witness, &b.witness).may_overlap() {
                return Err(PolicyOutcome::Denied(DenyReason::InvalidTarget(format!(
                    "targets {} and {} overlap",
                    a.full_path.display(),
                    b.full_path.display()
                ))));
            }
        }
    }
    Ok(out)
}

fn resolve_one_target(
    inst: &CheckedInstallation<'_>,
    spec: &TargetSpec,
) -> Result<ResolvedTarget, PolicyOutcome> {
    if spec.root == "config" {
        return Err(PolicyOutcome::Denied(DenyReason::UnauthorizedGrant(
            String::from("root \"config\" is read-only and never a disposable cache"),
        )));
    }
    let grant = authorize_grantee_root(
        inst.roster(),
        &spec.grantee,
        &spec.root,
        FilesGrantMode::ReadWrite,
    )
    .map_err(|r| PolicyOutcome::Denied(DenyReason::UnauthorizedGrant(r.message().to_owned())))?;
    let decl = match_declaration(inst.declarations(), spec)?;
    let owner_seat = match decl.owner() {
        DisposableOwner::Shared => None,
        DisposableOwner::EndedSeat => {
            let seat = decl.capture_seat(&spec.relative).ok_or_else(|| {
                PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(format!(
                    "{:?} does not match canonical seat spelling for {:?}",
                    spec.relative,
                    decl.path()
                )))
            })?;
            Some(seat)
        }
    };
    let out_power = resolve_granted_root_readonly(inst.roots(), grant).map_err(|r| {
        PolicyOutcome::Denied(DenyReason::UnauthorizedGrant(r.message().to_owned()))
    })?;
    let witness = witness_target(&out_power, &spec.relative)?;
    let full_path = out_power.root().join(&spec.relative);
    Ok(ResolvedTarget {
        grantee: spec.grantee.clone(),
        root_name: spec.root.clone(),
        relative: spec.relative.clone(),
        key: decl.key(),
        owner: decl.owner(),
        owner_seat,
        out_power,
        full_path,
        witness,
        expected_generation: spec.expected_generation,
    })
}

fn match_declaration<'a>(
    declarations: &'a [DisposableCache],
    spec: &TargetSpec,
) -> Result<&'a DisposableCache, PolicyOutcome> {
    let candidates: Vec<&DisposableCache> = declarations
        .iter()
        .filter(|d| d.grantee() == spec.grantee && d.root() == spec.root)
        .collect();
    if candidates.is_empty() {
        return Err(PolicyOutcome::Denied(DenyReason::UndeclaredPath(format!(
            "no disposableCache declaration for grantee {:?} root {:?}",
            spec.grantee, spec.root
        ))));
    }
    if let Some(exact) = candidates
        .iter()
        .copied()
        .find(|d| d.owner() == DisposableOwner::Shared && d.path() == spec.relative)
    {
        return Ok(exact);
    }
    if let Some(captured) = candidates.iter().copied().find(|d| {
        d.owner() == DisposableOwner::EndedSeat && d.capture_seat(&spec.relative).is_some()
    }) {
        return Ok(captured);
    }
    if let Some(decl) = candidates
        .iter()
        .copied()
        .find(|d| d.owner() == DisposableOwner::EndedSeat)
    {
        return Err(PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(
            format!(
                "path {:?} does not match canonical seat template {:?}",
                spec.relative,
                decl.path()
            ),
        )));
    }
    Err(PolicyOutcome::Denied(DenyReason::UndeclaredPath(format!(
        "path {:?} under {:?}/{:?} is not declared",
        spec.relative, spec.grantee, spec.root
    ))))
}

fn check_host_overlaps(
    inst: &CheckedInstallation<'_>,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    let mut forbidden = vec![
        inst.roots().config.clone(),
        inst.roots().artifacts.clone(),
        inst.home().state_dir.join(SEAT_ROOTS_DIR),
    ];
    for dir in RESERVED_STATE_DIRS {
        forbidden.push(inst.home().state_dir.join(dir));
    }
    for name in inst.shared_caches().keys() {
        forbidden.push(inst.home().state_dir.join("shared-caches").join(name));
    }
    for target in targets {
        for blocked in &forbidden {
            if compare_witness_to_prospective_path(&target.witness, blocked).may_overlap() {
                return Err(PolicyOutcome::Denied(DenyReason::UnmediatedHostOverlap(
                    format!(
                        "target {} overlaps protected host path {}",
                        target.full_path.display(),
                        blocked.display()
                    ),
                )));
            }
        }
    }
    Ok(())
}

fn check_grant_and_plugin_overlaps(
    inst: &CheckedInstallation<'_>,
    consumers: &ObservedConsumers,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    for (grantee, grants) in &inst.roster().grants {
        let roots = grants
            .files
            .iter()
            .map(|f| f.root.as_str())
            .chain(grants.roots.iter().map(|r| r.root.as_str()));
        for root in roots {
            check_grant_root_overlap(inst.roots(), grantee, root, targets)?;
        }
    }
    check_plugin_accesses(inst.roots(), consumers, targets)
}

fn check_grant_root_overlap(
    roots: &WorldRoots,
    grantee: &str,
    root: &str,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    let root_path = granted_path(roots, root);
    let overlaps = targets.iter().any(|target| {
        let same_declaring = grantee == target.grantee && root == target.root_name;
        !same_declaring
            && compare_witness_to_prospective_path(&target.witness, &root_path).may_overlap()
    });
    if overlaps {
        return Err(PolicyOutcome::Denied(DenyReason::OverlappingFilesGrant {
            grantee: grantee.to_owned(),
            root: root.to_owned(),
        }));
    }
    Ok(())
}

fn check_plugin_accesses(
    roots: &WorldRoots,
    consumers: &ObservedConsumers,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    for plugin in &consumers.plugin_accesses {
        if plugin.mediated == Mediation::Mediated {
            continue;
        }
        let root_path = granted_path(roots, &plugin.root);
        for target in targets {
            if compare_witness_to_prospective_path(&target.witness, &root_path).may_overlap() {
                return Err(PolicyOutcome::Denied(DenyReason::OverlappingPluginAccess(
                    format!(
                        "unmediated plugin {} (grantee {}, root {}) overlaps {}",
                        plugin.piece,
                        plugin.grantee,
                        plugin.root,
                        target.full_path.display()
                    ),
                )));
            }
        }
    }
    Ok(())
}

fn check_process_grants(
    inst: &CheckedInstallation<'_>,
    consumers: &ObservedConsumers,
) -> Result<(), PolicyOutcome> {
    if consumers.process_confinement == Confinement::ProvenConfined {
        return Ok(());
    }
    for (grantee, grants) in &inst.roster().grants {
        if let Some(proc) = grants.process.first() {
            return Err(PolicyOutcome::Denied(DenyReason::UnconfinedProcessAccess {
                grantee: grantee.clone(),
                executable: proc.executable.clone(),
            }));
        }
    }
    Ok(())
}

fn check_publishers_denied(
    consumers: &ObservedConsumers,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    for pub_entry in &consumers.publishers {
        if pub_entry.participation == PublisherParticipation::Participates {
            continue;
        }
        let touches = pub_entry.reachable_paths.is_empty()
            || pub_entry.reachable_paths.iter().any(|p| {
                targets
                    .iter()
                    .any(|t| compare_witness_to_prospective_path(&t.witness, p).may_overlap())
            });
        if touches {
            return Err(PolicyOutcome::Denied(
                DenyReason::NonParticipatingPublisher(pub_entry.id.clone()),
            ));
        }
    }
    Ok(())
}

fn verify_targets_physical(targets: &[ResolvedTarget]) -> Result<(), PolicyOutcome> {
    for target in targets {
        verify_target_physical_path(&target.out_power, &target.relative)?;
    }
    Ok(())
}

fn check_worker_outputs(
    roots: &WorldRoots,
    targets: &[ResolvedTarget],
    worker_outputs: &[WorkerOutput],
) -> Result<(), PolicyOutcome> {
    for output in worker_outputs {
        let effective = resolve_worker_output_path(output, None).ok_or_else(|| {
            PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(format!(
                "worker output {} has no authoritative absolute base",
                output.label
            )))
        })?;
        if !any_physically_contained(roots, &effective, targets)? {
            return Err(PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(
                format!(
                    "worker output {} ({}) lies outside physically proven coverage",
                    output.label,
                    effective.display()
                ),
            )));
        }
    }
    Ok(())
}

pub(super) fn resolve_worker_output_path(
    output: &WorkerOutput,
    fallback_base: Option<&Path>,
) -> Option<PathBuf> {
    if output.path.is_absolute() {
        return (!has_parent_dir(&output.path)).then(|| output.path.clone());
    }
    let base = output.base.as_deref().or(fallback_base)?;
    if !base.is_absolute() || has_parent_dir(base) || has_parent_dir(&output.path) {
        return None;
    }
    Some(base.join(&output.path))
}

fn has_parent_dir(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn any_physically_contained(
    roots: &WorldRoots,
    candidate: &Path,
    targets: &[ResolvedTarget],
) -> Result<bool, PolicyOutcome> {
    for target in targets {
        let declared_root = granted_path(roots, &target.root_name);
        if is_physically_contained(candidate, target, &declared_root)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_seating_config_paths(
    inst: &CheckedInstallation<'_>,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    for (role, role_cfg) in &inst.seating().roles {
        for (key, val) in inst.seating().effective_options(role) {
            check_config_value_paths(inst.roots(), (role, &key), &val, targets)?;
        }
        for profile in &role_cfg.profiles {
            for (key, val) in &profile.cfg {
                let field = format!("{}.{key}", profile.key());
                check_config_value_paths(inst.roots(), (role, &field), val, targets)?;
            }
        }
    }
    Ok(())
}

fn check_config_value_paths(
    roots: &WorldRoots,
    (role, field): (&str, &str),
    val: &ExactJson,
    targets: &[ResolvedTarget],
) -> Result<(), PolicyOutcome> {
    let mut strings = Vec::new();
    collect_json_strings(val, &mut strings);
    for text in strings {
        let candidate = Path::new(text);
        if !candidate.is_absolute() {
            continue;
        }
        let touches = targets
            .iter()
            .any(|t| compare_witness_to_prospective_path(&t.witness, candidate).may_overlap());
        if touches && !any_physically_contained(roots, candidate, targets)? {
            return Err(PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(
                format!(
                    "role {role} config {field} points outside physically proven target {text}"
                ),
            )));
        }
    }
    Ok(())
}

fn collect_json_strings<'a>(val: &'a ExactJson, out: &mut Vec<&'a str>) {
    match val {
        ExactJson::String(s) => out.push(s.as_str()),
        ExactJson::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        ExactJson::Object(map) => {
            for v in map.values() {
                collect_json_strings(v, out);
            }
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => {}
    }
}

type DurableHits = (Vec<Binding>, Vec<Pending>);

fn join_durable_obligations(
    targets: &[ResolvedTarget],
    uses: &[Binding],
    pending: &[Pending],
) -> Result<DurableHits, PolicyOutcome> {
    let mut hit_uses = Vec::new();
    for binding in uses {
        if check_binding_overlap(targets, binding)? {
            hit_uses.push(binding.clone());
        }
    }
    let hit_pending = pending
        .iter()
        .filter(|op| pending_overlaps_targets(targets, op))
        .cloned()
        .collect();
    Ok((hit_uses, hit_pending))
}

fn check_binding_overlap(
    targets: &[ResolvedTarget],
    binding: &Binding,
) -> Result<bool, PolicyOutcome> {
    let witnesses = binding_witnesses(binding);
    let mut matched_target: Option<&ResolvedTarget> = None;
    for target in targets {
        let overlaps = if witnesses.is_empty() {
            true
        } else {
            witnesses
                .iter()
                .any(|w| compare_prospective_witnesses(&target.witness, w).may_overlap())
        };
        if overlaps {
            matched_target = Some(target);
            break;
        }
    }
    let Some(target) = matched_target else {
        return Ok(false);
    };
    if let Some(expected) = target.expected_generation
        && expected != binding.path.generation
    {
        return Err(PolicyOutcome::Denied(DenyReason::GenerationMismatch {
            path: target.full_path.display().to_string(),
            expected,
            actual: binding.path.generation,
        }));
    }
    Ok(true)
}

pub(super) fn binding_witnesses(binding: &Binding) -> Vec<PhysicalWitness> {
    let mut out = Vec::new();
    let gkey = generation_key(&binding.path.root, &binding.path.relative);
    if !binding.evidence.is_empty()
        && let Ok(ev) = AttemptEvidence::decode(&binding.evidence)
        && let Some(w) = ev.witnesses.get(&gkey)
    {
        out.push(w.clone());
    }
    let full = reserved_full_path(&binding.path);
    if let Some(live) = witness_absolute(&full) {
        out.push(live);
    }
    out
}

fn pending_overlaps_targets(targets: &[ResolvedTarget], op: &Pending) -> bool {
    op.paths.iter().any(|p| {
        let full = reserved_full_path(p);
        targets
            .iter()
            .any(|t| compare_witness_to_prospective_path(&t.witness, &full).may_overlap())
    })
}

fn collect_protected_witnesses(
    targets: &[ResolvedTarget],
    uses: &[Binding],
    pending: &[Pending],
) -> Vec<PhysicalWitness> {
    let mut out: Vec<PhysicalWitness> = targets.iter().map(|t| t.witness.clone()).collect();
    for b in uses {
        out.extend(binding_witnesses(b));
    }
    for op in pending {
        for p in &op.paths {
            if let Some(w) = witness_absolute(&reserved_full_path(p)) {
                out.push(w);
            }
        }
    }
    out
}

fn collect_plan_seats_and_consumers(
    inst: &CheckedInstallation<'_>,
    consumers: &ObservedConsumers,
    plan: &mut CoveragePlan,
) -> Result<(), PolicyOutcome> {
    for target in &plan.targets {
        if let Some(seat) = &target.owner_seat {
            plan.seat_ids.insert(seat.clone());
        }
    }
    for binding in &plan.overlapping_uses {
        if let Some(seat) = super::super::disk::canonical_seat_id(&binding.seat) {
            plan.seat_ids.insert(seat);
        } else if !binding.seat.starts_with("publisher:") {
            return Err(PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(
                format!(
                    "binding {} names noncanonical subject {:?}",
                    binding.attempt, binding.seat
                ),
            )));
        }
    }
    for raw in &consumers.extra_route_seats {
        let seat = require_canonical_route_seat(raw, "extra route")?;
        plan.seat_ids.insert(seat);
    }
    collect_runtime_consumers(inst, consumers, plan)?;
    Ok(())
}

pub(super) fn require_canonical_route_seat(
    raw: &str,
    source: &str,
) -> Result<SeatId, PolicyOutcome> {
    super::super::disk::canonical_seat_id(raw).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(format!(
            "unrecognized {source} seat {raw:?}"
        )))
    })
}

pub(super) fn seat_routes_provably_disjoint(
    seating: &SeatingConfig,
    role: &str,
    runner_entry: Option<&SeatRunnerEntry>,
    typed_route: Option<&RouteOutputSet>,
    protected: &[PhysicalWitness],
) -> bool {
    let Some(RouteOutputSet::Complete {
        pinned_cwd,
        confinement: Confinement::ProvenConfined,
        outputs,
    }) = typed_route
    else {
        return false;
    };
    if outputs.is_empty()
        || !pinned_cwd.is_absolute()
        || has_parent_dir(pinned_cwd)
        || witness_absolute(pinned_cwd).is_none()
    {
        return false;
    }
    let outputs_disjoint = outputs.iter().all(|out| {
        let Some(resolved) = resolve_worker_output_path(out, Some(pinned_cwd)) else {
            return false;
        };
        protected
            .iter()
            .all(|w| compare_witness_to_prospective_path(w, &resolved).is_disjoint())
    });
    if !outputs_disjoint {
        return false;
    }
    let eff_ok = seating
        .effective_options(role)
        .iter()
        .all(|(k, v)| option_disjoint(k, v, protected));
    let profiles_ok = seating.roles.get(role).is_none_or(|cfg| {
        cfg.profiles
            .iter()
            .all(|p| p.cfg.iter().all(|(k, v)| option_disjoint(k, v, protected)))
    });
    if !eff_ok || !profiles_ok {
        return false;
    }
    let Some(entry) = runner_entry else {
        return false;
    };
    once(&entry.primary)
        .chain(&entry.pending_cleanup)
        .all(|route| {
            route
                .options
                .iter()
                .all(|(k, v)| option_disjoint(k, v, protected))
        })
}

fn option_disjoint(key: &str, val: &ExactJson, protected: &[PhysicalWitness]) -> bool {
    let path_key = key_implies_path(key);
    match val {
        ExactJson::String(text) => {
            let p = Path::new(text);
            if p.is_absolute() {
                protected
                    .iter()
                    .all(|w| compare_witness_to_prospective_path(w, p).is_disjoint())
            } else {
                !path_key
            }
        }
        ExactJson::Array(items) => {
            if path_key && items.is_empty() {
                return false;
            }
            items
                .iter()
                .all(|item| option_disjoint(key, item, protected))
        }
        ExactJson::Object(map) => {
            if path_key && map.is_empty() {
                return false;
            }
            map.iter().all(|(k, v)| option_disjoint(k, v, protected))
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => !path_key,
    }
}

fn key_implies_path(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("dir")
        || lower.contains("path")
        || lower.contains("root")
        || lower.contains("cache")
        || lower.contains("workspace")
        || lower.contains("worktree")
}

fn collect_runtime_consumers(
    inst: &CheckedInstallation<'_>,
    consumers: &ObservedConsumers,
    plan: &mut CoveragePlan,
) -> Result<(), PolicyOutcome> {
    let target_paths: Vec<PathBuf> = plan.targets.iter().map(|t| t.full_path.clone()).collect();
    collect_active_publishers(consumers, plan);
    if !consumers.pending_starts.is_empty() {
        collect_pending_starts(consumers, plan)?;
    }
    collect_holds_and_descriptors(consumers, plan)?;
    collect_surviving_children(consumers, plan)?;
    for role in inst.seating().roles.keys() {
        plan.consumers.push(ConsumerRecord {
            actor: role.clone(),
            route: String::from("seating"),
            paths: target_paths.clone(),
            status: UserStatus::PotentialGated,
        });
    }
    Ok(())
}

fn collect_active_publishers(consumers: &ObservedConsumers, plan: &mut CoveragePlan) {
    for pub_entry in &consumers.publishers {
        if pub_entry.state == PublisherState::Exited {
            continue;
        }
        let touches = pub_entry.reachable_paths.is_empty()
            || any_prospective_may_overlap(&plan.protected_witnesses, &pub_entry.reachable_paths);
        if touches {
            plan.consumers.push(ConsumerRecord {
                actor: format!("publisher:{}", pub_entry.id),
                route: String::from("publisher"),
                paths: pub_entry.reachable_paths.clone(),
                status: UserStatus::Outstanding(DeferReason::ActiveOwner(format!(
                    "publisher:{}",
                    pub_entry.id
                ))),
            });
        }
    }
}

fn collect_pending_starts(
    consumers: &ObservedConsumers,
    plan: &mut CoveragePlan,
) -> Result<(), PolicyOutcome> {
    for start in &consumers.pending_starts {
        if start.paths.is_empty()
            || any_prospective_may_overlap(&plan.protected_witnesses, &start.paths)
        {
            if let Subject::Seat(raw) = &start.subject {
                plan.seat_ids
                    .insert(require_canonical_route_seat(raw, "pending start")?);
            }
            plan.consumers.push(ConsumerRecord {
                actor: subject_label(&start.subject),
                route: start.route.clone(),
                paths: start.paths.clone(),
                status: UserStatus::Outstanding(DeferReason::PendingStart(subject_label(
                    &start.subject,
                ))),
            });
        }
    }
    Ok(())
}

fn collect_holds_and_descriptors(
    consumers: &ObservedConsumers,
    plan: &mut CoveragePlan,
) -> Result<(), PolicyOutcome> {
    for hold in &consumers.terminal_holds {
        if hold.paths.is_empty()
            || any_prospective_may_overlap(&plan.protected_witnesses, &hold.paths)
        {
            plan.seat_ids
                .insert(require_canonical_route_seat(&hold.seat, "terminal hold")?);
            plan.consumers.push(ConsumerRecord {
                actor: hold.seat.clone(),
                route: hold.surface.clone(),
                paths: hold.paths.clone(),
                status: UserStatus::Outstanding(DeferReason::SeatHeld(hold.seat.clone())),
            });
        }
    }
    for desc in &consumers.retained_descriptors {
        let blocks = plan
            .protected_witnesses
            .iter()
            .any(|w| compare_witness_to_open_object(w, desc.witness.as_ref()).may_overlap());
        if blocks {
            plan.consumers.push(ConsumerRecord {
                actor: desc.holder.clone(),
                route: String::from("descriptor"),
                paths: vec![desc.path.clone()],
                status: UserStatus::Outstanding(DeferReason::RetainedDescriptor {
                    holder: desc.holder.clone(),
                    path: desc.path.display().to_string(),
                }),
            });
        }
    }
    Ok(())
}

fn collect_surviving_children(
    consumers: &ObservedConsumers,
    plan: &mut CoveragePlan,
) -> Result<(), PolicyOutcome> {
    for child in &consumers.surviving_children {
        let prospective_blocks = child.prospective_outputs.iter().any(|p| {
            plan.protected_witnesses
                .iter()
                .any(|w| compare_historical_target_to_prospective_path(w, p).may_overlap())
        });
        let retained_blocks = match &child.retained_objects {
            ChildRetainedObjects::Unknown => true,
            ChildRetainedObjects::Proven(witnesses) => witnesses.iter().any(|cw| {
                plan.protected_witnesses
                    .iter()
                    .any(|w| compare_witness_to_open_object(w, Some(cw)).may_overlap())
            }),
        };
        if prospective_blocks || retained_blocks {
            if let Some(raw) = &child.seat {
                plan.seat_ids
                    .insert(require_canonical_route_seat(raw, "surviving child")?);
            }
            plan.consumers.push(ConsumerRecord {
                actor: child
                    .seat
                    .clone()
                    .unwrap_or_else(|| child.launch_id.clone()),
                route: String::from("surviving-child"),
                paths: child.prospective_outputs.clone(),
                status: UserStatus::Outstanding(DeferReason::SurvivingChild {
                    launch_id: child.launch_id.clone(),
                    detail: String::from("surviving child retains coverage after restart"),
                }),
            });
        }
    }
    Ok(())
}

pub(super) fn subject_label(subject: &Subject) -> String {
    match subject {
        Subject::Seat(seat) => seat.clone(),
        Subject::Publisher(id) => format!("publisher:{id}"),
    }
}

pub(super) fn reserved_full_path(path: &ReservedPath) -> PathBuf {
    Path::new(&path.root).join(&path.relative)
}

fn granted_path(roots: &WorldRoots, root: &str) -> PathBuf {
    if root == "config" {
        roots.config.clone()
    } else {
        roots.granted.join(root)
    }
}

fn any_prospective_may_overlap(protected: &[PhysicalWitness], others: &[PathBuf]) -> bool {
    others.iter().any(|p| {
        protected
            .iter()
            .any(|w| compare_witness_to_prospective_path(w, p).may_overlap())
    })
}
