use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};
use core::{fmt, mem};
use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, Error as RusqliteError, OpenFlags, Row, ToSql, TransactionBehavior};
use rusqlite::{Statement, StatementStatus};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use telar_core::world::{Grant, GrantError, PowerKind};
use thiserror::Error;

mod held_lock;
mod identity;
mod remove;
mod wal_snapshot;
mod watch;

use self::wal_snapshot::open_guarded_ro_snapshot_connection;

pub use self::identity::FileIdentity;
pub use self::watch::{FileWatcher, WatchChange};

const SQLITE_SIDECARS: &[&str] = &["-wal", "-shm", "-journal"];
const EXECUTABLE_MODE: u32 = 0o755;
const WRITE_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FilesError {
    #[error("granted root directory is invalid: {message}")]
    InvalidRoot { message: String },
    #[error("path escapes granted root: {path}")]
    PathEscape { path: String },
    #[error("symlink rejected under granted root: {path}")]
    SymlinkRejected { path: String },
    #[error("file not found under granted root: {path}")]
    NotFound { path: String },
    #[error("file I/O error: {message}")]
    Io { message: String },
    #[error("sqlite error: {message}")]
    Sqlite { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesPower {
    grant: Grant,
    root: PathBuf,
}

#[derive(Clone, Copy)]
enum PublishMode {
    Replace,
    ReplaceExecutable,
    Create,
}

impl FilesPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Files { root } => {
                let root_path = PathBuf::from(root);
                Ok(Self {
                    grant,
                    root: root_path,
                })
            }
            PowerKind::Process { .. } | PowerKind::Network { .. } | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Files {
                        root: String::new(),
                    },
                    actual: grant.kind().clone(),
                })
            }
        }
    }

    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entry_identity(&self, name: &str) -> Result<FileIdentity, FilesError> {
        identity::entry_identity(&self.root, name)
    }

    pub fn file_identity(&self, relative: &str) -> Result<FileIdentity, FilesError> {
        identity::file_identity(&self.root, relative)
    }

    pub fn real_path(&self, relative: &str) -> Result<PathBuf, FilesError> {
        identity::real_path(&self.root, relative)
    }

    pub fn path_identities(&self, relative: &str) -> Result<BTreeSet<FileIdentity>, FilesError> {
        identity::path_identities(&self.root, relative)
    }

    pub fn watch(&self, relative_path: &str) -> Result<FileWatcher, FilesError> {
        FileWatcher::for_file(&self.root, relative_path)
    }

    pub fn read_to_string(&self, relative_path: &str) -> Result<String, FilesError> {
        let canonical_target = self.resolve_readable_file(relative_path)?;
        fs::read_to_string(&canonical_target).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })
    }

    pub fn read_bytes(&self, relative_path: &str) -> Result<Vec<u8>, FilesError> {
        let canonical_target = self.resolve_readable_file(relative_path)?;
        fs::read(&canonical_target).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })
    }

    fn resolve_readable_file(&self, relative_path: &str) -> Result<PathBuf, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let Some(canonical_root) = canonical_root_if_present(&self.root)? else {
            return Err(FilesError::NotFound {
                path: relative_path.to_owned(),
            });
        };
        let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
        let canonical_target = fs::canonicalize(&candidate).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                FilesError::NotFound {
                    path: relative_path.to_owned(),
                }
            } else {
                FilesError::Io {
                    message: err.to_string(),
                }
            }
        })?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(FilesError::PathEscape {
                path: relative_path.to_owned(),
            });
        }
        Ok(canonical_target)
    }

    pub fn write_string(&self, relative_path: &str, content: &str) -> Result<(), FilesError> {
        let rel = parse_relative_path(relative_path)?;
        reject_if_symlink(&self.root)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let target = prepare_sqlite_target(&canonical_root, &rel, relative_path)?;
        reject_if_symlink(&target)?;
        fs::write(&target, content).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })
    }

    pub fn append_string(&self, relative_path: &str, content: &str) -> Result<(), FilesError> {
        let rel = parse_relative_path(relative_path)?;
        reject_if_symlink(&self.root)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let target = prepare_sqlite_target(&canonical_root, &rel, relative_path)?;
        reject_if_symlink(&target)?;
        let io = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&target)
            .map_err(io)?;
        file.write_all(content.as_bytes()).map_err(io)
    }

    pub fn try_lock(&self, relative_path: &str) -> Result<Option<HeldLock>, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let target = prepare_sqlite_target(&canonical_root, &rel, relative_path)?;
        reject_if_symlink(&target)?;
        let io = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&target)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(HeldLock(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => Err(io(err)),
        }
    }

    pub fn is_locked(&self, relative_path: &str) -> Result<bool, FilesError> {
        let canonical_target = match self.resolve_readable_file(relative_path) {
            Ok(path) => path,
            Err(FilesError::NotFound { .. }) => return Ok(false),
            Err(err) => return Err(err),
        };
        let io = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let file = match OpenOptions::new().read(true).open(&canonical_target) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(io(err)),
        };
        match file.try_lock_shared() {
            Ok(()) => {
                drop(file.unlock());
                Ok(false)
            }
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(err)) => Err(io(err)),
        }
    }

    pub fn replace_string(&self, relative_path: &str, content: &str) -> Result<(), FilesError> {
        self.publish(relative_path, content.as_bytes(), PublishMode::Replace)
            .map(drop)
    }

    pub fn replace_executable(
        &self,
        relative_path: &str,
        content: &[u8],
    ) -> Result<(), FilesError> {
        self.publish(relative_path, content, PublishMode::ReplaceExecutable)
            .map(drop)
    }

    pub fn ensure_root(&self) -> Result<(), FilesError> {
        reject_if_symlink(&self.root)?;
        fs::create_dir_all(&self.root).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        drop(canonical_root_dir(&self.root)?);
        Ok(())
    }

    pub fn resolve_subroot(&self, relative_dir: &str) -> Result<PathBuf, FilesError> {
        let rel = parse_relative_path(relative_dir)?;
        let Some(canonical_base) = canonical_root_if_present(&self.root)? else {
            return Ok(self.root.join(&rel));
        };
        let candidate = walk_existing_without_symlinks(&canonical_base, &rel)?;
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => Err(FilesError::SymlinkRejected {
                path: candidate.display().to_string(),
            }),
            Ok(_) => {
                let canonical_target = canonical_root_dir(&candidate)?;
                if !canonical_target.starts_with(&canonical_base) {
                    return Err(FilesError::PathEscape {
                        path: relative_dir.to_owned(),
                    });
                }
                Ok(canonical_target)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(candidate),
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        }
    }

    pub fn ensure_subroot(&self, relative_dir: &str) -> Result<PathBuf, FilesError> {
        let rel = parse_relative_path(relative_dir)?;
        self.ensure_root()?;
        let canonical_base = canonical_root_dir(&self.root)?;
        drop(walk_existing_without_symlinks(&canonical_base, &rel)?);
        let mut current = canonical_base.clone();
        for comp in rel.components() {
            current.push(comp);
            ensure_dir_component(&current)?;
        }
        let canonical_target = canonical_root_dir(&current)?;
        if !canonical_target.starts_with(&canonical_base) {
            return Err(FilesError::PathEscape {
                path: relative_dir.to_owned(),
            });
        }
        Ok(canonical_target)
    }

    pub fn exists(&self, relative_path: &str) -> Result<bool, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
        match fs::symlink_metadata(&candidate) {
            Ok(_) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        }
    }

    pub fn probe_exists(&self, relative_path: &str) -> Result<bool, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let Some(canonical_root) = canonical_root_if_present(&self.root)? else {
            return Ok(false);
        };
        let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
        match fs::symlink_metadata(&candidate) {
            Ok(_) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        }
    }

    pub fn list_files(&self, relative_path: &str) -> Result<Vec<String>, FilesError> {
        let canonical_root = canonical_root_dir(&self.root)?;
        let (target, _) = match resolve_entry_under_root(&canonical_root, relative_path) {
            Ok(pair) => pair,
            Err(FilesError::NotFound { .. }) => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let io_error = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let entries = fs::read_dir(&target).map_err(io_error)?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            reject_if_symlink(&path)?;
            let meta = match fs::symlink_metadata(&path) {
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                other => other.map_err(io_error)?,
            };
            if !meta.is_dir()
                && !meta.file_type().is_symlink()
                && let Some(name) = entry.file_name().to_str()
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn list_subdirs(&self, relative_path: &str) -> Result<Vec<String>, FilesError> {
        let Some(canonical_root) = canonical_root_if_present(&self.root)? else {
            return Ok(Vec::new());
        };
        let (target, _) = match resolve_entry_under_root(&canonical_root, relative_path) {
            Ok(pair) => pair,
            Err(FilesError::NotFound { .. }) => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let io = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let mut names = Vec::new();
        for entry in fs::read_dir(&target).map_err(io)? {
            let entry = entry.map_err(io)?;
            let meta = fs::symlink_metadata(entry.path()).map_err(io)?;
            if meta.is_dir()
                && !meta.file_type().is_symlink()
                && let Some(name) = entry.file_name().to_str()
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn dir_size_bytes(&self, relative_path: &str) -> Result<u64, FilesError> {
        let rel = if relative_path.is_empty() || relative_path == "." {
            None
        } else {
            Some(parse_relative_path(relative_path)?)
        };
        let Some(canonical_root) = canonical_root_if_present(&self.root)? else {
            return Ok(0);
        };
        let target = match rel {
            None => canonical_root,
            Some(ref path) => walk_existing_without_symlinks(&canonical_root, path)?,
        };
        sum_path_bytes(target)
    }

    pub fn remove_file(&self, relative_path: &str) -> Result<bool, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let Some(canonical_root) = canonical_root_if_present(&self.root)? else {
            return Ok(false);
        };
        let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
        let Some(parent) = candidate.parent() else {
            return Err(FilesError::PathEscape {
                path: relative_path.to_owned(),
            });
        };
        let canonical_parent = match fs::canonicalize(parent) {
            Ok(p) => p,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(FilesError::Io {
                    message: err.to_string(),
                });
            }
        };
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(FilesError::PathEscape {
                path: relative_path.to_owned(),
            });
        }
        reject_if_symlink(&candidate)?;
        match fs::remove_file(&candidate) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        }
    }

    pub fn remove_dir_all(&self, relative_path: &str) -> Result<bool, FilesError> {
        remove::remove_dir_all_in_subroot(&self.root, "", relative_path)
    }

    pub fn remove_dir_all_in_subroot(
        &self,
        subroot: &str,
        relative_path: &str,
    ) -> Result<bool, FilesError> {
        remove::remove_dir_all_in_subroot(&self.root, subroot, relative_path)
    }

    pub fn check_contained_prefix(&self, relative_prefix: &str) -> Result<(), FilesError> {
        remove::check_contained_subroot_prefix(&self.root, "", Some(relative_prefix))
    }

    pub fn check_contained_subroot_prefix(
        &self,
        subroot: &str,
        relative_prefix: Option<&str>,
    ) -> Result<(), FilesError> {
        remove::check_contained_subroot_prefix(&self.root, subroot, relative_prefix)
    }

    pub fn rename_dir(&self, from: &str, to: &str) -> Result<(), FilesError> {
        let io = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let (from_rel, to_rel) = (parse_relative_path(from)?, parse_relative_path(to)?);
        reject_if_symlink(&self.root)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let source = walk_existing_without_symlinks(&canonical_root, &from_rel)?;
        match fs::symlink_metadata(&source) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Io {
                    message: format!("not a directory under granted root: {from}"),
                });
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(FilesError::NotFound {
                    path: from.to_owned(),
                });
            }
            Err(err) => return Err(io(err)),
        }
        let target = prepare_sqlite_target(&canonical_root, &to_rel, to)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => Err(FilesError::Io {
                message: format!("target already exists under granted root: {to}"),
            }),
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::rename(&source, &target).map_err(io)
            }
            Err(err) => Err(io(err)),
        }
    }

    pub fn write_new_string(&self, relative_path: &str, content: &str) -> Result<bool, FilesError> {
        self.publish(relative_path, content.as_bytes(), PublishMode::Create)
    }

    pub fn write_new_bytes(&self, relative_path: &str, content: &[u8]) -> Result<bool, FilesError> {
        self.publish(relative_path, content, PublishMode::Create)
    }

    fn publish(
        &self,
        relative_path: &str,
        content: &[u8],
        mode: PublishMode,
    ) -> Result<bool, FilesError> {
        let io_error = |err: io::Error| FilesError::Io {
            message: err.to_string(),
        };
        let rel = parse_relative_path(relative_path)?;
        reject_if_symlink(&self.root)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let target = prepare_sqlite_target(&canonical_root, &rel, relative_path)?;
        let parent = target.parent().ok_or_else(|| FilesError::PathEscape {
            path: relative_path.to_owned(),
        })?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
        temporary.write_all(content).map_err(io_error)?;
        match mode {
            PublishMode::Create => match temporary.persist_noclobber(target) {
                Ok(_) => Ok(true),
                Err(err) if err.error.kind() == ErrorKind::AlreadyExists => Ok(false),
                Err(err) => Err(io_error(err.error)),
            },
            PublishMode::ReplaceExecutable => {
                fs::set_permissions(temporary.path(), Permissions::from_mode(EXECUTABLE_MODE))
                    .map_err(io_error)?;
                temporary
                    .persist(target)
                    .map_err(|err| io_error(err.error))?;
                Ok(true)
            }
            PublishMode::Replace => {
                temporary
                    .persist(target)
                    .map_err(|err| io_error(err.error))?;
                Ok(true)
            }
        }
    }

    pub fn expand_scenario_paths(&self, relative_path: &str) -> Result<Vec<String>, FilesError> {
        let canonical_root = canonical_root_dir(&self.root)?;
        let (target, rel_prefix) = resolve_entry_under_root(&canonical_root, relative_path)?;
        let meta = fs::metadata(&target).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                FilesError::NotFound {
                    path: relative_path.to_owned(),
                }
            } else {
                FilesError::Io {
                    message: err.to_string(),
                }
            }
        })?;
        if !meta.is_dir() {
            return Ok(vec![rel_prefix]);
        }
        let mut found = Vec::new();
        collect_scenario_files(&canonical_root, &target, &mut found)?;
        found.sort();
        Ok(found)
    }

    pub fn open_sqlite(&self, relative_path: &str) -> Result<GrantedSqlite, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let target = prepare_sqlite_target(&canonical_root, &rel, relative_path)?;
        check_sqlite_and_sidecars(&target)?;
        GrantedSqlite::hardened(open_guarded_rw_connection(&target)?)
    }

    pub fn open_existing_sqlite(&self, relative_path: &str) -> Result<GrantedSqlite, FilesError> {
        let candidate = self.validate_existing_sqlite_target(relative_path)?;
        GrantedSqlite::hardened(open_guarded_ro_connection(&candidate)?)
    }

    pub fn open_existing_sqlite_snapshot(
        &self,
        relative_path: &str,
    ) -> Result<GrantedSqlite, FilesError> {
        let candidate = self.validate_existing_sqlite_target(relative_path)?;
        GrantedSqlite::hardened(open_guarded_ro_snapshot_connection(&candidate)?)
    }

    pub fn open_existing_sqlite_rw(
        &self,
        relative_path: &str,
    ) -> Result<GrantedSqlite, FilesError> {
        let candidate = self.validate_existing_sqlite_target(relative_path)?;
        GrantedSqlite::hardened(open_guarded_existing_rw_connection(&candidate)?)
    }

    fn validate_existing_sqlite_target(&self, relative_path: &str) -> Result<PathBuf, FilesError> {
        let rel = parse_relative_path(relative_path)?;
        let canonical_root = canonical_root_dir(&self.root)?;
        let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(FilesError::SymlinkRejected {
                    path: candidate.display().to_string(),
                });
            }
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(FilesError::NotFound {
                    path: relative_path.to_owned(),
                });
            }
            Err(err) => {
                return Err(FilesError::Io {
                    message: err.to_string(),
                });
            }
        }
        let canonical_target = fs::canonicalize(&candidate).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(FilesError::PathEscape {
                path: relative_path.to_owned(),
            });
        }
        check_sqlite_and_sidecars(&candidate)?;
        Ok(candidate)
    }
}

