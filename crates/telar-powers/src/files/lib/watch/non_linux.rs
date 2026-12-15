use super::super::cursor::allow_child_meta_denial;
use super::super::{FilesError, canonical_root_if_present, resolve_entry_under_root};
use super::watch_err;
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy)]
pub(super) struct ScopedRoot<'a> {
    pub(super) canonical_root: &'a Path,
    pub(super) subtree: &'a Path,
}

#[derive(Clone, Copy)]
struct BranchStep<'a> {
    parent: &'a Path,
    parent_rel: &'a Path,
    skip_name: &'a OsStr,
}

pub(super) fn build_tree_watcher(
    root: &Path,
    relative_path: &str,
    allow_denied: &impl Fn(&Path) -> bool,
    dispatch: impl Fn(&Event) + Send + 'static,
) -> Result<RecommendedWatcher, FilesError> {
    let Some(canonical_root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: relative_path.to_owned(),
        });
    };
    let (target, _) = resolve_entry_under_root(&canonical_root, relative_path)?;
    if !target.is_dir() {
        return Err(FilesError::InvalidRoot {
            message: format!("{} is not a directory", target.display()),
        });
    }
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                dispatch(&event);
            }
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    register_tree_scoped(&mut watcher, &canonical_root, target, allow_denied)?;
    Ok(watcher)
}

fn has_only_normal_components(rel: &Path) -> bool {
    rel.components()
        .all(|comp| matches!(comp, Component::Normal(_)))
}

fn register_tree_scoped(
    watcher: &mut RecommendedWatcher,
    canonical_root: &Path,
    start: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    register_tree_with(canonical_root, start, allow_denied, &mut |path, mode| {
        watcher.watch(path, mode)
    })
}

pub(super) fn register_tree_with(
    canonical_root: &Path,
    start: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
    watch_path: &mut impl FnMut(&Path, RecursiveMode) -> notify::Result<()>,
) -> Result<(), FilesError> {
    let start_abs = start.clone();
    let mut stack = vec![start];
    while let Some(abs) = stack.pop() {
        let is_continuation = abs != start_abs;
        let checked = if is_continuation {
            let Some(verified) = revalidate_queued_root(canonical_root, &abs, allow_denied)? else {
                continue;
            };
            verified
        } else {
            abs
        };
        match watch_path(&checked, RecursiveMode::Recursive) {
            Ok(()) => {}
            Err(err) if is_continuation && is_missing_queued_root(&err, &checked) => {}
            Err(err) => {
                let scope = ScopedRoot {
                    canonical_root,
                    subtree: &checked,
                };
                let Some(denied_path) = scoped_denied_path(&err, scope, allow_denied) else {
                    return Err(watch_err(&err));
                };
                if denied_path != checked {
                    enqueue_failing_branch_siblings(scope, denied_path, &mut stack, allow_denied)?;
                }
            }
        }
    }
    Ok(())
}

