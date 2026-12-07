use super::config::HostConfig;
use super::draft::{OpenedTrail, engine_err};
use super::home::{CASE_PINS, CasePins, InstallationHome};
use super::installation::verified_installation_in;
use super::observers::moved_check_refusals;
use super::refusal::render_refusal;
use core::slice;
use std::collections::BTreeMap;
use telar_core::case::{CaseSnapshot, Engine, EngineError, MovePlan};
use telar_core::protocol::{CaseId, CasesHash, CasesSpec};
use telar_core::trail::TrailStore;
use telar_core::world::Clock;

pub(super) fn move_pinned_cases(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<(), String> {
    let plan = opened.engine.plan_moves(opened.engine.cases_spec());
    let mut pins =
        match verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))? {
            Some((_source, module)) => moved_check_refusals(&module, opened, &plan.moves)?,
            None => BTreeMap::new(),
        };
    let mut moves: Vec<CaseId> = (plan.moves.into_iter())
        .filter(|case| !pins.contains_key(case))
        .collect();
    let any_moved = loop {
        match opened.engine.move_cases(&moves) {
            Ok(entries) => break !entries.is_empty(),
            Err(EngineError::CaseMoveRefused { case_id, reason }) => {
                let Some(at) = moves.iter().position(|c| c.as_str() == case_id) else {
                    return Err(format!("CASE_MOVE_REFUSED: {case_id}: {reason}"));
                };
                pins.insert(moves.remove(at), reason);
            }
            Err(err) => return Err(engine_err(&err)),
        }
    };
    let pins: BTreeMap<String, String> = (pins.into_iter())
        .map(|(case, why)| (case.as_str().to_owned(), why))
        .collect();
    home.write_state_map(CASE_PINS, &pins)?;
    if !any_moved {
        return Ok(());
    }
    opened.commit()?;
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))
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
        case: p.case,
        version: p.version,
        why: p.problem.to_string(),
    });
    let mut rows: Vec<PinnedRow> = failed.chain(waiting).collect();
    rows.sort_by(|a, b| a.case.cmp(&b.case));
    rows
}

pub(super) fn move_lines<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    next: &CasesSpec,
) -> Vec<String> {
    let MovePlan { moves, pinned } = engine.plan_moves(next);
    let to = next.cases_hash();
    let move_lines = moves.into_iter().filter_map(|case| {
        let from = engine.snapshot(&case)?.spec_version();
        Some(format!("MOVE {case} {from} -> {to}"))
    });
    let pinned_lines = (pinned.into_iter()).map(|p| format!("PINNED {} {}", p.case, p.problem));
    move_lines.chain(pinned_lines).collect()
}
