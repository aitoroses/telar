use super::projection::{DeltaPlan, read_checkpoint_specs, resolve_scope};
use super::{SqliteTrailStore, map_files_err};
use rusqlite::params;
use telar_core::case::{
    PROJECTION_CHECKPOINT_VERSION, ProjectionCheckpoint, ProjectionScope, ReplayError,
    SeatProjection,
};
use telar_core::protocol::{CasesSpec, ValidatorRegistry};
use telar_core::trail::StoreError;
use telar_core::world::CheckEvaluator;
use telar_powers::files::{FilesPower, GrantedSqlite};

pub const PROJECTION_CACHE_FILE: &str = "projection-cache.sqlite";
pub type StoredCheckpointRow = (i64, String);

const INIT_SQL: &str = "CREATE TABLE IF NOT EXISTS projection_checkpoints (scope_key TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL, last_seq INTEGER NOT NULL, payload_json TEXT NOT NULL) STRICT";
const UPSERT_SQL: &str = "INSERT OR REPLACE INTO projection_checkpoints (scope_key, version, last_seq, payload_json) VALUES (?1, ?2, ?3, ?4)";
const SELECT_SQL: &str =
    "SELECT version, payload_json FROM projection_checkpoints WHERE scope_key = ?1";
const HAS_TABLE_SQL: &str =
    "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'projection_checkpoints'";
const SIDECARS: &[&str] = &["", "-wal", "-shm", "-journal"];

#[derive(Debug)]
pub struct ProjectionCheckpointStore {
    db: GrantedSqlite,
    has_table: bool,
}

impl ProjectionCheckpointStore {
    pub fn open(mut db: GrantedSqlite) -> Result<Self, StoreError> {
        db.with_transaction(|tx| tx.execute(INIT_SQL, &[]).map(|_| ()))
            .map_err(|e| map_files_err(&e))?;
        Ok(Self {
            db,
            has_table: true,
        })
    }

    pub fn open_existing(db: GrantedSqlite) -> Result<Self, StoreError> {
        let has_table = !db
            .query_rows(HAS_TABLE_SQL, &[], |r| r.get::<_, String>(0))
            .map_err(|e| map_files_err(&e))?
            .is_empty();
        Ok(Self { db, has_table })
    }

    pub fn read(&self, scope: &ProjectionScope) -> Result<Option<StoredCheckpointRow>, StoreError> {
        if !self.has_table {
            return Ok(None);
        }
        let rows = self
            .db
            .query_rows(SELECT_SQL, params![scope.key()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| map_files_err(&e))?;
        Ok(rows.into_iter().next())
    }

    pub fn write(&mut self, cp: &ProjectionCheckpoint) -> Result<(), StoreError> {
        let bad = |e: String| StoreError::Backend { message: e };
        let seq = i64::try_from(cp.head().last_seq).map_err(|e| bad(e.to_string()))?;
        let json = serde_json::to_string(cp).map_err(|e| bad(e.to_string()))?;
        let (key, ver) = (cp.scope().key(), i64::from(cp.version()));
        self.db
            .with_transaction(|tx| {
                tx.execute(UPSERT_SQL, params![key, ver, seq, json])
                    .map(|_| ())
            })
            .map_err(|e| map_files_err(&e))
    }
}

pub fn load_or_update_projection<'a>(
    trail: &SqliteTrailStore,
    state_files: &FilesPower,
    target_seat: Option<&str>,
    known_specs: &[CasesSpec],
    seams: (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator),
) -> Result<SeatProjection, ReplayError> {
    let scope = resolve_scope(trail, target_seat)?;
    let cached = read_cached(state_files, &scope);
    if let Ok(Some(json)) = &cached {
        let ctx = (json.as_str(), &scope, target_seat);
        if let Some(p) = try_load(
            trail,
            state_files,
            ctx,
            known_specs,
            (seams.0, &mut *seams.1),
        ) {
            return Ok(p);
        }
    }
    let inputs = trail.read_active_projection(target_seat)?;
    let proj = SeatProjection::from_active_inputs(inputs, known_specs, seams)?;
    write_best_effort(
        state_files,
        &proj.to_checkpoint(scope),
        cached.is_err().then_some(()),
    );
    Ok(proj)
}

fn try_load<'a>(
    trail: &SqliteTrailStore,
    files: &FilesPower,
    (json, scope, target): (&str, &ProjectionScope, Option<&str>),
    known_specs: &[CasesSpec],
    seams: (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator),
) -> Option<SeatProjection> {
    let cp: ProjectionCheckpoint = serde_json::from_str(json).ok()?;
    if cp.version() != PROJECTION_CHECKPOINT_VERSION || cp.scope() != scope {
        return None;
    }
    let plan = trail
        .load_projection_delta(cp.head(), scope, &cp.case_ids(), target)
        .ok()?;
    if matches!(plan, DeltaPlan::Rebuild) {
        return None;
    }
    let sh = cp
        .referenced_spec_hashes()
        .iter()
        .map(ToString::to_string)
        .collect();
    let rh = cp
        .referenced_rules_hashes()
        .iter()
        .map(ToString::to_string)
        .collect();
    let specs = read_checkpoint_specs(trail, &sh).ok()?;
    let rules = trail.read_rules_artifacts_by_hashes(&rh).ok()?;
    let mut proj = SeatProjection::from_checkpoint(cp, specs, rules, known_specs).ok()?;
    if let DeltaPlan::Apply(delta) = plan {
        proj.apply_delta(delta, known_specs, seams).ok()?;
        write_best_effort(files, &proj.to_checkpoint(scope.clone()), None);
    }
    Some(proj)
}

fn read_cached(files: &FilesPower, scope: &ProjectionScope) -> Result<Option<String>, ()> {
    if !matches!(files.probe_exists(PROJECTION_CACHE_FILE), Ok(true)) {
        return Ok(None);
    }
    let db = files
        .open_existing_sqlite(PROJECTION_CACHE_FILE)
        .map_err(|_err| ())?;
    match ProjectionCheckpointStore::open_existing(db).and_then(|s| s.read(scope)) {
        Ok(Some((v, j))) if v == i64::from(PROJECTION_CHECKPOINT_VERSION) => Ok(Some(j)),
        Ok(_) => Ok(None),
        Err(_) => Err(()),
    }
}

fn write_best_effort(files: &FilesPower, cp: &ProjectionCheckpoint, heal: Option<()>) {
    let purge = || {
        for s in SIDECARS {
            drop(files.remove_file(&format!("{PROJECTION_CACHE_FILE}{s}")));
        }
    };
    let write = || -> Result<(), StoreError> {
        let db = files
            .ensure_root()
            .and_then(|()| files.open_sqlite(PROJECTION_CACHE_FILE))
            .map_err(|e| map_files_err(&e))?;
        ProjectionCheckpointStore::open(db)?.write(cp)
    };
    if heal.is_some() {
        purge();
    }
    if write().is_err() && heal.is_none() {
        purge();
        drop(write());
    }
}
