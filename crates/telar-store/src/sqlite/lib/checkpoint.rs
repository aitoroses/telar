use super::projection::{DeltaPlan, Reader};
use super::{SqliteTrailStore, map_files_err};
use rusqlite::params;
use std::collections::BTreeSet;
use telar_core::case::{
    PROJECTION_CHECKPOINT_VERSION, ProjectionCheckpoint, ProjectionScope, ReplayError,
    SeatProjection,
};
use telar_core::protocol::{CasesSpec, ValidatorRegistry};
use telar_core::trail::StoreError;
use telar_core::world::CheckEvaluator;
use telar_powers::files::{FilesError, FilesPower, GrantedSqlite};

pub const PROJECTION_CACHE_FILE: &str = "projection-cache.sqlite";
type Seams<'a> = (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator);

const INIT_SQL: &str = "CREATE TABLE IF NOT EXISTS projection_checkpoints (scope_key TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL, last_seq INTEGER NOT NULL, payload_json TEXT NOT NULL) STRICT";
const UPSERT_SQL: &str = "INSERT OR REPLACE INTO projection_checkpoints (scope_key, version, last_seq, payload_json) VALUES (?1, ?2, ?3, ?4)";
const SELECT_SQL: &str =
    "SELECT payload_json FROM projection_checkpoints WHERE scope_key = ?1 AND version = ?2";
const COLS_SQL: &str = "SELECT name FROM pragma_table_info('projection_checkpoints')";

#[derive(Debug)]
pub struct ProjectionCheckpointStore {
    db: GrantedSqlite,
}

impl ProjectionCheckpointStore {
    pub fn open(mut db: GrantedSqlite) -> Result<Self, StoreError> {
        let cols = db
            .query_rows(COLS_SQL, &[], |r| r.get::<_, String>(0))
            .map_err(|e| map_files_err(&e))?;
        let bad = cols != ["scope_key", "version", "last_seq", "payload_json"];
        db.with_transaction(|tx| {
            if bad {
                tx.execute("DROP TABLE IF EXISTS projection_checkpoints", &[])?;
            }
            tx.execute(INIT_SQL, &[]).map(|_| ())
        })
        .map_err(|e| map_files_err(&e))?;
        Ok(Self { db })
    }

    #[must_use]
    pub const fn open_existing(db: GrantedSqlite) -> Self {
        Self { db }
    }

    pub fn read(&self, scope: &ProjectionScope) -> Result<Option<String>, StoreError> {
        let ver = i64::from(PROJECTION_CHECKPOINT_VERSION);
        let mut r = self
            .db
            .query_rows(SELECT_SQL, params![scope.key(), ver], |r| r.get(0))
            .map_err(|e| map_files_err(&e))?;
        Ok(r.pop())
    }

    pub fn write(&mut self, cp: &ProjectionCheckpoint) -> Result<(), StoreError> {
        let bad = |e: String| StoreError::Backend { message: e };
        let seq = i64::try_from(cp.head().last_seq).map_err(|e| bad(e.to_string()))?;
        let json = serde_json::to_string(cp).map_err(|e| bad(e.to_string()))?;
        let ver = i64::from(PROJECTION_CHECKPOINT_VERSION);
        self.db
            .with_transaction(|tx| {
                tx.execute(UPSERT_SQL, params![cp.scope().key(), ver, seq, json])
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
    let scope = Reader(trail).scope(target_seat)?;
    let cached = read_cached(files, &scope);
    if let CacheRead::Hit(json) = &cached {
        let ctx = (json.as_str(), &scope, target_seat);
        if let Some(p) = try_load((trail, files), ctx, known_specs, (seams.0, &mut *seams.1)) {
            return Ok(p);
        }
    }
    on_before_rebuild();
    let (inputs, actual_scope) = trail.db.with_read_transaction(
        |e| map_files_err(&e),
        || {
            let r = Reader(trail);
            Ok((r.load(target_seat, |_| {})?, r.scope(target_seat)?))
        },
    )?;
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
    let (all, open) = (cp.case_ids(), cp.open_case_ids());
    let plan = trail
        .load_projection_delta(cp.head(), scope, (&all, &open), target)
        .ok()?;
    if matches!(plan, DeltaPlan::Rebuild) {
        return None;
    }
    let sh = to_strs(&cp.referenced_spec_hashes());
    let rh = to_strs(&cp.referenced_rules_hashes());
    let specs = Reader(trail).spec_artifacts(sh, Some(())).ok()?;
    let rules = trail.read_rules_artifacts_by_hashes(&rh).ok()?;
    let mut proj = SeatProjection::from_checkpoint(cp, specs, rules, known_specs).ok()?;
    if let DeltaPlan::Apply(delta) = plan {
        proj.apply_delta(delta, known_specs, seams).ok()?;
        write_best_effort(files, &proj.to_checkpoint(scope.clone()), None);
    }
    Some(proj)
}

fn to_strs<T: ToString>(set: &BTreeSet<T>) -> BTreeSet<String> {
    set.iter().map(ToString::to_string).collect()
}

fn classify_err(msg: &str) -> CacheRead {
    let m = msg.to_ascii_lowercase();
    if ["not a database", "malformed", "corrupt"]
        .into_iter()
        .any(|p| m.contains(p))
    {
        CacheRead::Corrupt
    } else if m.contains("no such column") || m.contains("no such table") {
        CacheRead::Miss
    } else {
        CacheRead::Skip
    }
}

fn read_cached(files: &FilesPower, scope: &ProjectionScope) -> CacheRead {
    let db = match files.probe_exists(PROJECTION_CACHE_FILE) {
        Ok(true) => match files.open_existing_sqlite(PROJECTION_CACHE_FILE) {
            Ok(db) => db,
            Err(FilesError::NotFound { .. }) => return CacheRead::Miss,
            Err(FilesError::Sqlite { message }) => return classify_err(&message),
            Err(_) => return CacheRead::Skip,
        },
        Ok(false) => return CacheRead::Miss,
        Err(_) => return CacheRead::Skip,
    };
    match ProjectionCheckpointStore::open_existing(db).read(scope) {
        Ok(Some(j)) => CacheRead::Hit(j),
        Ok(None) => CacheRead::Miss,
        Err(StoreError::Backend { message }) => classify_err(&message),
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
        || matches!(write(), Err(StoreError::Backend { message }) if matches!(classify_err(&message), CacheRead::Corrupt));
    if corrupt {
        for s in ["", "-wal", "-shm", "-journal"] {
            drop(files.remove_file(&format!("{PROJECTION_CACHE_FILE}{s}")));
        }
        drop(write());
    }
}