#[derive(Debug)]
pub struct HeldLock(File);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StatementAudit {
    pub tables: BTreeSet<String>,
    pub functions: BTreeSet<String>,
    pub non_read: bool,
}

type Reads = Arc<Mutex<StatementAudit>>;

pub struct GrantedSqlite {
    conn: Connection,
    reads: Reads,
    deny_main: Arc<AtomicBool>,
    last_stats: Cell<(i64, i64)>,
    queries: Cell<u64>,
}

impl fmt::Debug for GrantedSqlite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantedSqlite").finish_non_exhaustive()
    }
}

impl GrantedSqlite {
    pub fn open_in_memory() -> Result<Self, FilesError> {
        let conn = Connection::open_in_memory().map_err(|err| sqlite_err(&err))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA recursive_triggers = ON;")
            .map_err(|err| sqlite_err(&err))?;
        Self::hardened(conn)
    }

    fn hardened(mut conn: Connection) -> Result<Self, FilesError> {
        let (deny_main, last_stats) = (Arc::new(AtomicBool::new(false)), Cell::new((0, 0)));
        let reads = harden_connection(&mut conn, &deny_main)?;
        Ok(Self {
            conn,
            reads,
            deny_main,
            last_stats,
            queries: Cell::new(0),
        })
    }
    pub fn with_main_denied<R>(&self, f: impl FnOnce() -> R) -> R {
        self.deny_main.store(true, Ordering::Relaxed);
        let out = f();
        self.deny_main.store(false, Ordering::Relaxed);
        out
    }
    #[must_use]
    pub const fn query_stats(&self) -> (i64, i64) {
        self.last_stats.get()
    }
    #[must_use]
    pub const fn query_count(&self) -> u64 {
        self.queries.get()
    }
    fn note_stats(&self, stmt: &Statement<'_>) {
        let (v, f) = self.last_stats.get();
        let dv = i64::from(stmt.get_status(StatementStatus::VmStep));
        let df = i64::from(stmt.get_status(StatementStatus::FullscanStep));
        self.last_stats
            .set((v.saturating_add(dv), f.saturating_add(df)));
        self.queries.set(self.queries.get().saturating_add(1));
    }

