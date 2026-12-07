use super::config::HostConfig;
use super::draft::{OpenedTrail, engine_err};
use super::home::{CASE_PINS, CasePins, InstallationHome};
use super::installation::verified_installation_in;
use super::observers::moved_check_refusals;
use super::refusal::render_refusal;
use core::slice;
use std::collections::BTreeMap;
use telar_core::case::{CaseMove, CaseSnapshot, Engine, EngineError, MovePlan};
use telar_core::protocol::{CaseId, CasesHash, CasesSpec};
use telar_core::trail::TrailStore;
use telar_core::world::Clock;
use telar_scenario::runner::{PreparedMoves, prepare_moves};

pub(super) fn move_pinned_cases(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<(), String> {
    let next = opened.engine.cases_spec();
    let prepared = prepare_moves(&opened.engine, &opened.plugins, next);
    let previous: CasePins = home.read_state_map(CASE_PINS).unwrap_or_default();
    if prepared.moves.is_empty() && pin_map(prepared.pinned.clone()) == previous {
        return Ok(());
    }
    let mut pins: BTreeMap<CaseId, String> = prepared.pinned.into_iter().collect();
    if let Some((_source, module)) =
        verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))?
    {
        pins.extend(moved_check_refusals(
            &module,
            opened,
            (&prepared.moves, next),
        )?);
    }
    let moves: Vec<CaseMove> = (prepared.moves.into_iter())
        .filter(|mv| !pins.contains_key(&mv.case))
        .collect();
    let any_moved = move_all_that_can(opened, moves, &mut pins)?;
    let pins = pin_map(pins);
    if pins != previous {
        home.write_state_map(CASE_PINS, &pins)?;
    }
    if !any_moved {
        return Ok(());
    }
    opened.commit()?;
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))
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
) -> Result<bool, String> {
    loop {
        match opened.engine.move_cases(&moves) {
            Ok(entries) => return Ok(!entries.is_empty()),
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
        let upcast =
            (mv.upcast.as_ref()).map_or_else(String::new, |up| format!(" upcast {}", up.upcaster));
        Some(format!("MOVE {} {from} -> {to}{upcast}", mv.case))
    });
    let pinned_lines =
        (prepared.pinned.into_iter()).map(|(case, why)| format!("PINNED {case} {why}"));
    move_lines.chain(pinned_lines).collect()
}
