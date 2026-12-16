use super::{
    FilesError, FilesPower, SQLITE_SIDECARS, WRITE_WAIT, canonical_root_dir,
    canonical_root_if_present, parse_relative_path, reject_if_symlink, sqlite_err,
    walk_existing_without_symlinks,
};
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, absolute};

const SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    pub(super) fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    #[must_use]
    pub const fn parts(self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    #[cfg(target_os = "linux")]
    pub(super) const fn from_dev_ino(dev: u64, ino: u64) -> Self {
        Self { dev, ino }
    }

    #[cfg(all(target_os = "linux", test))]
    pub(super) const fn dev_ino(self) -> (u64, u64) {
        (self.dev, self.ino)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    RegularFile,
}

pub(super) fn entry_identity(
    root: &Path,
    name: &str,
    kind: EntryKind,
) -> Result<FileIdentity, FilesError> {
    let rel = parse_relative_path(name)?;
    let Some(root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: name.to_owned(),
        });
    };
    let entry = walk_existing_without_symlinks(&root, &rel)?;
    let noun = match kind {
        EntryKind::Directory => "a directory",
        EntryKind::RegularFile => "a regular file",
    };
    let is_kind = |meta: &Metadata| match kind {
        EntryKind::Directory => meta.is_dir(),
        EntryKind::RegularFile => meta.is_file(),
    };
    match fs::symlink_metadata(&entry) {
        Ok(meta) if is_kind(&meta) => Ok(FileIdentity::of(&meta)),
        Ok(_) => Err(FilesError::Io {
            message: format!("not {noun} under granted root: {name}"),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(FilesError::NotFound {
            path: name.to_owned(),
        }),
        Err(err) => Err(io_err(&err)),
    }
}

pub(super) fn file_identity(root: &Path, relative: &str) -> Result<FileIdentity, FilesError> {
    let path = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(parse_relative_path(relative)?)
    };
    fs::metadata(&path)
        .map(|meta| FileIdentity::of(&meta))
        .map_err(|err| missing_or_io(&err, relative))
}

pub(super) fn real_path(root: &Path, relative: &str) -> Result<PathBuf, FilesError> {
    let path = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(parse_relative_path(relative)?)
    };
    fs::canonicalize(&path).map_err(|err| missing_or_io(&err, relative))
}

pub(super) fn missing_or_io(err: &io::Error, relative: &str) -> FilesError {
    if err.kind() == ErrorKind::NotFound {
        FilesError::NotFound {
            path: relative.to_owned(),
        }
    } else {
        io_err(err)
    }
}

pub(super) fn path_identities(
    root: &Path,
    relative: &str,
) -> Result<BTreeSet<FileIdentity>, FilesError> {
    let path = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(parse_relative_path(relative)?)
    };
    let path = absolute(&path).map_err(|err| io_err(&err))?;
    let mut walk = Walk {
        ids: BTreeSet::new(),
        hops: 0,
        dir: PathBuf::new(),
        pending: Vec::new(),
    };
    walk.queue(&path);
    walk.resolve()?;
    Ok(walk.ids)
}

enum Step {
    Root,
    Up,
    Name(OsString),
}

struct Walk {
    ids: BTreeSet<FileIdentity>,
    hops: usize,
    dir: PathBuf,
    pending: Vec<Step>,
}

impl Walk {
    fn queue(&mut self, path: &Path) {
        let steps = path.components().rev().filter_map(|part| match part {
            Component::Prefix(_) | Component::RootDir => Some(Step::Root),
            Component::CurDir => None,
            Component::ParentDir => Some(Step::Up),
            Component::Normal(name) => Some(Step::Name(name.to_owned())),
        });
        self.pending.extend(steps);
    }

    fn resolve(&mut self) -> Result<(), FilesError> {
        while let Some(step) = self.pending.pop() {
            let entered = match step {
                Step::Root => self.enter(PathBuf::from("/"))?,
                Step::Up => {
                    self.dir.pop();
                    true
                }
                Step::Name(name) => self.enter(self.dir.join(name))?,
            };
            if !entered {
                break;
            }
        }
        Ok(())
    }

