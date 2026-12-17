use super::{FilesError, FilesPower};
use core::time::Duration;

type Wake = Result<bool, FilesError>;

#[cfg(not(target_os = "macos"))]
pub fn watch_publication(
    files: &FilesPower,
    relative_path: &str,
) -> Result<impl Fn(Duration) -> Wake + use<>, FilesError> {
    let watcher = files.watch(relative_path)?;
    Ok(move |timeout| watcher.recv_timeout(timeout).map(|event| event.is_some()))
}

#[cfg(target_os = "macos")]
pub fn watch_publication(
    files: &FilesPower,
    relative_path: &str,
) -> Result<impl Fn(Duration) -> Wake + use<>, FilesError> {
    use super::super::socket::io_err;
    use kqueue::{EventFilter, FilterFlag, Watcher};
    use rustix::fs::{Mode, OFlags, open};
    use std::fs::File;

    let (parent, _) = super::resolve_watch_target(files.root(), relative_path)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = File::from(open(parent, flags, Mode::empty()).map_err(|e| io_err(&e.into()))?);
    let mut queue = Watcher::new().map_err(|e| io_err(&e))?;
    queue
        .add_file(&dir, EventFilter::EVFILT_VNODE, FilterFlag::NOTE_WRITE)
        .and_then(|()| queue.watch())
        .map_err(|e| io_err(&e))?;
    Ok(move |timeout| {
        let _keep_open = &dir;
        match queue.poll(Some(timeout)) {
            Some(event) if event.is_err() => Err(FilesError::Io {
                message: format!("directory notification failed: {event:?}"),
            }),
            Some(_) => Ok(true),
            None => Ok(false),
        }
    })
}