fn check_dir_component(
    parent: &Path,
    parent_rel: &Path,
    comp: Component<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<bool, FilesError> {
    let name = comp.as_os_str();
    let current = parent.join(name);
    let current_rel = parent_rel.join(name);
    match fs::symlink_metadata(&current) {
        Ok(meta) if meta.file_type().is_symlink() => Err(FilesError::SymlinkRejected {
            path: current_rel.display().to_string(),
        }),
        Ok(meta) if !meta.is_dir() => Err(FilesError::Io {
            message: format!("{} is not a directory", current.display()),
        }),
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && allow_child_meta_denial(parent, parent_rel, name, allow_denied) =>
        {
            Ok(false)
        }
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn verify_canonical_dir(
    canonical_root: &Path,
    rel: &Path,
    current: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    match fs::canonicalize(&current) {
        Ok(canon) if canon == current && canon.starts_with(canonical_root) => Ok(Some(current)),
        Ok(_) => Err(FilesError::PathEscape {
            path: current.display().to_string(),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && let (Some(parent), Some(parent_rel), Some(name)) =
                    (current.parent(), rel.parent(), current.file_name())
                && allow_child_meta_denial(parent, parent_rel, name, allow_denied) =>
        {
            Ok(None)
        }
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn revalidate_queued_root(
    canonical_root: &Path,
    abs: &Path,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    let rel = checked_rel(canonical_root, abs)?;
    if rel.as_os_str().is_empty() {
        return Err(FilesError::PathEscape {
            path: abs.display().to_string(),
        });
    }
    let mut current = canonical_root.to_path_buf();
    let mut current_rel = PathBuf::new();
    for comp in rel.components() {
        if !check_dir_component(&current, &current_rel, comp, allow_denied)? {
            return Ok(None);
        }
        current.push(comp);
        current_rel.push(comp);
    }
    verify_canonical_dir(canonical_root, rel, current, allow_denied)
}

fn is_missing_queued_root(err: &notify::Error, root_abs: &Path) -> bool {
    if !is_watch_not_found(err) {
        return false;
    }
    match err.paths.as_slice() {
        [path] => path == root_abs,
        [] => {
            matches!(err.kind, notify::ErrorKind::PathNotFound)
                && matches!(fs::symlink_metadata(root_abs), Err(io_err) if io_err.kind() == ErrorKind::NotFound)
        }
        _ => false,
    }
}

fn is_watch_not_found(err: &notify::Error) -> bool {
    matches!(&err.kind, notify::ErrorKind::PathNotFound)
        || matches!(
            &err.kind,
            notify::ErrorKind::Io(io_err) if io_err.kind() == ErrorKind::NotFound
        )
}

pub(super) fn scoped_denied_path<'a>(
    err: &'a notify::Error,
    scope: ScopedRoot<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Option<&'a Path> {
    let notify::ErrorKind::Io(io_err) = &err.kind else {
        return None;
    };
    if io_err.kind() != ErrorKind::PermissionDenied {
        return None;
    }
    let [path] = err.paths.as_slice() else {
        return None;
    };
    let within_subtree = path.strip_prefix(scope.subtree).ok()?;
    if !has_only_normal_components(within_subtree) {
        return None;
    }
    let rel = path.strip_prefix(scope.canonical_root).ok()?;
    if rel.as_os_str().is_empty() || !has_only_normal_components(rel) {
        return None;
    }
    allow_denied(rel).then_some(path.as_path())
}

fn enqueue_failing_branch_siblings(
    scope: ScopedRoot<'_>,
    denied_path: &Path,
    stack: &mut Vec<PathBuf>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    let mut current = denied_path;
    while current != scope.subtree {
        let Some(parent) = current.parent() else {
            return Err(FilesError::PathEscape {
                path: denied_path.display().to_string(),
            });
        };
        let Some(skip_name) = current.file_name() else {
            return Err(FilesError::PathEscape {
                path: denied_path.display().to_string(),
            });
        };
        let parent_rel = checked_rel(scope.canonical_root, parent)?;
        let step = BranchStep {
            parent,
            parent_rel,
            skip_name,
        };
        push_sibling_dirs(scope, step, stack, allow_denied)?;
        current = parent;
    }
    Ok(())
}

fn checked_rel<'a>(canonical_root: &Path, path: &'a Path) -> Result<&'a Path, FilesError> {
    let rel = path
        .strip_prefix(canonical_root)
        .map_err(|_err| FilesError::PathEscape {
            path: path.display().to_string(),
        })?;
    if !has_only_normal_components(rel) {
        return Err(FilesError::PathEscape {
            path: path.display().to_string(),
        });
    }
    Ok(rel)
}

fn open_sibling_dir(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<fs::ReadDir>, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let meta = match fs::symlink_metadata(step.parent) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound && step.parent != scope.subtree => {
            return Ok(None);
        }
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) => {
            return Ok(None);
        }
        Err(err) => return Err(io(err)),
    };
    if meta.file_type().is_symlink() {
        return Err(FilesError::SymlinkRejected {
            path: step.parent_rel.display().to_string(),
        });
    }
    match fs::read_dir(step.parent) {
        Ok(entries) => Ok(Some(entries)),
        Err(err) if err.kind() == ErrorKind::NotFound && step.parent != scope.subtree => Ok(None),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) => {
            Ok(None)
        }
        Err(err) => Err(io(err)),
    }
}

fn checked_sibling_dir(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    entry: &fs::DirEntry,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    let name = entry.file_name();
    if name == step.skip_name {
        return Ok(None);
    }
    let meta = match entry.metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && allow_child_meta_denial(step.parent, step.parent_rel, &name, allow_denied) =>
        {
            return Ok(None);
        }
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(None);
    }
    let child_abs = entry.path();
    let child_rel = checked_rel(scope.canonical_root, &child_abs)?;
    if child_abs.strip_prefix(scope.subtree).is_err() || child_rel != step.parent_rel.join(&name) {
        return Err(FilesError::PathEscape {
            path: child_abs.display().to_string(),
        });
    }
    Ok(Some(child_abs))
}

fn push_sibling_dirs(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    stack: &mut Vec<PathBuf>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    let Some(entries) = open_sibling_dir(scope, step, allow_denied)? else {
        return Ok(());
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err)
                if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) =>
            {
                break;
            }
            Err(err) => {
                return Err(FilesError::Io {
                    message: err.to_string(),
                });
            }
        };
        if let Some(child_abs) = checked_sibling_dir(scope, step, &entry, allow_denied)? {
            stack.push(child_abs);
        }
    }
    Ok(())
}
