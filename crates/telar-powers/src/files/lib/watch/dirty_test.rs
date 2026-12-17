#![cfg(test)]
use notify::{Event, EventKind};
use std::fs;
use std::sync::Arc;
use telar_scratch::scratch;

#[test]
fn dirty_observers_keep_independent_revisions_across_handover() {
    use super::{FileDirty, dispatch_dirty_event};
    use telar_core::world::{GrantIssuer, PowerKind};

    let root = scratch("watch-handover").unwrap();
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
    let files = super::FilesPower::from_grant(grant).unwrap();
    let parent = root.join("dir");
    fs::create_dir(&parent).unwrap();
    let rel = "dir/history.jsonl";
    fs::write(root.join(rel), "a").unwrap();
    fs::write(parent.join("other"), "b").unwrap();
    let first = files.watch_dirty(rel).unwrap();
    let signal = |dirty: &FileDirty| {
        let reg = &dirty.registration;
        assert!(dispatch_dirty_event(
            &Event::new(EventKind::Any).add_path(root.join(rel)),
            &reg.target.1,
            &reg.revision
        ));
    };
    signal(&first);
    let second = files.watch_dirty_alongside(rel, &first).unwrap();
    assert!(Arc::ptr_eq(&first.registration, &second.registration));
    assert!(first.is_dirty());
    assert!(first.take());
    drop(first);
    signal(&second);
    assert!(second.take());
    let other = files.watch_dirty_alongside("dir/other", &second).unwrap();
    assert!(!Arc::ptr_eq(&other.registration, &second.registration));
    assert!(
        files
            .watch_dirty_alongside("../history.jsonl", &second)
            .is_err()
    );
    fs::rename(&parent, root.join("moved")).unwrap();
    fs::create_dir(&parent).unwrap();
    fs::write(root.join(rel), "c").unwrap();
    let next = files.watch_dirty_alongside(rel, &second).unwrap();
    assert!(!Arc::ptr_eq(&next.registration, &second.registration));
}
