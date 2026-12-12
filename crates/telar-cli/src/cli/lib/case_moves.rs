use super::config::SeatingConfig;
use super::configuration::ConfigFailure;
use super::draft::{MaybeSendGate, OpenedTrail, build_send_gate, engine_err};
use super::home::{CASE_PINS, CasePins, InstallationHome};
use super::host_runner::check_displaced_cleanup_routes;
use super::js_transport::JsTransport;
use super::observers::{moved_check_refusals, verify_open_case_observers};
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::verify_runner_route_on_transport;
use core::slice;
use std::collections::BTreeMap;
use telar_core::case::{
    AdoptionPlan, CaseMove, CaseSnapshot, Engine, EngineError, MovePlan, Refusal,
};
use telar_core::protocol::{CaseId, CasesHash, CasesSpec, InstallationSpec};
use telar_core::trail::TrailStore;
use telar_core::world::Clock;
use telar_js::VerifiedModule;
use telar_powers::process::CallDeadline;
use telar_scenario::runner::{PreparedMoves, prepare_moves};

pub(super) struct AdoptPreflight {
    pub plan: AdoptionPlan,
    pub gate: MaybeSendGate,
}

pub(super) struct AdoptAndMove {
    pub changed: bool,
    pub delta_lines: Vec<String>,
    pub move_lines: Vec<String>,
}

struct MoveOutcome {
    any_moved: bool,
    lines: Vec<String>,
}

struct MoveIteration {
    lines: Vec<String>,
    pins: BTreeMap<CaseId, String>,
}

pub(super) type AdoptTarget<'a> = (
    &'a InstallationSpec,
    &'a VerifiedModule,
    &'a InstallationHome,
);

pub(super) fn verify_displaced_with_module(
    module: &VerifiedModule,
    home: &InstallationHome,
    opened: &OpenedTrail,
    seating: Option<&SeatingConfig>,
) -> Result<Option<Refusal>, String> {
    let mut transport: Option<JsTransport> = None;
    check_displaced_cleanup_routes(home, opened, seating, |path, route| {
        if transport.is_none() {
            transport = Some(
                JsTransport::open(module, CallDeadline::default_call())
                    .map_err(|e| e.to_string())?,
            );
        }
        let Some(active) = transport.as_mut() else {
            return Err(String::from("RUNNER_ERROR: failed to initialize JS runner"));
        };
        verify_runner_route_on_transport(active, path, &route.runner, &route.options)
            .map_err(|r| render_refusal(&r))
    })
}

pub(super) fn format_adoption_delta(plan: &AdoptionPlan) -> Vec<String> {
    let mut lines = Vec::new();
    if plan.previous != plan.next {
        lines.push(format!("cases {} -> {}", plan.previous, plan.next));
    }
    match &plan.previous_roster {
        Some(prev) if prev != &plan.roster => {
            lines.push(format!("roster {prev} -> {}", plan.roster));
        }
        None => lines.push(format!("roster new {}", plan.roster)),
        Some(_) => {}
    }
    if plan.previous_rules != plan.rules {
        lines.push(format!("rules {} -> {}", plan.previous_rules, plan.rules));
    }
    let open_total: usize = plan.open_by_version.values().sum();
    if !lines.is_empty() && open_total > 0 {
        lines.push(format!("open cases: {open_total}"));
    }
    lines
}

pub(super) fn trail_open_failure(msg: String) -> ConfigFailure {
    if let Some(detail) = msg.strip_prefix("PLUGIN_REQUIRED: ") {
        return ConfigFailure::Refused(cli_refusal(
            "PLUGIN_REQUIRED",
            detail,
            "Keep open cases' send hook plugin filled, or wait for open cases on the older version to close.",
        ));
    }
    ConfigFailure::Failed(msg)
}

fn build_adopt_gate(
    opened: &OpenedTrail,
    spec: &InstallationSpec,
) -> Result<MaybeSendGate, ConfigFailure> {
    if spec.cases().hooks().send == opened.engine.cases_spec().hooks().send {
        return Ok(None);
    }
    build_send_gate(spec.cases().hooks().send.as_ref(), &opened.plugins).map_err(|err| {
        ConfigFailure::Refused(cli_refusal(
            "PLUGIN_REQUIRED",
            err.to_string(),
            "provide a locked installation plugin that fills hooks.send",
        ))
    })
}