    pub fn execute_batch(&self, sql: &str) -> Result<(), FilesError> {
        self.conn.execute_batch(sql).map_err(|err| sqlite_err(&err))
    }

    pub fn execute(&self, sql: &str, params: &[&dyn ToSql]) -> Result<usize, FilesError> {
        self.conn
            .execute(sql, params)
            .map_err(|err| sqlite_err(&err))
    }

    pub fn execute_rows(&self, sql: &str, rows: &[Vec<SqlValue>]) -> Result<(), FilesError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(sql).map_err(|err| sqlite_err(&err))?;
        for cells in rows {
            let refs: Vec<&dyn ToSql> = cells.iter().map(|value| -> &dyn ToSql { value }).collect();
            stmt.execute(refs.as_slice())
                .map_err(|err| sqlite_err(&err))?;
        }
        Ok(())
    }

    pub fn select_prepared<T, E>(
        &self,
        sql: &str,
        on_prepared: impl FnOnce(&BTreeSet<String>, &[Option<String>]) -> Result<Vec<SqlValue>, E>,
        map_err: impl Fn(&FilesError) -> E,
        mut map: impl FnMut(&Row<'_>) -> Result<T, RusqliteError>,
    ) -> Result<Vec<T>, E> {
        drop(self.take_reads());
        self.execute_batch("PRAGMA query_only = ON")
            .map_err(|err| map_err(&err))?;
        let outcome = (|| {
            let mut stmt = self
                .conn
                .prepare(sql)
                .map_err(|err| map_err(&sqlite_err(&err)))?;
            let reads = self.take_reads().tables;
            let names: Vec<Option<String>> = (1..=stmt.parameter_count())
                .map(|index| stmt.parameter_name(index).map(str::to_owned))
                .collect();
            let bound = on_prepared(&reads, &names)?;
            let refs: Vec<&dyn ToSql> = bound.iter().map(|value| -> &dyn ToSql { value }).collect();
            let rows = stmt
                .query_map(refs.as_slice(), |row| map(row))
                .map_err(|err| map_err(&sqlite_err(&err)))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|err| map_err(&sqlite_err(&err)))?);
            }
            self.note_stats(&stmt);
            Ok(out)
        })();
        let off = self
            .execute_batch("PRAGMA query_only = OFF")
            .map_err(|err| map_err(&err));
        match (outcome, off) {
            (Ok(rows), Ok(())) => Ok(rows),
            (Err(err), _) | (Ok(_), Err(err)) => Err(err),
        }
    }

    pub fn statement_audit(&self, sql: &str) -> Result<StatementAudit, FilesError> {
        drop(self.take_reads());
        self.conn
            .prepare(sql)
            .map(drop)
            .map_err(|err| sqlite_err(&err))?;
        Ok(self.take_reads())
    }

    fn take_reads(&self) -> StatementAudit {
        self.reads
            .lock()
            .map_or_default(|mut tables| mem::take(&mut *tables))
    }

    pub fn parameter_names(&self, sql: &str) -> Result<Vec<Option<String>>, FilesError> {
        let stmt = self.conn.prepare(sql).map_err(|err| sqlite_err(&err))?;
        Ok((1..=stmt.parameter_count())
            .map(|index| stmt.parameter_name(index).map(str::to_owned))
            .collect())
    }

    pub fn column_names(&self, sql: &str) -> Result<Vec<String>, FilesError> {
        let stmt = self.conn.prepare(sql).map_err(|err| sqlite_err(&err))?;
        Ok(stmt.column_names().map(str::to_owned).collect())
    }

    pub fn query_rows<T>(
        &self,
        sql: &str,
        params: &[&dyn ToSql],
        mut map: impl FnMut(&Row<'_>) -> Result<T, RusqliteError>,
    ) -> Result<Vec<T>, FilesError> {
        let mut stmt = self.conn.prepare(sql).map_err(|err| sqlite_err(&err))?;
        let rows = stmt
            .query_map(params, |row| map(row))
            .map_err(|err| sqlite_err(&err))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| sqlite_err(&err))?);
        }
        self.note_stats(&stmt);
        Ok(out)
    }

    pub fn begin_write(&self) -> Result<(), FilesError> {
        self.conn
            .busy_timeout(WRITE_WAIT)
            .and_then(|()| self.conn.execute_batch("BEGIN IMMEDIATE"))
            .map_err(|err| sqlite_err(&err))
    }

    pub fn commit_write(&self) -> Result<(), FilesError> {
        if self.conn.is_autocommit() {
            return Ok(());
        }
        self.conn
            .execute_batch("COMMIT")
            .map_err(|err| sqlite_err(&err))
    }

    pub fn rollback_write(&self) -> Result<(), FilesError> {
        if self.conn.is_autocommit() {
            return Ok(());
        }
        self.conn
            .execute_batch("ROLLBACK")
            .map_err(|err| sqlite_err(&err))
    }

    pub fn with_transaction<T>(
        &mut self,
        work: impl FnOnce(&GrantedTx<'_>) -> Result<T, FilesError>,
    ) -> Result<T, FilesError> {
        if !self.conn.is_autocommit() {
            let savepoint = self.conn.savepoint().map_err(|err| sqlite_err(&err))?;
            let result = work(&GrantedTx { conn: &savepoint })?;
            savepoint.commit().map_err(|err| sqlite_err(&err))?;
            return Ok(result);
        }
        self.conn
            .busy_timeout(WRITE_WAIT)
            .map_err(|err| sqlite_err(&err))?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| sqlite_err(&err))?;
        let result = work(&GrantedTx { conn: &tx })?;
        tx.commit().map_err(|err| sqlite_err(&err))?;
        Ok(result)
    }

    pub fn with_read_transaction<T, E>(
        &self,
        map_err: impl Fn(FilesError) -> E,
        work: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        if !self.conn.is_autocommit() {
            return work();
        }
        self.conn
            .execute_batch("BEGIN DEFERRED")
            .map_err(|err| map_err(sqlite_err(&err)))?;
        let _guard = ReadTxGuard(&self.conn);
        work()
    }
}

