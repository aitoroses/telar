use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use telar_core::case::{CaseDoc, DebtReason, DebtSubject, OpenDebt, ReadSnapshot, SeatFilter};
use telar_core::protocol::{CaseId, LabelValue, SlotLimit, data_map_to_value};
use telar_core::seat::Principal;
use telar_core::trail::StoreError;
use telar_core::world::TimestampMs;
use telar_store::sqlite::{
    ReadTable, SelectError, SelectedRow, SqliteTrailStore, TableRows, ViewFilter, select_in_view,
};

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

pub const READ_MODEL_TABLES: [ReadTable; 5] = [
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
    ReadTable {
        name: "host_passes",
        columns: &[
            "seq",
            "at_ms",
            "duration_ms",
            "facts_replayed",
            "runner_spawns",
            "trail_head_seq",
        ],
    },
    ReadTable {
        name: "slot_queue",
        columns: &[
            "slot",
            "case_id",
            "reason",
            "position",
            "ranked",
            "expires_at_ms",
            "since_ms",
            "capacity",
            "reserved",
            "used",
            "idle_reserved",
        ],
    },
];

fn slot_rows(snapshot: &ReadSnapshot) -> TableRows {
    snapshot
        .slot_queue()
        .iter()
        .map(|row| {
            vec![
                json!(row.slot.as_str()),
                json!(row.case_id.as_str()),
                json!(row.reason.as_str()),
                json!(row.position),
                json!(u8::from(row.ranked)),
                json!(row.expires_at.map(TimestampMs::as_i64)),
                json!(row.since.as_i64()),
                json!(row.limit.map(SlotLimit::get)),
                json!(row.limit.map_or(0, SlotLimit::reserved)),
                json!(row.used),
                json!(row.idle_reserved),
            ]
        })
        .collect()
}

#[must_use]
pub fn case_doc_value(case: &CaseDoc) -> Value {
    json!({
        "id": case.id.as_str(),
        "protocol": case.protocol.as_str(),
        "parent": case.parent.as_ref().map(CaseId::as_str),
        "scope": case.scope,
        "state": case.state.as_str(),
        "phase": case.phase.as_str(),
        "data": data_map_to_value(&case.data),
    })
}

#[must_use]
pub fn debt_value(debt: &OpenDebt) -> Value {
    let mut value = json!({
        "case": debt.case_id().as_str(),
        "role": debt.role().as_str(),
        "shape": debt.shape().as_str(),
        "variants": debt.variants(),
        "waiting": debt.is_waiting(),
    });
    let message = match debt.subject() {
        DebtSubject::Message(id) => Some(("message", json!(id.as_str()))),
        DebtSubject::State => None,
    };
    let bound = (debt.reason())
        .map(|DebtReason::BoundReached { step, .. }| ("boundReached", json!(step.as_str())));
    let label = debt.seat_label().map(|label| {
        let values: Vec<&str> = label.values().iter().map(LabelValue::as_str).collect();
        (
            "seatLabel",
            json!({"key": label.key().as_str(), "values": values}),
        )
    });
    if let Some(map) = value.as_object_mut() {
        map.extend(
            message
                .into_iter()
                .chain(bound)
                .chain(label)
                .map(|(k, v)| (k.to_owned(), v)),
        );
    }
    value
}

fn pick(read: &BTreeSet<String>, name: &str, make: impl FnOnce() -> TableRows) -> TableRows {
    if read.contains(name) {
        make()
    } else {
        Vec::new()
    }
}

#[must_use]
pub fn read_model_tables(
    read: &BTreeSet<String>,
    snapshot: &ReadSnapshot,
    now_ms: i64,
    host_passes: TableRows,
) -> Vec<TableRows> {
    vec![
        pick(read, "cases", || case_rows(snapshot)),
        pick(read, "debts", || debt_rows(snapshot)),
        pick(read, "clock", || vec![vec![json!(now_ms)]]),
        pick(read, "host_passes", || host_passes),
        pick(read, "slot_queue", || slot_rows(snapshot)),
    ]
}

pub fn build_view_store(
    store: &SqliteTrailStore,
    snapshot: &ReadSnapshot,
    principal: &Principal,
) -> Result<SqliteTrailStore, StoreError> {
    let (cases, seats) = view_ids(snapshot, principal);
    let seat = match principal {
        Principal::Seat(seat) => Some(seat.as_str()),
        Principal::Case(_) | Principal::Installation => None,
    };
    store.view(&ViewFilter {
        cases: &cases,
        seats: &seats,
        seat,
        upto: snapshot.upto(),
    })
}

pub fn select_on_view_store(
    view_store: &SqliteTrailStore,
    sql: &str,
    params: &Map<String, Value>,
    snapshot: &ReadSnapshot,
    now_ms: i64,
) -> Result<Vec<SelectedRow>, SelectError> {
    view_store.select_rows(sql, params, &READ_MODEL_TABLES, &mut |read| {
        Ok(read_model_tables(read, snapshot, now_ms, Vec::new()))
    })
}

pub fn select_in_principal_view(
    store: &SqliteTrailStore,
    (sql, params): (&str, &Map<String, Value>),
    (principal, snapshot): (&Principal, &ReadSnapshot),
    now_ms: i64,
) -> Result<Vec<SelectedRow>, SelectError> {
    let seat = match principal {
        Principal::Installation => {
            return select_on_view_store(store, sql, params, snapshot, now_ms);
        }
        Principal::Seat(s) => Some(s.as_str()),
        Principal::Case(_) => None,
    };
    let (cases, seats) = view_ids(snapshot, principal);
    let filter = ViewFilter {
        cases: &cases,
        seats: &seats,
        seat,
        upto: snapshot.upto(),
    };
    let fill = &mut |r: &BTreeSet<String>| Ok(read_model_tables(r, snapshot, now_ms, Vec::new()));
    select_in_view(store, &filter, (sql, params), &READ_MODEL_TABLES, fill)
}

fn view_ids(
    snapshot: &ReadSnapshot,
    principal: &Principal,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let scope = snapshot.scope();
    let cases = scope
        .visible()
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let mut seats: BTreeSet<String> = scope
        .seats(&SeatFilter::default())
        .iter()
        .map(|seat| seat.id.as_str().to_owned())
        .collect();
    if let Principal::Seat(seat) = principal {
        seats.insert(seat.as_str().to_owned());
    }
    (cases, seats)
}

fn columns(value: &Value, columns: &[(&str, &str)]) -> Vec<Value> {
    columns
        .iter()
        .map(|(_, key)| value.get(key).cloned().unwrap_or(Value::Null))
        .collect()
}

fn case_rows(snapshot: &ReadSnapshot) -> TableRows {
    let scope = snapshot.scope();
    scope
        .visible()
        .iter()
        .filter_map(|id| scope.case(id))
        .map(|doc| columns(&case_doc_value(&doc), &CASE_COLUMNS))
        .collect()
}

fn debt_rows(snapshot: &ReadSnapshot) -> TableRows {
    snapshot
        .scope()
        .visible()
        .iter()
        .flat_map(|case| snapshot.debts(case))
        .map(|debt| columns(&debt_value(debt), &DEBT_COLUMNS))
        .collect()
}
