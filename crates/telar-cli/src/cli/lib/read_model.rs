use super::draft::live_clock;
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value};
use telar_core::case::{ReadSnapshot, replay_view_from_store_with};
use telar_core::seat::Principal;
use telar_core::world::Clock;
use telar_scenario::runner::{READ_MODEL_TABLES, read_model_tables, select_in_principal_view};
use telar_store::sqlite::{SelectError, SelectOutcome, SelectQuery, SelectedRow, SqliteTrailStore};

#[derive(Debug, Clone, Copy)]
pub(super) enum Now {
    Live,
    LastFact,
}

pub(super) fn select_with_read_model(
    store: &SqliteTrailStore,
    sql: &str,
    params: &Map<String, Value>,
    now: Now,
    principal: &Principal,
) -> Result<Vec<SelectedRow>, SelectError> {
    match principal {
        Principal::Installation => store.select_rows(sql, params, &READ_MODEL_TABLES, &mut || {
            let viewed = Viewed::replay(store, principal)?;
            let now_ms = resolve_now(viewed.last_at, now)?;
            Ok(read_model_tables(&viewed.snapshot, now_ms))
        }),
        Principal::Seat(_) | Principal::Case(_) => {
            let viewed = Viewed::replay(store, principal).map_err(SelectError::ReadModel)?;
            select_in_view(store, (sql, params), now, (principal, &viewed))
        }
    }
}

pub(super) fn select_many_installation(
    store: &SqliteTrailStore,
    queries: &[SelectQuery<'_>],
    now: Now,
) -> Result<Vec<SelectOutcome>, SelectError> {
    store.select_many(queries, &READ_MODEL_TABLES, &mut || {
        let viewed = Viewed::replay(store, &Principal::Installation)?;
        let now_ms = resolve_now(viewed.last_at, now)?;
        Ok(read_model_tables(&viewed.snapshot, now_ms))
    })
}

pub(super) fn select_in_view(
    store: &SqliteTrailStore,
    (sql, params): (&str, &Map<String, Value>),
    now: Now,
    (principal, viewed): (&Principal, &Viewed),
) -> Result<Vec<SelectedRow>, SelectError> {
    let now_ms = resolve_now(viewed.last_at, now).map_err(SelectError::ReadModel)?;
    select_in_principal_view(store, (sql, params), (principal, &viewed.snapshot), now_ms)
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
}

pub(super) fn resolve_now(last: Option<i64>, now: Now) -> Result<i64, String> {
    match now {
        Now::Live => Ok(live_clock(last)?.now_utc_ms().as_i64()),
        Now::LastFact => Ok(last.unwrap_or_default()),
    }
}
