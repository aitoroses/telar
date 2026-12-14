use self::tree::Visit;
use super::*;
use std::fs;
use std::path::Path;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::{Scratch, scratch};

const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

fn power(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

fn fixture(name: &str) -> (Scratch, Scratch, RetireScope) {
    let output = scratch(&format!("{name}-out")).unwrap();
    let state = scratch(&format!("{name}-state")).unwrap();
    fs::create_dir_all(output.join("cache/sub")).unwrap();
    fs::write(output.join("cache/CACHEDIR.TAG"), SIGNATURE).unwrap();
    fs::write(output.join("cache/sub/a.bin"), [0_u8; 20]).unwrap();
    let target = RetireTarget {
        instance: "inst".to_owned(),
        key: "key".to_owned(),
        relative: "cache".to_owned(),
        operation: "op1".to_owned(),
    };
    let scope = RetireScope::new(&power(&output), &power(&state), target).unwrap();
    (output, state, scope)
}

fn detached(scope: &RetireScope) -> Work {
    scope.select().unwrap().detach().unwrap().work
}

#[test]
fn retire_restart_after_the_intent_sync_defers_and_never_moves_the_source() {
    let (output, _state, scope) = fixture("retire-crash-intent");
    let selection = scope.select().unwrap();
    let lock = selection.state.lock("op1").unwrap();
    drop((selection.prepare().unwrap(), lock, selection));
    assert!(matches!(
        scope.recover().unwrap_err(),
        RetireError::Deferred(_)
    ));
    assert!(output.join("cache/sub/a.bin").exists());
    assert!(output.join(".telar-retire-op1").exists());
}

#[test]
fn retire_restart_after_the_rename_promotes_the_proven_generation_and_drains_it() {
    let (output, _state, scope) = fixture("retire-crash-rename");
    let selection = scope.select().unwrap();
    let lock = selection.state.lock("op1").unwrap();
    let (slot, _receipt) = selection.prepare().unwrap();
    let chain = &selection.chain;
    renameat_with(
        &chain.parent,
        &chain.name,
        &slot,
        TREE,
        RenameFlags::NOREPLACE,
    )
    .unwrap();
    drop((slot, lock, selection));
    let removed_bytes = 20 + 43;
    assert_eq!(scope.recover(), Ok(Reclaimed::Complete { removed_bytes }));
    assert!(!output.join("cache").exists() && !output.join(".telar-retire-op1").exists());
    assert_eq!(scope.recover(), Ok(Reclaimed::Absent));
}

#[test]
fn retire_restart_after_the_drained_phase_removes_only_the_tag() {
    let (_output, _state, scope) = fixture("retire-crash-drained");
    let mut work = detached(&scope);
    let mut removed = 0;
    work.drain_payload(&mut removed).unwrap();
    work.advance(DRAINED).unwrap();
    drop(work);
    assert_eq!(removed, 20);
    let removed_bytes = 43;
    assert_eq!(scope.recover(), Ok(Reclaimed::Complete { removed_bytes }));
}

#[test]
fn retire_restart_during_final_cleanup_clears_the_receipt_once_and_counts_nothing_twice() {
    let (output, state, scope) = fixture("retire-crash-cleanup");
    let mut work = detached(&scope);
    let mut removed = 0;
    work.drain_payload(&mut removed).unwrap();
    work.advance(DRAINED).unwrap();
    work.remove_tree(&mut removed).unwrap();
    drop(work);
    assert_eq!(removed, 20 + 43);
    assert_eq!(
        scope.recover(),
        Ok(Reclaimed::Complete { removed_bytes: 0 })
    );
    assert!(!output.join(".telar-retire-op1").exists());
    assert_eq!(fs::read_dir(state.join("retire")).unwrap().count(), 0);
    assert_eq!(scope.recover(), Ok(Reclaimed::Absent));
}

#[test]
fn retire_drain_keeps_a_directory_that_replaced_a_verified_child_before_its_removal() {
    let (output, _state, scope) = fixture("retire-drain-swap");
    let chain = scope.open_chain().unwrap();
    let verified = Node::at(&chain.leaf, OsStr::new("sub"))
        .unwrap()
        .unwrap()
        .ident;
    fs::rename(output.join("cache/sub"), output.join("cache/old-sub")).unwrap();
    fs::create_dir(output.join("cache/sub")).unwrap();
    let known = BTreeSet::from([verified]);
    let mut drain = Drain {
        known: &known,
        tag: verified,
        removed: 0,
    };
    let left = drain.left(&chain.leaf, OsStr::new("sub"), verified);
    assert!(matches!(left, Err(RetireError::Conflict(_))));
    assert!(output.join("cache/sub").is_dir());
}
