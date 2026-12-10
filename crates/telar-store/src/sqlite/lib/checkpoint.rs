use super::projection::{DeltaPlan, Reader};
use super::{SqliteTrailStore, map_files_err};
use rusqlite::params;
use telar_core::case::{
    PROJECTION_CHECKPOINT_VERSION, ProjectionCheckpoint, ProjectionDeltaInputs, ProjectionScope,
    ReplayError, SeatProjection,
};
use telar_core::protocol::{CasesSpec, ValidatorRegistry};
use telar_core::trail::StoreError;
use telar_core::world::CheckEvaluator;
use telar_powers::files::{FilesError, FilesPower, GrantedSqlite};

pub const PROJECTION_CACHE_FILE: &str = "projection-cache.sqlite";
type Seams<'a> = (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator);

const TABLE_DDL: &str = "CREATE TABLE projection_checkpoints (scope_key TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL, last_seq INTEGER NOT NULL, payload_json TEXT NOT NULL) STRICT";
const UPSERT_SQL: &str = "INSERT OR REPLACE INTO projection_checkpoints (scope_key, version, last_seq, payload_json) VALUES (?1, ?2, ?3, ?4)";
const SELECT_SQL: &str =
    "SELECT payload_json FROM projection_checkpoints WHERE scope_key = ?1 AND version = ?2";
const DDL_SQL: &str =
    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'projection_checkpoints'";

#[derive(Debug)]
pub struct ProjectionCheckpointStore(GrantedSqlite);

impl ProjectionCheckpointStore {
    pub fn open(db: GrantedSqlite) -> Result<Self, StoreError> {
        open_raw(db).map_err(|e| map_files_err(&e))
    }
    #[must_use]
    pub const fn open_existing(db: GrantedSqlite) -> Self {
        Self(db)
    }
    pub fn read(&self, scope: &ProjectionScope) -> Result<Option<String>, StoreError> {
        read_raw(&self.0, scope).map_err(|e| map_files_err(&e))
    }
    pub fn write(&mut self, cp: &ProjectionCheckpoint) -> Result<(), StoreError> {
        write_raw(&mut self.0, cp).map_err(|e| map_files_err(&e))
    }
}

fn is_valid_ddl(rows: &[String]) -> bool {
    rows.first().map(String::as_str) == Some(TABLE_DDL)
}
fn open_raw(mut db: GrantedSqlite) -> Result<ProjectionCheckpointStore, FilesError> {
    db.with_transaction(|tx| {
        if !is_valid_ddl(&tx.query_rows(DDL_SQL, &[], |r| r.get(0))?) {
            tx.execute("DROP TABLE IF EXISTS projection_checkpoints", &[])?;
            tx.execute(TABLE_DDL, &[])?;
        }
        Ok(())
    })?;
    Ok(ProjectionCheckpointStore(db))
}
fn read_raw(db: &GrantedSqlite, scope: &ProjectionScope) -> Result<Option<String>, FilesError> {
    if !is_valid_ddl(&db.query_rows(DDL_SQL, &[], |r| r.get(0))?) {
        return Ok(None);
    }
    let p = params![scope.key(), i64::from(PROJECTION_CHECKPOINT_VERSION)];
    Ok(db.query_rows(SELECT_SQL, p, |r| r.get(0))?.pop())
}
fn write_raw(db: &mut GrantedSqlite, cp: &ProjectionCheckpoint) -> Result<(), FilesError> {
    let io = |e: String| FilesError::Io { message: e };
    let seq = i64::try_from(cp.head().last_seq).map_err(|e| io(e.to_string()))?;
    let json = serde_json::to_string(cp).map_err(|e| io(e.to_string()))?;
    let (k, v) = (cp.scope().key(), i64::from(PROJECTION_CHECKPOINT_VERSION));
    db.with_transaction(|tx| tx.execute(UPSERT_SQL, params![k, v, seq, json]).map(|_| ()))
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
    target: Option<&str>,
    known: &[CasesSpec],
    seams: Seams<'_>,
    mut on_before_rebuild: impl FnMut(),
) -> Result<SeatProjection, ReplayError> {
    let scope = Reader(trail).scope(target)?;
    let cached = read_cached(files, &scope);
    if let CacheRead::Hit(json) = &cached {
        let ctx = (json.as_str(), &scope, target);
        if let Some(p) = try_load((trail, files), ctx, known, (seams.0, &mut *seams.1)) {
            return Ok(p);
        }
    }
    on_before_rebuild();
    let r = Reader(trail);
    let read = || Ok((r.load(target, |_| {})?, r.scope(target)?));
    let (inputs, actual) = trail
        .db
        .with_read_transaction(|e| map_files_err(&e), read)?;
    let proj = SeatProjection::from_active_inputs(inputs, known, seams)?;
    if !matches!(cached, CacheRead::Skip) {
        let purge = matches!(cached, CacheRead::Corrupt).then_some(());
        write_best_effort(files, &proj.to_checkpoint(actual), purge);
    }
    Ok(proj)
}

