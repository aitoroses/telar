use super::projection::{
    DeltaPlan, read_active_projection_scoped, read_checkpoint_specs, resolve_scope,
};
use super::{SqliteTrailStore, map_files_err};
use rusqlite::params;
use telar_core::case::{
    PROJECTION_CHECKPOINT_VERSION, ProjectionCheckpoint, ProjectionScope, ReplayError,
    SeatProjection,
};
use telar_core::protocol::{CasesSpec, ValidatorRegistry};
use telar_core::trail::StoreError;
use telar_core::world::CheckEvaluator;
use telar_powers::files::{FilesError, FilesPower, GrantedSqlite};

pub const PROJECTION_CACHE_FILE: &str = "projection-cache.sqlite";
pub type StoredCheckpointRow = (i64, String);
type Seams<'a> = (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator);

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
        let (key, ver) = (cp.scope().key(), i64::from(PROJECTION_CHECKPOINT_VERSION));
        self.db
            .with_transaction(|tx| {
                tx.execute(UPSERT_SQL, params![key, ver, seq, json])
                    .map(|_| ())
            })
            .map_err(|e| map_files_err(&e))
    }
}

enum CacheRead {
    Hit(String),
    Miss,
    Corrupt,
    Skip,
}

pub fn load_or_update_projection(
    trail: &SqliteTrailStore,
    state_files: &FilesPower,
    target_seat: Option<&str>,
    known_specs: &[CasesSpec],
    seams: Seams<'_>,
) -> Result<SeatProjection, ReplayError> {
    load_or_update_projection_between((trail, state_files), target_seat, known_specs, seams, || {})
}

pub fn load_or_update_projection_between(
    (trail, files): (&SqliteTrailStore, &FilesPower),
    target_seat: Option<&str>,
    known_specs: &[CasesSpec],
    seams: Seams<'_>,
    mut on_before_rebuild: impl FnMut(),
) -> Result<SeatProjection, ReplayError> {
    let scope = resolve_scope(trail, target_seat)?;
    let cached = read_cached(files, &scope);
    if let CacheRead::Hit(json) = &cached
        && let Some(p) = try_load(
            (trail, files),
            (json.as_str(), &scope, target_seat),
            known_specs,
            (seams.0, &mut *seams.1),
        )
    {
        return Ok(p);
    }
    on_before_rebuild();
    let (inputs, actual_scope) = read_active_projection_scoped(trail, target_seat)?;
    let proj = SeatProjection::from_active_inputs(inputs, known_specs, seams)?;
    if !matches!(cached, CacheRead::Skip) {
        let purge = matches!(cached, CacheRead::Corrupt).then_some(());
        write_best_effort(files, &proj.to_checkpoint(actual_scope), purge);
    }
    Ok(proj)
}

fn try_load(
    (trail, files): (&SqliteTrailStore, &FilesPower),
    (json, scope, target): (&str, &ProjectionScope, Option<&str>),
    known_specs: &[CasesSpec],
    seams: Seams<'_>,
) -> Option<SeatProjection> {
    let cp: ProjectionCheckpoint = serde_json::from_str(json).ok()?;
    if cp.scope() != scope {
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

fn is_corruption_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    [
        "not a database",
        "malformed",
        "corrupt",
        "no such column",
        "has no column",
    ]
    .iter()
    .any(|p| m.contains(p))
}

fn read_cached(files: &FilesPower, scope: &ProjectionScope) -> CacheRead {
    let err = |m: &str| {
        if is_corruption_error(m) {
            CacheRead::Corrupt
        } else {
            CacheRead::Skip
        }
    };
    match files.probe_exists(PROJECTION_CACHE_FILE) {
        Ok(true) => {}
        Ok(false) => return CacheRead::Miss,
        Err(_) => return CacheRead::Skip,
    }
    let db = match files.open_existing_sqlite(PROJECTION_CACHE_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. }) => return CacheRead::Miss,
        Err(FilesError::Sqlite { message }) => return err(&message),
        Err(_) => return CacheRead::Skip,
    };
    match ProjectionCheckpointStore::open_existing(db).and_then(|s| s.read(scope)) {
        Ok(Some((v, j))) if v == i64::from(PROJECTION_CHECKPOINT_VERSION) => CacheRead::Hit(j),
        Ok(_) => CacheRead::Miss,
        Err(StoreError::Backend { message }) => err(&message),
        Err(_) => CacheRead::Skip,
    }
}

fn write_best_effort(files: &FilesPower, cp: &ProjectionCheckpoint, purge_first: Option<()>) {
    let write = || -> Result<(), StoreError> {
        let db = files
            .ensure_root()
            .and_then(|()| files.open_sqlite(PROJECTION_CACHE_FILE))
            .map_err(|e| map_files_err(&e))?;
        ProjectionCheckpointStore::open(db)?.write(cp)
    };
    let corrupt = purge_first.is_some()
        || matches!(write(), Err(StoreError::Backend { message }) if is_corruption_error(&message));
    if corrupt {
        for s in SIDECARS {
            drop(files.remove_file(&format!("{PROJECTION_CACHE_FILE}{s}")));
        }
        drop(write());
    }
}
