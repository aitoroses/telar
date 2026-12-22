use super::draft::OpenedTrail;
use super::draft::{TrailMode, live_clock, open_trail_from};
use super::home::InstallationHome;
use super::plugins::InstallationSource;
use super::query_cache::{CacheQuery, cached_select};
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value};
use std::cell::OnceCell;
use std::collections::BTreeSet;
use telar_core::case::{Engine, ReadSnapshot, replay_view_from_store_with};
use telar_core::protocol::ViewKind;
use telar_core::seat::{Principal, SeatKey, SeatRecord};
use telar_core::trail::TrailStore;
use telar_core::world::{Clock, ManualClock};
use telar_scenario::runner::{
    READ_MODEL_TABLES, build_view_store, read_model_tables, select_in_principal_view,
};
use telar_store::sqlite::{
    SelectError, SelectOutcome, SelectQuery, SelectedRow, SqliteTrailStore, TableRows,
};

#[derive(Debug, Clone, Copy)]
pub(super) enum Now {
    Live,
    LastFact,
}

pub(super) struct SectionReader<'a> {
    home: &'a InstallationHome,
    opened: &'a OpenedTrail,
    principal: &'a Principal,
    now_ms: i64,
    snapshot: OnceCell<ReadSnapshot>,
}

impl<'a> SectionReader<'a> {
    pub(super) const fn new(
        home: &'a InstallationHome,
        opened: &'a OpenedTrail,
        principal: &'a Principal,
        now_ms: i64,
    ) -> Self {
        Self {
            home,
            opened,
            principal,
            now_ms,
            snapshot: OnceCell::new(),
        }
    }

    pub(super) fn select(&self, query: CacheQuery<'_>) -> Result<Vec<SelectedRow>, SelectError> {
        let engine = &self.opened.engine;
        let store = engine.store();
        cached_select(
            (self.home, store),
            self.principal,
            query,
            Some(engine.last_seq()),
            || {
                let snapshot = self
                    .snapshot
                    .get_or_init(|| engine.read_snapshot(self.principal));
                #[cfg(test)]
                let before = store.handle().query_stats();
                let rows = select_in_principal_view(
                    store,
                    (query.1, query.2),
                    (self.principal, snapshot),
                    self.now_ms,
                );
                #[cfg(test)]
                super::case_view_test::note_section_delta(before, store.handle().query_stats());
                rows
            },
        )
    }
}

pub(super) fn select_many_installation(
    store: &SqliteTrailStore,
    queries: &[SelectQuery<'_>],
    now: Now,
) -> Result<Vec<SelectOutcome>, SelectError> {
    let mut cached: Option<(Viewed, i64)> = None;
    store.select_many(queries, &READ_MODEL_TABLES, &mut |read| {
        let (viewed, now_ms) = if let Some(pair) = cached.as_ref() {
            pair
        } else {
            let viewed = Viewed::replay(store, &Principal::Installation)?;
            let now_ms = resolve_now(viewed.last_at, now)?;
            cached.insert((viewed, now_ms))
        };
        Ok(read_model_tables(
            read,
            &viewed.snapshot,
            *now_ms,
            Vec::new(),
        ))
    })
}

pub(super) fn select_with_read_model_for_home(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    (sql, params): (&str, &Map<String, Value>),
    now: Now,
    principal: &Principal,
) -> Result<Vec<SelectedRow>, SelectError> {
    let passes = |allow: bool, read: &BTreeSet<String>| -> Result<TableRows, String> {
        if allow && read.contains("host_passes") {
            host_pass_rows(home)
        } else {
            Ok(Vec::new())
        }
    };
    if matches!(principal, Principal::Installation) {
        return store.select_rows(sql, params, &READ_MODEL_TABLES, &mut |read| {
            let hp = passes(true, read)?;
            if read.iter().all(|table| table == "host_passes") {
                return Ok(vec![Vec::new(), Vec::new(), Vec::new(), hp, Vec::new()]);
            }
            let viewed = Viewed::open_for_home(home, store, principal)?;
            Ok(read_model_tables(
                read,
                &viewed.snapshot,
                resolve_now(viewed.last_at, now)?,
                hp,
            ))
        });
    }
    let (viewed, can_read, _) =
        open_view_for_home(home, store, principal).map_err(SelectError::ReadModel)?;
    let now_ms = resolve_now(viewed.last_at, now).map_err(SelectError::ReadModel)?;
    let view = build_view_store(store, &viewed.snapshot, principal).map_err(SelectError::Store)?;
    view.select_rows(sql, params, &READ_MODEL_TABLES, &mut |read| {
        let hp = passes(can_read, read)?;
        Ok(read_model_tables(read, &viewed.snapshot, now_ms, hp))
    })
}

fn host_pass_rows(home: &InstallationHome) -> Result<TableRows, String> {
    Ok(home
        .read_host_passes()?
        .into_iter()
        .map(|row| {
            let r = row.record;
            [
                row.seq,
                r.at_ms,
                r.duration_ms,
                r.facts_replayed,
                r.runner_spawns,
                r.trail_head_seq,
            ]
            .into_iter()
            .map(Value::from)
            .collect()
        })
        .collect())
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
    pub(super) fn open_for_home(
        home: &InstallationHome,
        store: &SqliteTrailStore,
        principal: &Principal,
    ) -> Result<Self, String> {
        open_view_for_home(home, store, principal).map(|(viewed, _, _)| viewed)
    }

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
        Ok(Self {
            snapshot,
            last_at: world.entries().last().map(|entry| entry.at().as_i64()),
        })
    }
}

pub(super) type OpenedView = (Viewed, bool, u64);

pub(super) fn open_view_for_home(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    principal: &Principal,
) -> Result<OpenedView, String> {
    let opened = open_trail_from(home, TrailMode::Inspect, InstallationSource::None)?;
    if let Principal::Seat(seat) = principal
        && !opened.engine.seats().contains_key(seat)
    {
        return Err(format!("UNKNOWN_SEAT: the trail has no seat {seat}"));
    }
    let can_read = principal_reads_host_passes(&opened.engine, principal);
    let snapshot = opened.engine.read_snapshot(principal);
    let last_at = store
        .head_meta()
        .map_err(|err| err.to_string())?
        .map(|meta| meta.last_at_ms.as_i64());
    Ok((
        Viewed { snapshot, last_at },
        can_read,
        opened.facts_replayed,
    ))
}

fn principal_reads_host_passes(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    principal: &Principal,
) -> bool {
    let Principal::Seat(seat_id) = principal else {
        return matches!(principal, Principal::Installation);
    };
    let Some(seat) = engine.seats().get(seat_id) else {
        return false;
    };
    role_has_all_view(engine, seat)
}

pub(super) fn role_has_all_view(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &SeatRecord,
) -> bool {
    let spec = engine.cases_spec();
    if !spec
        .roles()
        .get(seat.role())
        .is_some_and(|p| p.kind() == ViewKind::All)
    {
        return false;
    }
    let anchor = match seat.binding() {
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => Some(case_id),
        SeatKey::All | SeatKey::Field { .. } => None,
    };
    anchor.and_then(|cid| engine.snapshot(cid)).is_none_or(|s| {
        spec.effective_role_view(s.protocol(), seat.role())
            .is_some_and(|p| p.kind() == ViewKind::All)
    })
}

pub(super) fn resolve_now(last: Option<i64>, now: Now) -> Result<i64, String> {
    match now {
        Now::Live => Ok(live_clock(last)?.now_utc_ms().as_i64()),
        Now::LastFact => Ok(last.unwrap_or_default()),
    }
}
