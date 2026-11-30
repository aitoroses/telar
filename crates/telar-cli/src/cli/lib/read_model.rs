use super::draft::live_clock;
use super::show::{case_doc_value, debt_value};
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use telar_core::case::{ReadSnapshot, SeatFilter, replay_view_from_store_with};
use telar_core::seat::Principal;
use telar_core::world::Clock;
use telar_store::sqlite::{
    ReadTable, SelectError, SelectedRow, SqliteTrailStore, TableRows, ViewFilter,
};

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
    principal: &Principal,
) -> Result<Vec<SelectedRow>, SelectError> {
    match principal {
        Principal::Installation => store.select_rows(sql, params, &READ_MODEL, &mut || {
            read_model(&Viewed::replay(store, principal)?, now)
        }),
        Principal::Seat(_) | Principal::Case(_) => {
            let viewed = Viewed::replay(store, principal).map_err(SelectError::ReadModel)?;
            select_in_view(store, (sql, params), now, (principal, &viewed))
        }
    }
}

pub(super) fn select_in_view(
    store: &SqliteTrailStore,
    (sql, params): (&str, &Map<String, Value>),
    now: Now,
    (principal, viewed): (&Principal, &Viewed),
) -> Result<Vec<SelectedRow>, SelectError> {
    let (cases, seats) = viewed.ids(principal);
    let seat = match principal {
        Principal::Seat(seat) => Some(seat.as_str()),
        Principal::Case(_) | Principal::Installation => None,
    };
    let view = store
        .view(&ViewFilter {
            cases: &cases,
            seats: &seats,
            seat,
            upto: viewed.snapshot.upto(),
        })
        .map_err(SelectError::Store)?;
    view.select_rows(sql, params, &READ_MODEL, &mut || read_model(viewed, now))
}

pub(super) struct Viewed {
    pub(super) snapshot: ReadSnapshot,
    pub(super) last_at: Option<i64>,
}

impl Viewed {
    pub(super) fn replay(store: &SqliteTrailStore, principal: &Principal) -> Result<Self, String> {
        let (world, snapshot) = replay_view_from_store_with(
            store,
            &default_validators(),
            &mut default_evaluators(),
            principal,
        )
        .map_err(|err| err.to_string())?;
        if let Principal::Seat(seat) = principal
            && !world.seats().contains_key(seat)
        {
            return Err(format!("UNKNOWN_SEAT: the trail has no seat {seat}"));
        }
        let last_at = world.entries().last().map(|entry| entry.at().as_i64());
        Ok(Self { snapshot, last_at })
    }

    fn ids(&self, principal: &Principal) -> (BTreeSet<String>, BTreeSet<String>) {
        let scope = self.snapshot.scope();
        let cases = scope
            .visible()
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let mut seats: BTreeSet<String> = (scope.seats(&SeatFilter::default()).iter())
            .map(|seat| seat.id.as_str().to_owned())
            .collect();
        if let Principal::Seat(seat) = principal {
            seats.insert(seat.as_str().to_owned());
        }
        (cases, seats)
    }
}

fn read_model(viewed: &Viewed, now: Now) -> Result<Vec<TableRows>, String> {
    let last = viewed.last_at;
    let now_ms = match now {
        Now::Live => live_clock(last)?.now_utc_ms().as_i64(),
        Now::LastFact => last.unwrap_or_default(),
    };
    Ok(vec![
        case_rows(viewed),
        debt_rows(viewed),
        vec![vec![json!(now_ms)]],
    ])
}

fn columns(value: &Value, columns: &[(&str, &str)]) -> Vec<Value> {
    columns
        .iter()
        .map(|(_, key)| value.get(key).cloned().unwrap_or(Value::Null))
        .collect()
}

fn case_rows(viewed: &Viewed) -> TableRows {
    let scope = viewed.snapshot.scope();
    (scope.visible().iter())
        .filter_map(|id| scope.case(id))
        .map(|doc| columns(&case_doc_value(&doc), &CASE_COLUMNS))
        .collect()
}

fn debt_rows(viewed: &Viewed) -> TableRows {
    (viewed.snapshot.scope().visible().iter())
        .flat_map(|case| viewed.snapshot.debts(case))
        .map(|debt| columns(&debt_value(debt), &DEBT_COLUMNS))
        .collect()
}