struct ReadTxGuard<'a>(&'a Connection);
impl Drop for ReadTxGuard<'_> {
    fn drop(&mut self) {
        if !self.0.is_autocommit() {
            drop(self.0.execute_batch("ROLLBACK"));
        }
    }
}

pub struct GrantedTx<'conn> {
    conn: &'conn Connection,
}

impl fmt::Debug for GrantedTx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantedTx").finish_non_exhaustive()
    }
}

impl GrantedTx<'_> {
    pub fn execute(&self, sql: &str, params: &[&dyn ToSql]) -> Result<usize, FilesError> {
        self.conn
            .execute(sql, params)
            .map_err(|err| sqlite_err(&err))
    }

    #[must_use]
    pub fn last_insert_rowid(&self) -> i64 {
        self.conn.last_insert_rowid()
    }
}

fn canonical_root_dir(root: &Path) -> Result<PathBuf, FilesError> {
    let canonical = fs::canonicalize(root).map_err(|err| FilesError::InvalidRoot {
        message: err.to_string(),
    })?;
    if !canonical.is_dir() {
        return Err(FilesError::InvalidRoot {
            message: format!("{} is not a directory", canonical.display()),
        });
    }
    Ok(canonical)
}

fn canonical_root_if_present(root: &Path) -> Result<Option<PathBuf>, FilesError> {
    reject_if_symlink(root)?;
    match fs::symlink_metadata(root) {
        Ok(_) => match fs::canonicalize(root) {
            Ok(canonical) if canonical.is_dir() => Ok(Some(canonical)),
            Ok(canonical) => Err(FilesError::InvalidRoot {
                message: format!("{} is not a directory", canonical.display()),
            }),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        },
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn ensure_dir_component(dir: &Path) -> Result<(), FilesError> {
    reject_if_symlink(dir)?;
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(FilesError::InvalidRoot {
            message: format!("{} is not a directory", dir.display()),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            match fs::create_dir(dir) {
                Ok(()) => {}
                Err(create_err) if create_err.kind() == ErrorKind::AlreadyExists => {}
                Err(create_err) => {
                    return Err(FilesError::Io {
                        message: create_err.to_string(),
                    });
                }
            }
            reject_if_symlink(dir)
        }
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn parse_relative_path(relative_path: &str) -> Result<PathBuf, FilesError> {
    if relative_path.is_empty() || relative_path.chars().any(char::is_control) {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    let path = Path::new(relative_path);
    if path.is_absolute() {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FilesError::PathEscape {
                    path: relative_path.to_owned(),
                });
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    Ok(clean)
}

fn reject_if_symlink(path: &Path) -> Result<(), FilesError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(FilesError::SymlinkRejected {
            path: path.display().to_string(),
        }),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn walk_existing_without_symlinks(root: &Path, rel: &Path) -> Result<PathBuf, FilesError> {
    let mut current = root.to_path_buf();
    for comp in rel.components() {
        current.push(comp);
        reject_if_symlink(&current)?;
    }
    Ok(current)
}

fn prepare_sqlite_target(
    canonical_root: &Path,
    rel: &Path,
    raw_display: &str,
) -> Result<PathBuf, FilesError> {
    let candidate = walk_existing_without_symlinks(canonical_root, rel)?;
    if let Some(parent) = candidate.parent() {
        fs::create_dir_all(parent).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        let canonical_parent = fs::canonicalize(parent).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        if !canonical_parent.starts_with(canonical_root) {
            return Err(FilesError::PathEscape {
                path: raw_display.to_owned(),
            });
        }
        walk_existing_without_symlinks(canonical_root, rel)?;
    }
    Ok(candidate)
}

fn check_sqlite_and_sidecars(target: &Path) -> Result<(), FilesError> {
    reject_if_symlink(target)?;
    let base = target.as_os_str().to_os_string();
    for suffix in SQLITE_SIDECARS {
        let mut sidecar = base.clone();
        sidecar.push(suffix);
        reject_if_symlink(Path::new(&sidecar))?;
    }
    Ok(())
}

fn open_guarded_rw_connection(target: &Path) -> Result<Connection, FilesError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(target, flags).map_err(|err| sqlite_err(&err))?;
    conn.busy_timeout(WRITE_WAIT)
        .map_err(|err| sqlite_err(&err))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON;
         PRAGMA recursive_triggers = ON;",
    )
    .map_err(|err| sqlite_err(&err))?;
    Ok(conn)
}

fn open_guarded_ro_connection(target: &Path) -> Result<Connection, FilesError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(target, flags).map_err(|err| sqlite_err(&err))?;
    conn.busy_timeout(WRITE_WAIT)
        .map_err(|err| sqlite_err(&err))?;
    Ok(conn)
}

fn open_guarded_existing_rw_connection(target: &Path) -> Result<Connection, FilesError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(target, flags).map_err(|err| sqlite_err(&err))?;
    conn.busy_timeout(WRITE_WAIT)
        .map_err(|err| sqlite_err(&err))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON;
         PRAGMA recursive_triggers = ON;",
    )
    .map_err(|err| sqlite_err(&err))?;
    Ok(conn)
}

