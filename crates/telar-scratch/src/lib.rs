use std::fs::{File, Permissions};
use std::io::{self, Read};
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::{Builder, TempDir};

const MODE_WATCHDOG: &str = "import os, sys\ntry:\n os.setsid()\nexcept OSError:\n pass\nos.write(1, b'R')\nos.close(1)\nsys.stdin.buffer.read()\ntry:\n os.chmod(sys.argv[1], int(sys.argv[2], 8))\nexcept OSError:\n pass\n";

#[derive(Debug)]
#[must_use]
pub struct TemporaryMode {
    file: File,
    previous: Permissions,
    stdin: Option<ChildStdin>,
    child: Child,
}

impl TemporaryMode {
    pub fn set(path: &Path, mode: u32) -> io::Result<Self> {
        let file = File::open(path)?;
        let previous = file.metadata()?.permissions();
        let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let prev_octal = format!("{:o}", previous.mode() & 0o7777);
        #[expect(
            clippy::disallowed_methods,
            reason = "TemporaryMode spawns a detached watchdog so SIGKILL still restores permissions"
        )]
        let mut child = Command::new("python3")
            .arg("-c")
            .arg(MODE_WATCHDOG)
            .arg(&target)
            .arg(&prev_octal)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("mode watchdog stdin missing"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("mode watchdog stdout missing"))?;
        let mut ready = [0_u8; 1];
        if let Err(err) = stdout.read_exact(&mut ready) {
            drop(stdin);
            drop(child.wait());
            return Err(err);
        }
        let guard = Self {
            file,
            previous,
            stdin: Some(stdin),
            child,
        };
        guard.file.set_permissions(Permissions::from_mode(mode))?;
        Ok(guard)
    }
}

impl Drop for TemporaryMode {
    fn drop(&mut self) {
        drop(self.file.set_permissions(self.previous.clone()));
        drop(self.stdin.take());
        drop(self.child.wait());
    }
}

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
    use super::{SOCKET_NAME_MAX, TemporaryMode, scratch, socket_dir, wait_until};
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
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

    #[test]
    fn temporary_mode_restores_permissions_on_drop() {
        let dir = scratch("mode-drop").unwrap();
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::set_permissions(&sub, Permissions::from_mode(0o700)).unwrap();
        let guard = TemporaryMode::set(&sub, 0o300).unwrap();
        assert_eq!(
            fs::metadata(&sub).unwrap().permissions().mode() & 0o777,
            0o300
        );
        drop(guard);
        assert_eq!(
            fs::metadata(&sub).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}
