use super::{FilesError, FilesPower, read_durable_private, replace_private};
use core::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::scratch;

thread_local! {
    static FAIL_SYNC: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub(super) fn check_sync(dir: &Path) -> Result<(), FilesError> {
    let blocked = FAIL_SYNC.with_borrow(|armed| armed.as_deref() == Some(dir));
    if blocked {
        return Err(FilesError::Io {
            message: String::from("injected sync failure"),
        });
    }
    Ok(())
}

struct FailSync;

impl FailSync {
    fn arm(dir: &Path) -> Self {
        FAIL_SYNC.with_borrow_mut(|slot| *slot = Some(dir.to_path_buf()));
        Self
    }
}

impl Drop for FailSync {
    fn drop(&mut self) {
        FAIL_SYNC.with_borrow_mut(|slot| *slot = None);
    }
}

fn files_at(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

#[test]
fn durable_replace_sync_failure_after_mkdir_blocks_retry_until_parent_syncs() {
    let state = scratch("durable-fail-mkdir").unwrap();
    let dir = state.join("requests");
    let files = files_at(&dir);
    let armed = FailSync::arm(&state);
    assert!(replace_private(&files, "s-1.json", b"one").is_err());
    assert!(dir.is_dir());
    assert!(!dir.join("s-1.json").exists());
    assert!(replace_private(&files, "s-1.json", b"one").is_err());
    assert!(replace_private(&files, "s-2.json", b"two").is_err());
    assert!(!dir.join("s-1.json").exists() && !dir.join("s-2.json").exists());
    drop(armed);
    replace_private(&files, "s-1.json", b"one").unwrap();
    let reopened = files_at(&dir);
    assert_eq!(
        read_durable_private(&reopened, "s-1.json", 16).unwrap(),
        b"one"
    );
}

#[test]
fn durable_replace_sync_failure_after_rename_blocks_recovery_until_dir_syncs() {
    let state = scratch("durable-fail-rename").unwrap();
    let dir = state.join("requests");
    let files = files_at(&dir);
    replace_private(&files, "s-1.json", b"one").unwrap();
    let armed = FailSync::arm(&dir);
    assert!(replace_private(&files, "s-1.json", b"two").is_err());
    assert_eq!(fs::read(dir.join("s-1.json")).unwrap(), b"two");
    let reopened = files_at(&dir);
    assert!(read_durable_private(&reopened, "s-1.json", 16).is_err());
    drop(armed);
    let parent = FailSync::arm(&state);
    assert!(read_durable_private(&reopened, "s-1.json", 16).is_err());
    drop(parent);
    assert_eq!(
        read_durable_private(&reopened, "s-1.json", 16).unwrap(),
        b"two"
    );
}

#[test]
fn durable_replace_private_on_guards_delivery_and_post_rename_sync() {
    use super::replace_private_on;
    use core::sync::atomic::{AtomicUsize, Ordering};

    let state = scratch("files-durable-on").unwrap();
    let req = state.join("requests");
    let power = files_at(&req);
    replace_private(&power, "s-1.json", b"one").unwrap();

    let called = AtomicUsize::new(0);
    let armed = FailSync::arm(&state);
    assert!(
        replace_private_on(&power, "s-1.json", b"two", || {
            called.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .is_err()
    );
    drop(armed);
    assert_eq!(called.load(Ordering::SeqCst), 0);
    assert_eq!(
        read_durable_private(&power, "s-1.json", 16).unwrap(),
        b"one"
    );

    assert!(
        replace_private_on(&power, "s-1.json", b"two", || {
            Err(FilesError::Io {
                message: String::from("sink failed"),
            })
        })
        .is_err()
    );
    assert_eq!(
        read_durable_private(&power, "s-1.json", 16).unwrap(),
        b"one"
    );

    let armed = FailSync::arm(&req);
    assert!(
        replace_private_on(&power, "s-1.json", b"two", || {
            called.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .is_err()
    );
    assert_eq!(called.load(Ordering::SeqCst), 1);
    assert!(read_durable_private(&power, "s-1.json", 16).is_err());
    drop(armed);
    assert_eq!(
        read_durable_private(&power, "s-1.json", 16).unwrap(),
        b"two"
    );
}