fn harden_connection(conn: &mut Connection, deny: &Arc<AtomicBool>) -> Result<Reads, FilesError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE, false)
        .map_err(|err| sqlite_err(&err))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE, false)
        .map_err(|err| sqlite_err(&err))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(|err| sqlite_err(&err))?;
    let reads = Reads::default();
    let (sink, deny_main) = (Arc::clone(&reads), Arc::clone(deny));
    conn.authorizer(Some(move |ctx: AuthContext<'_>| {
        if deny_main.load(Ordering::Relaxed)
            && ctx.accessor.is_none()
            && let AuthAction::Read { table_name, .. } = ctx.action
            && !matches!(table_name, "json_each" | "json_tree")
            && (ctx.database_name == Some("main") || table_name.starts_with("_telar_"))
        {
            return Authorization::Deny;
        }
        if let Ok(mut state) = sink.lock() {
            if let AuthAction::Read { table_name, .. } = ctx.action {
                state.tables.insert(table_name.to_owned());
            } else if let AuthAction::Function { function_name } = ctx.action {
                state.functions.insert(function_name.to_ascii_lowercase());
            } else if !matches!(ctx.action, AuthAction::Select | AuthAction::Recursive) {
                state.non_read = true;
            }
        }
        if matches!(
            ctx.action,
            AuthAction::Attach { .. } | AuthAction::Detach { .. }
        ) {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))
    .map_err(|err| sqlite_err(&err))?;
    Ok(reads)
}

