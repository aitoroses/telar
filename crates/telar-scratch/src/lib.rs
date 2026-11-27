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
    use super::{scratch, wait_until};
    use std::fs;
    use std::io::ErrorKind;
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
