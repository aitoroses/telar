use super::{DurableFault, DurablePoint, FilesPower, read_durable_private, replace_private};
use std::fs;
use std::path::Path;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::scratch;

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
    let armed = DurableFault::arm(DurablePoint::DirSync, &state);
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
    let armed = DurableFault::arm(DurablePoint::DirSync, &dir);
    assert!(replace_private(&files, "s-1.json", b"two").is_err());
    assert_eq!(fs::read(dir.join("s-1.json")).unwrap(), b"two");
    let reopened = files_at(&dir);
    assert!(read_durable_private(&reopened, "s-1.json", 16).is_err());
    drop(armed);
    let parent = DurableFault::arm(DurablePoint::DirSync, &state);
    assert!(read_durable_private(&reopened, "s-1.json", 16).is_err());
    drop(parent);
    assert_eq!(
        read_durable_private(&reopened, "s-1.json", 16).unwrap(),
        b"two"
    );
}

#[test]
fn durable_replace_file_sync_and_persist_failures_preserve_prior_file_and_recover() {
    let state = scratch("durable-fail-sync-persist").unwrap();
    let dir = state.join("requests");
    let files = files_at(&dir);
    let target = dir.join("s-1.json");
    replace_private(&files, "s-1.json", b"one").unwrap();
    let sync_fault = DurableFault::arm(DurablePoint::FileSync, &target);
    assert!(replace_private(&files, "s-1.json", b"two").is_err());
    assert_eq!(fs::read(&target).unwrap(), b"one");
    assert!(read_durable_private(&files, "s-1.json", 16).is_err());
    drop(sync_fault);
    let persist_fault = DurableFault::arm(DurablePoint::Persist, &target);
    assert!(replace_private(&files, "s-1.json", b"two").is_err());
    assert_eq!(fs::read(&target).unwrap(), b"one");
    assert_eq!(
        read_durable_private(&files, "s-1.json", 16).unwrap(),
        b"one"
    );
    drop(persist_fault);
    replace_private(&files, "s-1.json", b"two").unwrap();
    assert_eq!(
        read_durable_private(&files, "s-1.json", 16).unwrap(),
        b"two"
    );
}
