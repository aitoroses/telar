use crate::plugin::PluginHost;
use core::cell::RefCell;
use serde_json::{Value, json};
use telar_core::case::{CaseMove, CaseSnapshot, Engine, MoveProblem, PinnedCase};
use telar_core::protocol::{CaseId, CasesSpec, data_map_to_value};
use telar_core::trail::CaseUpcast;
use telar_core::world::Clock;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedMoves {
    pub moves: Vec<CaseMove>,
    pub pinned: Vec<(CaseId, String)>,
}

pub fn prepare_moves<C: Clock>(
    engine: &Engine<SqliteTrailStore, C>,
    plugins: &RefCell<PluginHost>,
    next: &CasesSpec,
) -> PreparedMoves {
    let plan = engine.plan_moves(next);
    let mut prepared = PreparedMoves {
        moves: plan.moves.into_iter().map(CaseMove::plain).collect(),
        pinned: Vec::new(),
    };
    for pin in plan.pinned {
        match upcast_move(engine, plugins, next, &pin) {
            Some(Ok(mv)) => prepared.moves.push(mv),
            Some(Err(why)) => prepared.pinned.push((pin.case, why)),
            None => prepared.pinned.push((pin.case, pin.problem.to_string())),
        }
    }
    prepared
}

fn upcast_move<C: Clock>(
    engine: &Engine<SqliteTrailStore, C>,
    plugins: &RefCell<PluginHost>,
    next: &CasesSpec,
    pin: &PinnedCase,
) -> Option<Result<CaseMove, String>> {
    let MoveProblem::DataInvalid { .. } = pin.problem else {
        return None;
    };
    let snap = engine.snapshot(&pin.case)?;
    let upcaster = next.protocols().get(snap.protocol())?.upcaster.clone()?;
    let failed = |why: String| format!("upcaster {upcaster} failed: {why}");
    let input = upcast_input(engine, (snap, next)).map_err(failed);
    let data = input.and_then(|input| {
        let reply = plugins.borrow_mut().upcast(&upcaster, &input);
        reply.map_err(|err| failed(err.to_string()))
    });
    Some(data.and_then(|data| {
        let mv = CaseMove {
            case: pin.case.clone(),
            upcast: Some(CaseUpcast { upcaster, data }),
        };
        engine.check_move(&mv, next).map(|()| mv)
    }))
}

fn upcast_input<C: Clock>(
    engine: &Engine<SqliteTrailStore, C>,
    (snap, next): (&CaseSnapshot, &CasesSpec),
) -> Result<Value, String> {
    let entries = engine.store().read_case(snap.id());
    let facts: Vec<Value> = (entries.map_err(|err| err.to_string())?.into_iter())
        .map(|e| json!({"id": e.id, "batch": e.batch_id, "kind": e.kind, "payload": e.payload.to_value()}))
        .collect();
    Ok(json!({
        "case": snap.id().as_str(),
        "protocol": snap.protocol().as_str(),
        "state": snap.state().as_str(),
        "from": snap.spec_version().as_str(),
        "to": next.cases_hash().as_str(),
        "data": data_map_to_value(snap.data()),
        "facts": facts,
    }))
}