fn sqlite_err(err: &RusqliteError) -> FilesError {
    FilesError::Sqlite {
        message: err.to_string(),
    }
}

fn resolve_entry_under_root(
    canonical_root: &Path,
    relative_path: &str,
) -> Result<(PathBuf, String), FilesError> {
    if relative_path == "." {
        return Ok((canonical_root.to_path_buf(), String::from(".")));
    }
    let rel = parse_relative_path(relative_path)?;
    let candidate = walk_existing_without_symlinks(canonical_root, &rel)?;
    let canonical_target = fs::canonicalize(&candidate).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            FilesError::NotFound {
                path: relative_path.to_owned(),
            }
        } else {
            FilesError::Io {
                message: err.to_string(),
            }
        }
    })?;
    if !canonical_target.starts_with(canonical_root) {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    let rel_str = rel
        .to_str()
        .ok_or_else(|| FilesError::PathEscape {
            path: relative_path.to_owned(),
        })?
        .to_owned();
    Ok((canonical_target, rel_str))
}

fn collect_scenario_files(
    canonical_root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
) -> Result<(), FilesError> {
    let entries = fs::read_dir(dir).map_err(|err| FilesError::Io {
        message: err.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        let path = entry.path();
        reject_if_symlink(&path)?;
        let meta = fs::symlink_metadata(&path).map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        if meta.is_dir() {
            collect_scenario_files(canonical_root, &path, out)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.ends_with(".scenario.json"))
        {
            let rel = path
                .strip_prefix(canonical_root)
                .map_err(|_err| FilesError::PathEscape {
                    path: path.display().to_string(),
                })?;
            let rel_str = rel.to_str().ok_or_else(|| FilesError::Io {
                message: format!("non-UTF-8 scenario path {}", path.display()),
            })?;
            out.push(rel_str.to_owned());
        }
    }
    Ok(())
}

fn sum_path_bytes(target: PathBuf) -> Result<u64, FilesError> {
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut total: u64 = 0;
    let mut stack = vec![target];
    while let Some(dir) = stack.pop() {
        total = total.saturating_add(sum_dir_entries(&dir, &mut stack)?);
        if stack.len() >= 16 {
            return Ok(total.saturating_add(sum_subtrees(stack)?));
        }
    }
    Ok(total)
}

fn sum_subtrees(directories: Vec<PathBuf>) -> Result<u64, FilesError> {
    let queue = Mutex::new(directories);
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    thread::scope(|scope| {
        let handles: Vec<_> = (1..workers)
            .filter_map(|_| {
                thread::Builder::new()
                    .spawn_scoped(scope, || drain_directories(&queue))
                    .ok()
            })
            .collect();
        let mut total = drain_directories(&queue)?;
        for handle in handles {
            let subtotal = handle.join().map_err(|_panic| FilesError::Io {
                message: String::from("directory scan worker failed"),
            })??;
            total = total.saturating_add(subtotal);
        }
        Ok(total)
    })
}

fn drain_directories(queue: &Mutex<Vec<PathBuf>>) -> Result<u64, FilesError> {
    let mut total = 0_u64;
    let mut children = Vec::new();
    let pending = || {
        queue.lock().map_err(|error| FilesError::Io {
            message: format!("directory scan queue: {error}"),
        })
    };
    loop {
        let Some(dir) = pending()?.pop() else {
            return Ok(total);
        };
        total = total.saturating_add(sum_dir_entries(&dir, &mut children)?);
        if !children.is_empty() {
            pending()?.append(&mut children);
        }
    }
}

fn sum_dir_entries(dir: &Path, stack: &mut Vec<PathBuf>) -> Result<u64, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(io(err)),
    };
    let mut subtotal: u64 = 0;
    for entry in entries {
        let entry = entry.map_err(io)?;
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(io(err)),
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            stack.push(entry.path());
        } else {
            subtotal = subtotal.saturating_add(meta.len());
        }
    }
    Ok(subtotal)
}
