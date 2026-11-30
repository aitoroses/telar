use super::draft::live_clock;
use super::show::{case_doc_value, debt_value};
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use telar_core::case::{CaseDoc, ReplayedWorld, replay_from_store_with};
use telar_core::world::Clock;
use telar_store::sqlite::{ReadTable, SelectError, SelectedRow, SqliteTrailStore, TableRows};

#[derive(Debug, Clone, Copy)]
pub(super) enum Now {
    Live,
    LastFact,
}

const CASE_COLUMNS: [(&str, &str); 6] = [
    ("id", "id"),
    ("protocol", "protocol"),
    ("parent", "parent"),
    ("state", "state"),
    ("phase", "phase"),
    ("data", "data"),
];

const DEBT_COLUMNS: [(&str, &str); 8] = [
    ("case_id", "case"),
    ("role", "role"),
    ("shape", "shape"),
    ("variants", "variants"),
    ("waiting", "waiting"),
    ("seat_label", "seatLabel"),
    ("message", "message"),
    ("bound_reached", "boundReached"),
];

const READ_MODEL: [ReadTable; 3] = [
    ReadTable {
        name: "cases",
        columns: &["id", "protocol", "parent", "state", "phase", "data"],
    },
    ReadTable {
        name: "debts",
        columns: &[
            "case_id",
            "role",
            "shape",
            "variants",
            "waiting",
            "seat_label",
            "message",
            "bound_reached",
        ],
    },
    ReadTable {
        name: "clock",
        columns: &["now_ms"],
    },
];

pub(super) fn select_with_read_model(
    store: &SqliteTrailStore,
    sql: &str,
    params: &Map<String, Value>,
    now: Now,
) -> Result<Vec<SelectedRow>, SelectError> {
    store.select_rows(sql, params, &READ_MODEL, &mut || read_model(store, now))
}

fn read_model(store: &SqliteTrailStore, now: Now) -> Result<Vec<TableRows>, String> {
    let world = replay_from_store_with(store, &default_validators(), &mut default_evaluators())
        .map_err(|err| err.to_string())?;
    let last = world.entries().last().map(|entry| entry.at().as_i64());
    let now_ms = match now {
        Now::Live => live_clock(last)?.now_utc_ms().as_i64(),
        Now::LastFact => last.unwrap_or_default(),
    };
    Ok(vec![
        case_rows(&world),
        debt_rows(&world),
        vec![vec![json!(now_ms)]],
    ])
}

fn columns(value: &Value, columns: &[(&str, &str)]) -> Vec<Value> {
    columns
        .iter()
        .map(|(_, key)| value.get(key).cloned().unwrap_or(Value::Null))
        .collect()
}

fn case_rows(world: &ReplayedWorld) -> TableRows {
    world
        .cases()
        .values()
        .map(|snap| columns(&case_doc_value(&CaseDoc::from(snap)), &CASE_COLUMNS))
        .collect()
}

fn debt_rows(world: &ReplayedWorld) -> TableRows {
    world
        .cases()
        .keys()
        .flat_map(|case| world.debts(case))
        .map(|debt| columns(&debt_value(debt), &DEBT_COLUMNS))
        .collect()
}