pub(super) fn check_adopt_preflight(
    opened: &OpenedTrail,
    (spec, module, home): AdoptTarget<'_>,
) -> Result<AdoptPreflight, ConfigFailure> {
    let plan = opened
        .engine
        .plan_adoption(spec)
        .map_err(|err| ConfigFailure::Refused(err.to_refusal()))?;
    if !plan.has_changes() {
        return Ok(AdoptPreflight { plan, gate: None });
    }
    if let Some(refusal) = verify_displaced_with_module(module, home, opened, None)? {
        return Err(ConfigFailure::Refused(refusal));
    }
    if let Some(refusal) = verify_open_case_observers(module, opened)? {
        return Err(ConfigFailure::Refused(refusal));
    }
    let gate = build_adopt_gate(opened, spec)?;
    Ok(AdoptPreflight { plan, gate })
}

pub(super) fn adopt_and_move_in_tx(
    opened: &mut OpenedTrail,
    (spec, module, home): AdoptTarget<'_>,
    preflight: AdoptPreflight,
) -> Result<AdoptAndMove, String> {
    let adopted = preflight.plan.has_changes();
    let delta_lines = format_adoption_delta(&preflight.plan);
    if adopted {
        drop(
            opened
                .engine
                .adopt_spec(spec.clone(), preflight.gate)
                .map_err(|err| render_refusal(&err.to_refusal()))?,
        );
    }
    let outcome = move_open_cases_in_tx(opened, module, home)?;
    let advanced = if adopted || outcome.any_moved {
        opened
            .engine
            .advance_slot_waiters()
            .map_err(|err| render_refusal(&err.to_refusal()))?
    } else {
        Vec::new()
    };
    Ok(AdoptAndMove {
        changed: adopted || outcome.any_moved || !advanced.is_empty(),
        delta_lines,
        move_lines: outcome.lines,
    })
}

pub(super) fn adopt_and_move_for_host(
    opened: &mut OpenedTrail,
    target @ (spec, module, home): AdoptTarget<'_>,
    fingerprint_matches: impl FnOnce() -> bool,
) -> Result<bool, String> {
    let plan = opened
        .engine
        .plan_adoption(spec)
        .map_err(|err| render_refusal(&err.to_refusal()))?;
    let move_plan = opened.engine.plan_moves(opened.engine.cases_spec());
    if !plan.has_changes() && move_plan.moves.is_empty() {
        if move_plan.pinned.is_empty() {
            let previous: CasePins = home.read_state_map(CASE_PINS).unwrap_or_default();
            if !previous.is_empty() {
                home.write_state_map(CASE_PINS, &CasePins::new())?;
            }
        } else {
            drop(move_open_cases_in_tx(opened, module, home)?);
        }
        return Ok(true);
    }
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(spec.cases()))?;
    if !fingerprint_matches() {
        opened.commit()?;
        return Ok(false);
    }
    let preflight = check_adopt_preflight(opened, target).map_err(|failure| match failure {
        ConfigFailure::Refused(refusal) => render_refusal(&refusal),
        ConfigFailure::Failed(msg) => msg,
    })?;
    drop(adopt_and_move_in_tx(opened, target, preflight)?);
    opened.commit()?;
    Ok(true)
}

fn move_open_cases_in_tx(
    opened: &mut OpenedTrail,
    module: &VerifiedModule,
    home: &InstallationHome,
) -> Result<MoveOutcome, String> {
    let next = opened.engine.cases_spec().clone();
    let previous: CasePins = home.read_state_map(CASE_PINS).unwrap_or_default();
    let mut moved_lines = Vec::new();
    let final_pins = loop {
        let step = run_move_iteration(opened, module, &next)?;
        if step.lines.is_empty() {
            break step.pins;
        }
        moved_lines.extend(step.lines);
    };
    let any_moved = !moved_lines.is_empty();
    let next_pins = pin_map(final_pins.clone());
    if next_pins != previous {
        home.write_state_map(CASE_PINS, &next_pins)?;
    }
    let pinned_lines = (final_pins.into_iter()).map(|(case, why)| format!("PINNED {case} {why}"));
    moved_lines.extend(pinned_lines);
    Ok(MoveOutcome {
        any_moved,
        lines: moved_lines,
    })
}