    fn enter(&mut self, next: PathBuf) -> Result<bool, FilesError> {
        let Some(meta) = present(fs::symlink_metadata(&next))? else {
            return Ok(false);
        };
        if meta.file_type().is_symlink() {
            self.follow(&next)?;
            return Ok(true);
        }
        self.ids.insert(FileIdentity::of(&meta));
        self.dir = next;
        Ok(meta.is_dir() || self.pending.is_empty())
    }

    fn follow(&mut self, link: &Path) -> Result<(), FilesError> {
        self.hops = self.hops.saturating_add(1);
        if self.hops > SYMLINK_HOPS {
            return Err(FilesError::Io {
                message: format!("{} has too many symlinks", link.display()),
            });
        }
        let target = fs::read_link(link).map_err(|err| io_err(&err))?;
        self.queue(&target);
        Ok(())
    }
}

fn present(found: io::Result<Metadata>) -> Result<Option<Metadata>, FilesError> {
    match found {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(err) => Err(io_err(&err)),
    }
}

pub fn check_contained_entry(files: &FilesPower, relative: &str) -> Result<(), FilesError> {
    super::remove::check_contained_entry(&files.root, relative)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafLinkState {
    SingleOrDir,
    MultiLinkFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitnessOrigin {
    ProspectivePath,
    OpenObject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathWitness {
    pub resolved: PathBuf,
    pub ancestors: BTreeSet<(u64, u64)>,
    pub leaf: Option<(u64, u64)>,
    pub link_state: LeafLinkState,
    pub origin: WitnessOrigin,
    pub complete_ancestry: bool,
}

pub fn inspect_path_witness(files: &FilesPower, relative: &str) -> Result<PathWitness, FilesError> {
    let raw = if relative.is_empty() {
        files.root.clone()
    } else {
        files.root.join(parse_relative_path(relative)?)
    };
    let Some(phys) = resolve_physical(&raw) else {
        return Err(FilesError::Io {
            message: format!("unable to resolve physical path {}", raw.display()),
        });
    };
    Ok(physical_to_witness(phys))
}

#[must_use]
pub fn inspect_absolute_witness(path: &Path) -> Option<PathWitness> {
    if !path.is_absolute()
        || path
            .to_str()
            .is_some_and(|s| s.is_empty() || s.chars().any(char::is_control))
    {
        return None;
    }
    resolve_physical(path).map(physical_to_witness)
}

pub fn inspect_open_file_witness(
    file: &File,
    origin_path: Option<&Path>,
) -> Result<PathWitness, FilesError> {
    let meta = file.metadata().map_err(|err| io_err(&err))?;
    let leaf = FileIdentity::of(&meta).parts();
    let link_state = if meta.is_file() && meta.nlink() != 1 {
        LeafLinkState::MultiLinkFile
    } else {
        LeafLinkState::SingleOrDir
    };
    let mut ancestors = BTreeSet::from([leaf]);
    let mut resolved = PathBuf::new();
    let complete_ancestry = if let Some(path) = origin_path
        && let Some(phys) = resolve_physical(path)
    {
        ancestors.extend(phys.ids.iter().map(|id| id.parts()));
        resolved = phys.resolved;
        phys.self_id.map(FileIdentity::parts) == Some(leaf)
    } else {
        false
    };
    Ok(PathWitness {
        resolved,
        ancestors,
        leaf: Some(leaf),
        link_state,
        origin: WitnessOrigin::OpenObject,
        complete_ancestry,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SqliteOpenMode {
    CreateOrOpen,
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SqliteProvenanceState {
    Protected,
    Unprotected,
}

pub trait OpenExclusion {}

#[cfg(any(test, feature = "fixture"))]
#[derive(Debug)]
pub struct SqliteOpenHook;

#[cfg(any(test, feature = "fixture"))]
mod open_hook {
    use core::cell::RefCell;

    type HookFn = Box<dyn FnMut()>;

    thread_local! {
        static HOOK: RefCell<Option<HookFn>> = RefCell::new(None);
    }

    pub(super) fn arm(f: impl FnMut() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(f)));
    }

    pub(super) fn clear() {
        HOOK.with(|slot| *slot.borrow_mut() = None);
    }

    pub(super) fn fire() {
        let mut active = HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(ref mut f) = active {
            f();
        }
    }
}

#[cfg(any(test, feature = "fixture"))]
impl SqliteOpenHook {
    #[must_use]
    pub fn arm_once(f: impl FnOnce() + 'static) -> Self {
        let mut opt = Some(f);
        open_hook::arm(move || {
            if let Some(cb) = opt.take() {
                cb();
            }
        });
        Self
    }
}

#[cfg(any(test, feature = "fixture"))]
impl Drop for SqliteOpenHook {
    fn drop(&mut self) {
        open_hook::clear();
    }
}

pub(super) type SqliteOpener = fn(&Path) -> Result<Connection, FilesError>;
pub(super) type OpenedSqlite = (Connection, (PathBuf, FileIdentity), SqliteProvenanceState);

fn stat_identity(target: &Path) -> Result<(PathBuf, FileIdentity), FilesError> {
    reject_if_symlink(target)?;
    let canon = fs::canonicalize(target).map_err(|err| io_err(&err))?;
    let meta = fs::symlink_metadata(&canon).map_err(|err| io_err(&err))?;
    if meta.file_type().is_symlink() {
        return Err(FilesError::SymlinkRejected {
            path: canon.display().to_string(),
        });
    }
    Ok((canon, FileIdentity::of(&meta)))
}

pub(super) fn open_sqlite_with_provenance(
    target: &Path,
    mode: SqliteOpenMode,
    state: SqliteProvenanceState,
    open_conn: SqliteOpener,
) -> Result<OpenedSqlite, FilesError> {
    let before = match mode {
        SqliteOpenMode::Existing => Some(stat_identity(target)?),
        SqliteOpenMode::CreateOrOpen => match fs::symlink_metadata(target) {
            Ok(_) => Some(stat_identity(target)?),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(io_err(&err)),
        },
    };
    let open_path = before.as_ref().map_or(target, |(canon, _)| canon.as_path());
    if matches!(mode, SqliteOpenMode::Existing) {
        let _drop_lock = File::open(open_path).map_err(|err| io_err(&err))?;
    }
    let conn = open_conn(open_path)?;
    conn.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
        .map_err(|err| FilesError::Sqlite {
            message: err.to_string(),
        })?;
    #[cfg(any(test, feature = "fixture"))]
    open_hook::fire();
    let after = stat_identity(target)?;
    if let Some(expected) = before
        && expected != after
    {
        return Err(FilesError::Io {
            message: String::from("sqlite target identity changed during open"),
        });
    }
    Ok((conn, after, state))
}

pub(super) fn prepare_sqlite_target(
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

pub(super) fn check_sqlite_and_sidecars(target: &Path) -> Result<(), FilesError> {
    reject_if_symlink(target)?;
    let base = target.as_os_str().to_os_string();
    for suffix in SQLITE_SIDECARS {
        let mut sidecar = base.clone();
        sidecar.push(suffix);
        reject_if_symlink(Path::new(&sidecar))?;
    }
    Ok(())
}

pub(super) fn open_guarded_rw_connection(target: &Path) -> Result<Connection, FilesError> {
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

pub(super) fn open_guarded_ro_connection(target: &Path) -> Result<Connection, FilesError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(target, flags).map_err(|err| sqlite_err(&err))?;
    conn.busy_timeout(WRITE_WAIT)
        .map_err(|err| sqlite_err(&err))?;
    Ok(conn)
}

pub(super) fn open_guarded_existing_rw_connection(target: &Path) -> Result<Connection, FilesError> {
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

pub(super) fn validate_existing_sqlite_target(
    root: &Path,
    relative_path: &str,
) -> Result<PathBuf, FilesError> {
    let rel = parse_relative_path(relative_path)?;
    let canonical_root = canonical_root_dir(root)?;
    let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
    reject_if_symlink(&candidate)?;
    let canonical_target =
        fs::canonicalize(&candidate).map_err(|err| missing_or_io(&err, relative_path))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    check_sqlite_and_sidecars(&candidate)?;
    Ok(candidate)
}

fn physical_to_witness(phys: PhysicalPath) -> PathWitness {
    let ancestors = phys.ids.iter().map(|id| id.parts()).collect();
    let leaf = phys.self_id.map(FileIdentity::parts);
    let link_state = if phys.leaf_multi_link_file {
        LeafLinkState::MultiLinkFile
    } else {
        LeafLinkState::SingleOrDir
    };
    PathWitness {
        resolved: phys.resolved,
        ancestors,
        leaf,
        link_state,
        origin: WitnessOrigin::ProspectivePath,
        complete_ancestry: leaf.is_some(),
    }
}

struct PhysicalPath {
    resolved: PathBuf,
    ids: BTreeSet<FileIdentity>,
    self_id: Option<FileIdentity>,
    leaf_multi_link_file: bool,
}

struct PhysicalWalk {
    ids: BTreeSet<FileIdentity>,
    hops: usize,
    dir: PathBuf,
    tail: Option<Vec<OsString>>,
    self_id: Option<FileIdentity>,
    leaf_multi_link_file: bool,
    pending: Vec<Step>,
}

fn resolve_physical(path: &Path) -> Option<PhysicalPath> {
    let abs = absolute(path).ok()?;
    let mut walk = PhysicalWalk {
        ids: BTreeSet::new(),
        hops: 0,
        dir: PathBuf::new(),
        tail: None,
        self_id: None,
        leaf_multi_link_file: false,
        pending: Vec::new(),
    };
    walk.queue(&abs);
    if !walk.run() {
        return None;
    }
    let mut resolved = fs::canonicalize(&walk.dir).ok()?;
    if let Some(tail) = walk.tail {
        for part in tail {
            resolved.push(part);
        }
    }
    Some(PhysicalPath {
        resolved,
        ids: walk.ids,
        self_id: walk.self_id,
        leaf_multi_link_file: walk.leaf_multi_link_file,
    })
}

impl PhysicalWalk {
    fn queue(&mut self, path: &Path) {
        let steps = path.components().rev().filter_map(|part| match part {
            Component::Prefix(_) | Component::RootDir => Some(Step::Root),
            Component::CurDir => None,
            Component::ParentDir => Some(Step::Up),
            Component::Normal(name) => Some(Step::Name(name.to_owned())),
        });
        self.pending.extend(steps);
    }

    fn run(&mut self) -> bool {
        while let Some(step) = self.pending.pop() {
            if !self.step(step) {
                return false;
            }
        }
        true
    }

    fn step(&mut self, step: Step) -> bool {
        match step {
            Step::Root => self.enter_root(),
            Step::Up => {
                if self.tail.is_some() {
                    return false;
                }
                self.dir.pop();
                true
            }
            Step::Name(name) => {
                if let Some(tail) = self.tail.as_mut() {
                    tail.push(name);
                    true
                } else {
                    self.enter_name(name)
                }
            }
        }
    }

    fn enter_root(&mut self) -> bool {
        self.tail = None;
        self.self_id = None;
        self.leaf_multi_link_file = false;
        let root = PathBuf::from("/");
        let Ok(meta) = fs::symlink_metadata(&root) else {
            return false;
        };
        let id = FileIdentity::of(&meta);
        self.ids.insert(id);
        self.dir = root;
        if self.pending.is_empty() {
            self.self_id = Some(id);
        }
        true
    }

    fn enter_name(&mut self, name: OsString) -> bool {
        let next = self.dir.join(&name);
        match fs::symlink_metadata(&next) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                self.tail = Some(vec![name]);
                true
            }
            Err(_) => false,
            Ok(meta) if meta.file_type().is_symlink() => self.follow(&next),
            Ok(meta) => {
                let id = FileIdentity::of(&meta);
                self.ids.insert(id);
                self.dir = next;
                if self.pending.is_empty() {
                    self.self_id = Some(id);
                    self.leaf_multi_link_file = meta.is_file() && meta.nlink() != 1;
                    true
                } else {
                    meta.is_dir()
                }
            }
        }
    }

    fn follow(&mut self, link: &Path) -> bool {
        self.hops = self.hops.saturating_add(1);
        if self.hops > SYMLINK_HOPS {
            return false;
        }
        let Ok(target) = fs::read_link(link) else {
            return false;
        };
        self.queue(&target);
        true
    }
}

fn io_err(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}
