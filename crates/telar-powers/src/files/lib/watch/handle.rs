use super::super::{FilesError, canonical_root_if_present, resolve_entry_under_root};
use super::WatchSink;
use super::anchor::errno_io;
use super::backend::{RealInotify, StopSignal};
use super::engine::Engine;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

pub(super) struct LinuxTreeHandle {
    stop: StopSignal,
    worker: Option<JoinHandle<()>>,
}

impl Drop for LinuxTreeHandle {
    fn drop(&mut self) {
        self.stop.notify();
        if let Some(handle) = self.worker.take() {
            drop(handle.join());
        }
    }
}

pub(super) fn spawn_linux_tree(
    root: &Path,
    relative_path: &str,
    allow_denied: impl Fn(&Path) -> bool + Send + 'static,
    sink: WatchSink,
) -> Result<LinuxTreeHandle, FilesError> {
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
    let start_rel = target
        .strip_prefix(&canonical_root)
        .map_or_else(|_| PathBuf::new(), Path::to_path_buf);
    let (backend, stop) = RealInotify::new().map_err(errno_io)?;
    let mut engine = Engine::new(backend, canonical_root, start_rel, allow_denied, sink);
    engine.initialize()?;
    let worker = thread::Builder::new()
        .name(String::from("telar-linux-watch"))
        .spawn(move || engine.run_loop())
        .map_err(|err| FilesError::Io {
            message: format!("cannot start watch worker: {err}"),
        })?;
    Ok(LinuxTreeHandle {
        stop,
        worker: Some(worker),
    })
}