fn run_move_iteration(
    opened: &mut OpenedTrail,
    module: &VerifiedModule,
    next: &CasesSpec,
) -> Result<MoveIteration, String> {
    let prepared = prepare_moves(&opened.engine, &opened.plugins, next);
    let mut pins: BTreeMap<CaseId, String> = prepared.pinned.into_iter().collect();
    if !prepared.moves.is_empty() {
        pins.extend(moved_check_refusals(
            module,
            opened,
            (&prepared.moves, next),
        )?);
    }
    let moves: Vec<CaseMove> = (prepared.moves.into_iter())
        .filter(|mv| !pins.contains_key(&mv.case))
        .collect();
    if moves.is_empty() {
        return Ok(MoveIteration {
            lines: Vec::new(),
            pins,
        });
    }
    let from_versions: BTreeMap<CaseId, CasesHash> = (moves.iter())
        .filter_map(|mv| {
            let from = opened.engine.snapshot(&mv.case)?.spec_version().clone();
            Some((mv.case.clone(), from))
        })
        .collect();
    let applied = move_all_that_can(opened, moves, &mut pins)?;
    let to = next.cases_hash();
    let lines = applied
        .iter()
        .filter_map(|mv| Some(format_move_line(mv, from_versions.get(&mv.case)?, to)))
        .collect();
    Ok(MoveIteration { lines, pins })
}

fn pin_map(pins: impl IntoIterator<Item = (CaseId, String)>) -> CasePins {
    (pins.into_iter())
        .map(|(case, why)| (case.as_str().to_owned(), why))
        .collect()
}

fn move_all_that_can(
    opened: &mut OpenedTrail,
    mut moves: Vec<CaseMove>,
    pins: &mut BTreeMap<CaseId, String>,
) -> Result<Vec<CaseMove>, String> {
    loop {
        match opened.engine.move_cases(&moves) {
            Ok(entries) if entries.is_empty() => return Ok(Vec::new()),
            Ok(_) => return Ok(moves),
            Err(EngineError::CaseMoveRefused { case_id, reason }) => {
                let Some(at) = moves.iter().position(|mv| mv.case.as_str() == case_id) else {
                    return Err(format!("CASE_MOVE_REFUSED: {case_id}: {reason}"));
                };
                pins.insert(moves.remove(at).case, reason);
            }
            Err(err) => return Err(engine_err(&err)),
        }
    }
}

pub(super) struct PinnedRow {
    pub case: CaseId,
    pub version: CasesHash,
    pub why: String,
}

pub(super) fn pinned_rows<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    pins: &CasePins,
) -> Vec<PinnedRow> {
    let MovePlan { moves, pinned } = engine.plan_moves(engine.cases_spec());
    let version = |case: &CaseId| {
        engine
            .snapshot(case)
            .map(|s: &CaseSnapshot| s.spec_version().clone())
    };
    let waiting = moves.into_iter().filter_map(|case| {
        let why =
            (pins.get(case.as_str()).cloned()).unwrap_or_else(|| String::from("not moved yet"));
        Some(PinnedRow {
            version: version(&case)?,
            case,
            why,
        })
    });
    let failed = pinned.into_iter().map(|p| PinnedRow {
        why: (pins.get(p.case.as_str()).cloned()).unwrap_or_else(|| p.problem.to_string()),
        case: p.case,
        version: p.version,
    });
    let mut rows: Vec<PinnedRow> = failed.chain(waiting).collect();
    rows.sort_by(|a, b| a.case.cmp(&b.case));
    rows
}

fn format_move_line(mv: &CaseMove, from: &CasesHash, to: &CasesHash) -> String {
    let upcast =
        (mv.upcast.as_ref()).map_or_else(String::new, |up| format!(" upcast {}", up.upcaster));
    format!("MOVE {} {from} -> {to}{upcast}", mv.case)
}

pub(super) fn move_lines<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    prepared: PreparedMoves,
    (next, refused): (&CasesSpec, &BTreeMap<CaseId, String>),
) -> Vec<String> {
    let to = next.cases_hash();
    let move_lines = prepared.moves.into_iter().filter_map(|mv| {
        if let Some(why) = refused.get(&mv.case) {
            return Some(format!("PINNED {} {why}", mv.case));
        }
        let from = engine.snapshot(&mv.case)?.spec_version();
        Some(format_move_line(&mv, from, to))
    });
    let pinned_lines =
        (prepared.pinned.into_iter()).map(|(case, why)| format!("PINNED {case} {why}"));
    move_lines.chain(pinned_lines).collect()
}
