use std::io;
use std::ops::Deref;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{Builder, TempDir};

#[derive(Debug)]
pub struct Scratch(TempDir);

pub fn scratch(name: &str) -> io::Result<Scratch> {
    Builder::new()
        .prefix(&format!("telar-{name}-"))
        .tempdir()
        .map(Scratch)
}

pub fn scratch_in(parent: &Path, name: &str) -> io::Result<Scratch> {
    Builder::new()
        .prefix(&format!("telar-{name}-"))
        .tempdir_in(parent)
        .map(Scratch)
}

pub const SOCKET_NAME_MAX: usize = 16;

const SUN_PATH_MAX: usize = 104;

pub fn socket_dir(name: &str) -> io::Result<Scratch> {
    let dir = Builder::new()
        .prefix(&format!("t-{name}-"))
        .tempdir_in("/tmp")
        .map(Scratch)?;
    let longest = dir.as_os_str().len().saturating_add(1 + SOCKET_NAME_MAX);
    if longest >= SUN_PATH_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "socket directory {} leaves no room for a {SOCKET_NAME_MAX}-byte socket name under the {SUN_PATH_MAX}-byte sun_path limit; give it a shorter name",
                dir.display()
            ),
        ));
    }
    Ok(dir)
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.0.path()
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        self.0.path()
    }
}

pub fn wait_until(
    deadline: Duration,
    what: &str,
    mut ready: impl FnMut() -> bool,
) -> io::Result<()> {
    const STEP: Duration = Duration::from_millis(10);
    let start = Instant::now();
    loop {
        if ready() {
            return Ok(());
        }
        let Some(left) = deadline
            .checked_sub(start.elapsed())
            .filter(|left| !left.is_zero())
        else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {deadline:?} waiting for {what}"),
            ));
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "wait_until is the shared polling helper tests use instead of bare sleep"
        )]
        thread::sleep(left.min(STEP));
    }
}

#[cfg(test)]
mod tests {
    use super::{SOCKET_NAME_MAX, scratch, socket_dir, wait_until};
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    #[test]
    fn a_scratch_directory_and_what_it_holds_go_when_its_guard_drops() {
        let dir = scratch("drop").unwrap();
        let path = dir.to_path_buf();
        fs::create_dir_all(path.join("a/b")).unwrap();
        fs::write(path.join("a/b/c"), "x").unwrap();
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("telar-drop-")
        );
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn two_scratch_directories_of_one_name_are_apart() {
        let (one, two) = (scratch("same").unwrap(), scratch("same").unwrap());
        assert_ne!(&*one, &*two);
    }

    #[test]
    fn a_socket_directory_ignores_tmpdir_and_fits_a_socket_name_under_sun_path() {
        let dir = socket_dir("sock").unwrap();
        assert!(dir.starts_with("/tmp"), "{}", dir.display());
        let longest = dir.join("s".repeat(SOCKET_NAME_MAX));
        UnixListener::bind(&longest).unwrap();
        let path = dir.to_path_buf();
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn a_socket_directory_whose_name_leaves_no_room_for_a_socket_is_refused() {
        let err = socket_dir(&"n".repeat(100)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(err.to_string().contains("sun_path"), "{err}");
    }

    #[test]
    fn wait_until_succeeds_when_ready_and_names_what_it_waited_for_on_timeout() {
        let mut checks = 0_u32;
        wait_until(Duration::from_secs(1), "second check", || {
            checks = checks.saturating_add(1);
            checks >= 2
        })
        .unwrap();
        assert_eq!(checks, 2);

        let err =
            wait_until(Duration::from_millis(20), "marker file to appear", || false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert!(
            err.to_string().contains("marker file to appear"),
            "unexpected error: {err}"
        );
    }
}