fn try_load(
    (trail, files): (&SqliteTrailStore, &FilesPower),
    (json, scope, target): (&str, &ProjectionScope, Option<&str>),
    known: &[CasesSpec],
    seams: Seams<'_>,
) -> Option<SeatProjection> {
    let cp: ProjectionCheckpoint = serde_json::from_str(json).ok()?;
    if cp.scope() != scope {
        return None;
    }
    let (all, open) = (cp.case_ids(), cp.open_case_ids());
    let run = || Reader(trail).load_delta(cp.head(), scope, (&all, &open), target);
    let (plan, refresh) = trail
        .db
        .with_read_transaction(|e| map_files_err(&e), run)
        .ok()?;
    let delta = match plan {
        DeltaPlan::Rebuild => return None,
        DeltaPlan::Apply(d) => Some(d),
        DeltaPlan::UpToDate => refresh.map(|head| ProjectionDeltaInputs {
            head,
            ..Default::default()
        }),
    };
    let (sh, rh) = (cp.referenced_spec_hashes(), cp.referenced_rules_hashes());
    let specs = Reader(trail).spec_artifacts(sh, Some(())).ok()?;
    let rules = trail.read_rules_artifacts_by_hashes(&rh).ok()?;
    let mut proj = SeatProjection::from_checkpoint(cp, specs, rules, known).ok()?;
    if let Some(d) = delta {
        proj.apply_delta(d, known, seams).ok()?;
        write_best_effort(files, &proj.to_checkpoint(scope.clone()), None);
    }
    Some(proj)
}

fn read_cached(files: &FilesPower, scope: &ProjectionScope) -> CacheRead {
    let f = PROJECTION_CACHE_FILE;
    let open = |ok| {
        if ok {
            read_raw(&files.open_existing_sqlite(f)?, scope)
        } else {
            Ok(None)
        }
    };
    match files.probe_exists(f).and_then(open) {
        Ok(Some(j)) => CacheRead::Hit(j),
        Ok(None) | Err(FilesError::NotFound { .. }) => CacheRead::Miss,
        Err(FilesError::SqliteCorrupt { .. }) => CacheRead::Corrupt,
        Err(_) => CacheRead::Skip,
    }
}

fn write_best_effort(files: &FilesPower, cp: &ProjectionCheckpoint, purge: Option<()>) {
    let f = PROJECTION_CACHE_FILE;
    let write = || -> Result<(), FilesError> {
        files.ensure_root()?;
        write_raw(&mut open_raw(files.open_sqlite(f)?)?.0, cp)
    };
    if purge.is_some() || matches!(write(), Err(FilesError::SqliteCorrupt { .. })) {
        for s in ["", "-wal", "-shm", "-journal"] {
            drop(files.remove_file(&format!("{f}{s}")));
        }
        drop(write());
    }
}
