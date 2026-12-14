use super::super::census::{Census, Node, Pinned, open_dir, open_tag};
use super::super::drain::Work;
use super::super::intent::{
    ADVANCING, COMPLETE, DETACHED, DRAINED, HOOKS, PREPARED, PUBLISHING, RECHECKED, RECOVERED,
    UNLINKING, frame, lookup,
};
use super::super::{FilesPower, Reclaimed, RetireError, RetireScope, RetireTarget};
use crate::process::ProcessPower;
use rustix::fs::{RenameFlags, renameat_with};
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
use telar_scratch::{Scratch, scratch};

const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";
const TAG: u64 = 43;
const DATA: u64 = 20 + 7;
const CACHE: u64 = TAG + DATA;
const MAGIC: usize = 22;
const SEED: u64 = 0xcbf2_9ce4_8422_2325;

type Snapshot = Vec<(PathBuf, u64, Vec<u8>)>;
type Replace = fn(Vec<u8>) -> Vec<u8>;
type Surveyed = (Census, Pinned, Node);
type Append = (u8, fn(&Fx) -> u64, u64);
type Change = fn(&Path);
type Stop = (&'static str, fn(&Fx, &mut Work) -> u64, u64);

const REPLACEMENTS: [Replace; 2] = [|_| b"unrelated".to_vec(), |good| good];
const COPY: Replace = |good| good;

struct Fx {
    output: Scratch,
    state: Scratch,
    scope: RetireScope,
}

fn power(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

fn target(relative: &str, operation: &str) -> RetireTarget {
    RetireTarget {
        instance: "inst".to_owned(),
        key: "disposable-cache/1:key".to_owned(),
        relative: relative.to_owned(),
        operation: operation.to_owned(),
    }
}

impl Fx {
    fn new(name: &str) -> Self {
        let output = scratch(&format!("{name}-out")).unwrap();
        let state = scratch(&format!("{name}-state")).unwrap();
        let scope = RetireScope::new(&power(&output), &power(&state), target("a/cache", "op1"));
        let fx = Self {
            scope: scope.unwrap(),
            output,
            state,
        };
        fx.cache("a/cache");
        fx
    }

    fn cache(&self, relative: &str) {
        let dir = self.output.join(relative);
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        fs::write(dir.join("CACHEDIR.TAG"), SIGNATURE).unwrap();
        fs::write(dir.join("sub/a.bin"), [1_u8; 20]).unwrap();
        fs::write(dir.join("sub/deep/b.bin"), [2_u8; 7]).unwrap();
    }

    fn scope_for(&self, relative: &str, operation: &str) -> RetireScope {
        let (out, state) = (power(&self.output), power(&self.state));
        RetireScope::new(&out, &state, target(relative, operation)).unwrap()
    }

    fn work(&self) -> Work {
        self.scope.select().unwrap().detach().unwrap().work
    }

    fn intent(&self) -> PathBuf {
        self.state.join("retire/op1.intent")
    }

    fn slot(&self) -> PathBuf {
        self.output.join(".telar-retire-op1")
    }

    fn snapshot(&self) -> Snapshot {
        let mut rows = Vec::new();
        walk(&self.output, &mut rows);
        walk(&self.state, &mut rows);
        rows
    }

    fn assert_finished(&self) {
        assert!(!self.slot().exists());
        assert_eq!(fs::read_dir(self.state.join("retire")).unwrap().count(), 0);
        assert_eq!(self.scope.recover(), Ok(Reclaimed::Absent));
    }
}

fn walk(path: &Path, rows: &mut Snapshot) {
    let meta = fs::symlink_metadata(path).unwrap();
    let bytes = if meta.is_dir() || meta.file_type().is_fifo() {
        Vec::new()
    } else {
        fs::read(path).unwrap()
    };
    rows.push((path.to_owned(), meta.ino(), bytes));
    if meta.is_dir() {
        let mut children: Vec<PathBuf> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        children.sort();
        for child in children {
            walk(&child, rows);
        }
    }
}

fn complete(removed_bytes: u64) -> Reclaimed {
    Reclaimed::Complete { removed_bytes }
}

fn deferred(result: &Result<Reclaimed, RetireError>) -> bool {
    matches!(result, Err(RetireError::Deferred(_)))
}

fn partial_deferral(reclaimed: &Reclaimed) -> bool {
    matches!(
        reclaimed,
        Reclaimed::Partial {
            removed_bytes: 0,
            error: RetireError::Deferred(_)
        }
    )
}

fn private_dir(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn fifo(path: &Path) {
    let args = vec![path.to_str().unwrap().to_owned()];
    let kind = PowerKind::Process {
        allowed_execs: vec![AllowedCommand::new("mkfifo", args.clone()).unwrap()],
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
    let made = ProcessPower::from_grant(grant)
        .unwrap()
        .spawn_stdio("mkfifo", &args);
    assert_eq!(made.unwrap().close_stdin_and_wait().unwrap().exit_code(), 0);
}

fn substitute(fx: &Fx, replace: Replace) -> PathBuf {
    let aside = fx.state.join("retire/op1.aside");
    let good = fs::read(fx.intent()).unwrap();
    fs::rename(fx.intent(), &aside).unwrap();
    fs::write(fx.intent(), replace(good)).unwrap();
    aside
}

#[test]
fn retire_b_completion_during_recovery_after_lookup_returns_absent_and_writes_nothing() {
    let fx = Fx::new("retire-b-race-lookup");
    let retired = fx.scope.select().unwrap().detach().unwrap();
    let found = lookup(&fx.scope).unwrap().unwrap();
    assert_eq!(retired.drain(), complete(CACHE));
    fx.cache("a/cache");
    let before = fx.snapshot();
    assert!(found.open(&fx.scope).unwrap().is_none());
    assert_eq!(fx.snapshot(), before);
    assert!(fx.output.join("a/cache/sub/a.bin").exists());
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
}

#[test]
fn retire_b_completion_during_recovery_after_open_returns_absent_and_writes_nothing() {
    let fx = Fx::new("retire-b-race-open");
    let retired = fx.scope.select().unwrap().detach().unwrap();
    let opened = lookup(&fx.scope).unwrap().unwrap().open(&fx.scope);
    let opened = opened.unwrap().unwrap();
    assert_eq!(retired.drain(), complete(CACHE));
    fx.cache("a/cache");
    let before = fx.snapshot();
    assert!(opened.acquire(&fx.scope).unwrap().is_none());
    assert_eq!(fx.snapshot(), before);
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
}

#[test]
fn retire_b_substitution_drain_defers_with_the_real_intent_renamed_aside() {
    for copy in REPLACEMENTS {
        let fx = Fx::new("retire-b-swap-drain");
        let retired = fx.scope.select().unwrap().detach().unwrap();
        let aside = substitute(&fx, copy);
        let before = fx.snapshot();
        assert!(partial_deferral(&retired.drain()));
        assert_eq!(fx.snapshot(), before);
        assert!(aside.exists() && fx.slot().join("tree/sub/a.bin").exists());
    }
}

#[test]
fn retire_b_substitution_drain_defers_before_each_phase_change_and_final_cleanup() {
    let fx = Fx::new("retire-b-swap-phases");
    let mut work = fx.work();
    let mut removed = 0;
    work.drain(&mut removed).unwrap();
    assert_eq!(removed, DATA);
    for copy in REPLACEMENTS {
        let aside = substitute(&fx, copy);
        let before = fx.snapshot();
        let mut more = 0;
        assert!(matches!(
            work.remove_tree(&mut more),
            Err(RetireError::Deferred(_))
        ));
        assert_eq!((fx.snapshot(), more), (before, 0));
        fs::rename(aside, fx.intent()).unwrap();
    }
    work.remove_tree(&mut removed).unwrap();
    assert_eq!(removed, CACHE);
    let aside = substitute(&fx, COPY);
    let before = fx.snapshot();
    assert!(matches!(work.clean(), Err(RetireError::Deferred(_))));
    assert_eq!(fx.snapshot(), before);
    fs::rename(aside, fx.intent()).unwrap();
    work.clean().unwrap();
    drop(work);
    fx.assert_finished();
}

#[test]
fn retire_b_substitution_recover_defers_after_restart_and_beside_the_live_owner() {
    for copy in REPLACEMENTS {
        let fx = Fx::new("retire-b-swap-recover");
        drop(fx.work());
        let aside = substitute(&fx, copy);
        let before = fx.snapshot();
        assert!(deferred(&fx.scope.recover()));
        assert_eq!(fx.snapshot(), before);
        fs::rename(&aside, fx.intent()).unwrap();
        assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
        fx.cache("a/cache");
        let live = fx.work();
        let aside = substitute(&fx, copy);
        let before = fx.snapshot();
        assert!(deferred(&fx.scope.recover()));
        assert_eq!(fx.snapshot(), before);
        fs::rename(&aside, fx.intent()).unwrap();
        assert_eq!(live.finish(), complete(CACHE));
    }
}

#[test]
fn retire_b_substitution_recover_defers_before_its_first_phase_change() {
    let fx = Fx::new("retire-b-swap-acquired");
    drop(fx.work());
    let work = acquired(&fx);
    let aside = substitute(&fx, COPY);
    let before = fx.snapshot();
    assert!(partial_deferral(&work.finish()));
    assert_eq!(fx.snapshot(), before);
    fs::rename(aside, fx.intent()).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
}

#[test]
fn retire_b_legacy_fifo_and_special_intent_are_never_opened_or_replaced() {
    let fx = Fx::new("retire-b-fifo");
    let private = fx.state.join("retire");
    private_dir(&private);
    fifo(&private.join("op1.lock"));
    let before = fx.snapshot();
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
    assert_eq!(fx.snapshot(), before);
    fifo(&fx.intent());
    let before = fx.snapshot();
    assert!(deferred(&fx.scope.recover()));
    let detached = fx.scope.select().unwrap().detach();
    assert!(matches!(detached, Err(RetireError::Deferred(_))));
    assert_eq!(fx.snapshot(), before);
    let file_type = fs::symlink_metadata(fx.intent()).unwrap().file_type();
    assert!(file_type.is_fifo() && fx.output.join("a/cache/sub/a.bin").exists());
}

#[test]
fn retire_b_competing_and_repeat_recovery_defer_then_complete_once() {
    let fx = Fx::new("retire-b-compete");
    let live = fx.work();
    let before = fx.snapshot();
    assert!(deferred(&fx.scope.recover()));
    assert_eq!(fx.snapshot(), before);
    drop(live);
    let opened = lookup(&fx.scope).unwrap().unwrap().open(&fx.scope).unwrap();
    let held = opened.unwrap().acquire(&fx.scope).unwrap().unwrap();
    assert!(deferred(&fx.scope.recover()));
    assert!(deferred(&fx.scope.recover()));
    assert_eq!(fx.snapshot(), before);
    let first = Work {
        scope: fx.scope.clone(),
        intent: held,
    };
    assert_eq!(first.finish(), complete(CACHE));
    fx.assert_finished();
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
}

#[test]
fn retire_b_competing_and_repeat_leave_orphan_staging_while_other_operations_progress() {
    let fx = Fx::new("retire-b-staging");
    let private = fx.state.join("retire");
    private_dir(&private);
    fs::write(private.join("op1.staging"), "orphan").unwrap();
    let before = fx.snapshot();
    let detached = fx.scope.select().unwrap().detach();
    assert!(matches!(detached, Err(RetireError::Deferred(_))));
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
    assert_eq!(fx.snapshot(), before);
    fx.cache("b/cache");
    let other = fx.scope_for("b/cache", "op2");
    let retired = other.select().unwrap().detach().unwrap();
    assert_eq!(retired.drain(), complete(CACHE));
    assert_eq!(fs::read(private.join("op1.staging")).unwrap(), b"orphan");
    assert!(fx.output.join("a/cache/sub/a.bin").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn retire_b_state_sync_retry_defers_twice_across_visible_reuse_then_succeeds() {
    use rustix::fs::{Mode, OFlags, openat};
    let fx = Fx::new("retire-b-sync");
    for _attempt in 0..2 {
        let mut selection = fx.scope.select().unwrap();
        let state = &selection.seen.chain.state.0;
        let unsyncable = openat(state, ".", OFlags::PATH | OFlags::CLOEXEC, Mode::empty());
        selection.seen.chain.state.0 = unsyncable.unwrap();
        let failed = selection.detach();
        assert!(
            matches!(failed, Err(RetireError::Deferred(_))),
            "{failed:?}"
        );
        assert!(fx.output.join("a/cache/sub/a.bin").exists() && !fx.slot().exists());
        assert!(fx.state.join("retire").is_dir());
        assert_eq!(fs::read_dir(fx.state.join("retire")).unwrap().count(), 0);
    }
    let retired = fx.scope.select().unwrap().detach().unwrap();
    assert!(!fx.output.join("a/cache").exists());
    assert_eq!(retired.drain(), complete(CACHE));
    fx.assert_finished();
}

#[test]
fn retire_b_interrupt_points_before_and_after_the_move() {
    let fx = Fx::new("retire-b-stop-publish");
    let selection = fx.scope.select().unwrap();
    let (work, slot) = selection.publish().unwrap();
    assert_eq!(work.intent.phase, PREPARED);
    drop((work, slot, selection));
    let before = fx.snapshot();
    assert!(matches!(
        fx.scope.recover(),
        Ok(ref reclaimed) if partial_deferral(reclaimed)
    ));
    assert_eq!(fx.snapshot(), before);
    assert!(fx.output.join("a/cache/sub/a.bin").exists() && fx.slot().is_dir());

    let fx = Fx::new("retire-b-stop-move");
    let selection = fx.scope.select().unwrap();
    let (work, slot) = selection.publish().unwrap();
    let (parent, _, name) = selection.seen.chain.ends("a/cache").unwrap();
    renameat_with(&parent.0, name, &slot.0, "tree", RenameFlags::NOREPLACE).unwrap();
    drop((work, slot, selection));
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();

    let fx = Fx::new("retire-b-stop-detached");
    let work = fx.work();
    assert_eq!(work.intent.phase, DETACHED);
    drop(work);
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();
}

#[test]
fn retire_b_interrupt_points_during_completion_credit_each_byte_once() {
    let stops: [Stop; 5] = [
        ("drained", |_, _| 0, TAG),
        (
            "tag",
            |fx, _| remove(&fx.slot().join("tree/CACHEDIR.TAG"), TAG),
            0,
        ),
        ("tree", |fx, _| remove(&fx.slot().join("tree"), TAG), 0),
        ("complete", |_, work| finish_tree(work), 0),
        (
            "slot",
            |fx, work| finish_tree(work) + remove(&fx.slot(), 0),
            0,
        ),
    ];
    for (name, stop, remaining) in stops {
        let fx = Fx::new(&format!("retire-b-stop-{name}"));
        let mut work = fx.work();
        let mut removed = 0;
        work.drain(&mut removed).unwrap();
        assert_eq!(removed + stop(&fx, &mut work), CACHE - remaining, "{name}");
        drop(work);
        assert_eq!(fx.scope.recover(), Ok(complete(remaining)), "{name}");
        fx.assert_finished();
    }
}

fn remove(path: &Path, credit: u64) -> u64 {
    if path.is_dir() {
        let tag = path.join("CACHEDIR.TAG");
        if tag.exists() {
            fs::remove_file(tag).unwrap();
        }
        fs::remove_dir(path).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
    credit
}

fn finish_tree(work: &mut Work) -> u64 {
    let mut removed = 0;
    work.remove_tree(&mut removed).unwrap();
    removed
}

#[test]
fn retire_b_corrupt_records_defer_without_writes_until_the_record_is_restored() {
    let fx = Fx::new("retire-b-corrupt");
    drop(fx.work());
    let good = fs::read(fx.intent()).unwrap();
    let len = usize::from(u16::from_be_bytes([good[MAGIC], good[MAGIC + 1]]));
    let (header, sum) = frame(SEED, &good[MAGIC + 2..MAGIC + 2 + len]).unwrap();
    let (detached, after) = frame(sum, &[DETACHED]).unwrap();
    let (prepared, _) = frame(after, &[PREPARED]).unwrap();
    let (unknown, _) = frame(sum, &[9]).unwrap();
    let magic = &good[..MAGIC];
    let mut flipped = good.clone();
    flipped[MAGIC + 5] ^= 1;
    let variants = [
        good[..good.len() - 1].to_vec(),
        [good.as_slice(), &[0]].concat(),
        flipped,
        [b"telar.retire.intent/2\n", &good[MAGIC..]].concat(),
        [good.as_slice(), &[0; 9000]].concat(),
        [magic, &header, &detached, &prepared].concat(),
        [magic, &header, &unknown].concat(),
        [magic, &header].concat(),
    ];
    for bytes in variants {
        fs::write(fx.intent(), &bytes).unwrap();
        let before = fx.snapshot();
        assert!(deferred(&fx.scope.recover()), "{bytes:?}");
        assert_eq!(fx.snapshot(), before);
    }
    let wrong = fx.scope_for("a/cache", "op1");
    let wrong = RetireScope {
        target: RetireTarget {
            key: "other".to_owned(),
            ..wrong.target.clone()
        },
        ..wrong
    };
    fs::write(fx.intent(), &good).unwrap();
    assert!(deferred(&wrong.recover()));
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();
}

fn acquired(fx: &Fx) -> Work {
    let opened = lookup(&fx.scope).unwrap().unwrap().open(&fx.scope).unwrap();
    let intent = opened.unwrap().acquire(&fx.scope).unwrap().unwrap();
    Work {
        scope: fx.scope.clone(),
        intent,
    }
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn hook(point: u8, hook: impl FnMut() -> bool + 'static) {
    HOOKS.with(|hooks| hooks.borrow_mut().insert(point, Box::new(hook)));
}

fn not_durable<T>() -> Result<T, RetireError> {
    Err(RetireError::Deferred("the intent record is not durable"))
}

fn recovered_after_a_failed_sync(fx: &Fx, remaining: u64) {
    let before = fx.snapshot();
    hook(RECOVERED, || true);
    let Ok(Reclaimed::Partial {
        removed_bytes: 0,
        error,
    }) = fx.scope.recover()
    else {
        panic!("a failed recovery sync must stop before any removal");
    };
    assert_eq!(Err::<(), _>(error), not_durable());
    assert_eq!(fx.snapshot(), before);
    assert_eq!(fx.scope.recover(), Ok(complete(remaining)));
    fx.assert_finished();
}

fn drained(fx: &Fx) -> (Work, u64) {
    let mut work = fx.work();
    let mut removed = 0;
    work.drain(&mut removed).unwrap();
    (work, removed)
}

#[test]
fn retire_b_interrupt_points_between_each_append_and_its_sync() {
    let stops: [Append; 3] = [
        (
            DETACHED,
            |fx| {
                let detached = fx.scope.select().unwrap().detach().map(drop);
                assert_eq!(detached, not_durable());
                assert!(fx.slot().join("tree/CACHEDIR.TAG").exists());
                0
            },
            CACHE,
        ),
        (
            DRAINED,
            |fx| {
                let (mut work, mut removed) = (fx.work(), 0);
                assert_eq!(work.drain(&mut removed), not_durable());
                assert!(fx.slot().join("tree/CACHEDIR.TAG").exists());
                removed
            },
            TAG,
        ),
        (
            COMPLETE,
            |fx| {
                let (mut work, mut removed) = drained(fx);
                assert_eq!(work.remove_tree(&mut removed), not_durable());
                removed
            },
            0,
        ),
    ];
    for (phase, run, remaining) in stops {
        let fx = Fx::new(&format!("retire-b-stop-append-{phase}"));
        hook(phase, || true);
        assert_eq!(run(&fx), CACHE - remaining);
        let record = fs::read(fx.intent()).unwrap();
        assert_eq!(record[record.len() - 9], phase);
        recovered_after_a_failed_sync(&fx, remaining);
    }
}

#[test]
fn retire_b_interrupt_points_between_the_first_and_abort_records_and_their_syncs() {
    let fx = Fx::new("retire-b-stop-prepared");
    hook(PREPARED, || true);
    let before = fx.snapshot();
    assert_eq!(fx.scope.select().unwrap().detach().map(drop), not_durable());
    assert_eq!(fs::read_dir(fx.state.join("retire")).unwrap().count(), 0);
    assert!(!fx.slot().exists() && fx.output.join("a/cache/sub/a.bin").exists());
    assert_eq!(fx.scope.recover(), Ok(Reclaimed::Absent));
    assert_eq!(fx.snapshot().len(), before.len() + 1);

    let fx = Fx::new("retire-b-stop-abort");
    let (from, to) = (fx.output.join("a/cache"), fx.output.join("a/moved"));
    hook(RECHECKED, move || fs::rename(&from, &to).is_err());
    hook(COMPLETE, || true);
    assert_eq!(fx.scope.select().unwrap().detach().map(drop), not_durable());
    let record = fs::read(fx.intent()).unwrap();
    assert_eq!(record[record.len() - 9], COMPLETE);
    recovered_after_a_failed_sync(&fx, 0);
    assert!(fx.output.join("a/moved/sub/deep/b.bin").exists());
}

#[test]
fn retire_b_substitution_drain_slot_rebound_after_the_recheck_moves_nothing() {
    let fx = Fx::new("retire-b-slot-rebound");
    let (slot, renamed) = (fx.slot(), fx.output.join("renamed-slot"));
    hook(RECHECKED, move || fs::rename(&slot, &renamed).is_err());
    let detached = fx.scope.select().unwrap().detach().map(drop);
    assert!(
        matches!(detached, Err(RetireError::Deferred(_))),
        "{detached:?}"
    );
    assert!(fx.output.join("a/cache/sub/a.bin").exists());
    assert_eq!(
        fs::read_dir(fx.output.join("renamed-slot"))
            .unwrap()
            .count(),
        0
    );
    let before = fx.snapshot();
    assert!(deferred(&fx.scope.recover()));
    assert_eq!(fx.snapshot(), before);
}

#[test]
fn retire_b_substitution_drain_tree_rebound_after_the_census_removes_nothing() {
    let fx = Fx::new("retire-b-tree-rebound");
    let mut work = fx.work();
    let (survey, tree, tag) = census(&fx);
    let aside = fx.output.join("aside");
    fs::rename(fx.slot().join("tree"), &aside).unwrap();
    fx.cache(".telar-retire-op1/tree");
    let before = fx.snapshot();
    let mut removed = 0;
    let lost = work.walk(survey, &tree, tag.ident, &mut removed);
    assert!(matches!(lost, Err(RetireError::Deferred(_))), "{lost:?}");
    assert_eq!((removed, work.intent.phase), (0, DETACHED));
    assert_eq!(fx.snapshot(), before);
    drop((work, tree));
    fs::rename(fx.slot().join("tree"), fx.output.join("other")).unwrap();
    fs::rename(&aside, fx.slot().join("tree")).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();
}

#[test]
fn retire_b_substitution_drain_descendant_or_tag_moved_before_an_unlink_is_kept() {
    let fx = Fx::new("retire-b-descendant-out");
    let live = fx.work();
    let (sub, aside) = (fx.slot().join("tree/sub"), fx.output.join("sub-aside"));
    hook(UNLINKING, move || fs::rename(&sub, &aside).is_err());
    assert!(partial_deferral(&live.finish()));
    assert_eq!(
        fs::read(fx.output.join("sub-aside/a.bin")).unwrap(),
        [1_u8; 20]
    );
    assert_eq!(
        fs::read(fx.output.join("sub-aside/deep/b.bin")).unwrap(),
        [2_u8; 7]
    );
    fs::rename(fx.output.join("sub-aside"), fx.slot().join("tree/sub")).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();

    let fx = Fx::new("retire-b-tag-rebound");
    let live = fx.work();
    let (named, aside) = (
        fx.slot().join("tree/CACHEDIR.TAG"),
        fx.output.join("tag-aside"),
    );
    let (from, to) = (named.clone(), aside.clone());
    hook(UNLINKING, move || {
        fs::rename(&from, &to).unwrap();
        fs::write(&from, SIGNATURE).is_err()
    });
    assert!(partial_deferral(&live.finish()));
    assert!(fx.slot().join("tree/sub/deep/b.bin").exists());
    fs::rename(&aside, &named).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();
}

#[test]
fn retire_b_corrupt_records_defer_when_the_private_state_is_opened_to_others() {
    for opened in ["state", "slot"] {
        let fx = Fx::new(&format!("retire-b-open-{opened}"));
        let live = fx.work();
        let dir = if opened == "slot" {
            fx.slot()
        } else {
            fx.state.join("retire")
        };
        set_mode(&dir, 0o755);
        let before = fx.snapshot();
        assert!(partial_deferral(&live.finish()), "{opened}");
        assert!(deferred(&fx.scope.recover()), "{opened}");
        assert_eq!(fx.snapshot(), before);
        set_mode(&dir, 0o700);
        assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
        fx.assert_finished();
    }
}

#[test]
fn retire_b_corrupt_records_stay_unchanged_while_the_tag_is_unreadable() {
    let fx = Fx::new("retire-b-tag-read");
    let live = fx.work();
    let tag = fx.slot().join("tree/CACHEDIR.TAG");
    set_mode(&tag, 0o000);
    let record = fs::read(fx.intent()).unwrap();
    let Reclaimed::Partial {
        removed_bytes: 0,
        error: RetireError::Rejected(_),
    } = live.finish()
    else {
        panic!("an unreadable tag is an observation failure, not a conflict");
    };
    assert_eq!(fs::read(fx.intent()).unwrap(), record);
    set_mode(&tag, 0o600);
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();
}

#[test]
fn retire_b_interrupt_points_rewritten_tag_at_drained_is_kept_until_restored() {
    let fx = Fx::new("retire-b-stop-tag");
    let mut work = fx.work();
    let mut removed = 0;
    work.drain(&mut removed).unwrap();
    assert_eq!(work.intent.phase, DRAINED);
    drop(work);
    let tag = fx.slot().join("tree/CACHEDIR.TAG");
    fs::write(&tag, "invalid").unwrap();
    let before = fx.snapshot();
    let Ok(Reclaimed::Partial {
        removed_bytes: 0,
        error: RetireError::Rejected(_),
    }) = fx.scope.recover()
    else {
        panic!("a rewritten tag must not be credited or removed");
    };
    assert_eq!(fx.snapshot(), before);
    fs::write(&tag, SIGNATURE).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(TAG)));
    fx.assert_finished();
}

fn census(fx: &Fx) -> Surveyed {
    let slot = OwnedFd::from(fs::File::open(fx.slot()).unwrap());
    let mount = Node::of(&slot).unwrap().mount;
    let tree = open_dir(&slot, "tree".as_ref(), mount).unwrap().unwrap();
    let (_, tag) = open_tag(&tree.0, mount).unwrap();
    (Census::take(&tree.0, tree.1, tag).unwrap(), tree, tag)
}

#[test]
fn retire_b_substitution_drain_after_the_census_stops_before_the_next_unlink() {
    let fx = Fx::new("retire-b-census-change");
    let mut work = fx.work();
    let (survey, tree, tag) = census(&fx);
    let child = fx.slot().join("tree/sub/deep/b.bin");
    fs::rename(&child, fx.output.join("b-aside")).unwrap();
    fs::write(&child, [9_u8; 7]).unwrap();
    let mut removed = 0;
    let stopped = work.walk(survey, &tree, tag.ident, &mut removed);
    assert!(
        matches!(stopped, Err(RetireError::Conflict(_))),
        "{stopped:?}"
    );
    assert_eq!((removed, work.intent.phase), (20, DETACHED));
    assert_eq!(fs::read(&child).unwrap(), [9_u8; 7]);
    assert_eq!(fs::read(fx.output.join("b-aside")).unwrap(), [2_u8; 7]);
    let (survey, tree, tag) = census(&fx);
    let aside = substitute(&fx, COPY);
    let before = fx.snapshot();
    let mut more = 0;
    let lost = work.walk(survey, &tree, tag.ident, &mut more);
    assert!(matches!(lost, Err(RetireError::Deferred(_))), "{lost:?}");
    assert_eq!((more, fx.snapshot()), (0, before));
    fs::rename(aside, fx.intent()).unwrap();
    drop((work, tree));
    assert_eq!(fx.scope.recover(), Ok(complete(7 + TAG)));
    fx.assert_finished();
}

fn last_phase(fx: &Fx) -> u8 {
    let record = fs::read(fx.intent()).unwrap();
    record.iter().rev().nth(8).copied().unwrap()
}

fn moved_prepared(fx: &Fx) {
    let selection = fx.scope.select().unwrap();
    let (work, slot) = selection.publish().unwrap();
    let (parent, _, name) = selection.seen.chain.ends("a/cache").unwrap();
    renameat_with(&parent.0, name, &slot.0, "tree", RenameFlags::NOREPLACE).unwrap();
    drop((work, slot, selection));
}

#[test]
fn retire_b_substitution_drain_publication_never_moves_a_rebound_staging_name() {
    for point in [PREPARED, PUBLISHING] {
        let fx = Fx::new(&format!("retire-b-staging-rebound-{point}"));
        let private = fx.state.join("retire");
        let (staging, aside) = (private.join("op1.staging"), private.join("op1.aside"));
        hook(point, move || {
            fs::rename(&staging, &aside).unwrap();
            fs::write(&staging, "unrelated").is_err()
        });
        if point == PREPARED {
            hook(PUBLISHING, || {
                panic!("a rebound staging name reached publication")
            });
        }
        assert!(fx.scope.select().unwrap().detach().is_err());
        assert_eq!(fs::read(private.join("op1.staging")).unwrap(), b"unrelated");
        assert!(!fx.intent().exists() && !fx.slot().exists(), "{point}");
        assert!(fx.output.join("a/cache/sub/a.bin").exists());
    }
}

#[test]
fn retire_b_substitution_drain_detach_moves_only_the_selected_source() {
    let changes: [Change; 2] = [
        |out| fs::rename(out.join("a"), out.join("aside")).unwrap(),
        |out| {
            fs::rename(out.join("a/cache"), out.join("a/old")).unwrap();
            fs::create_dir(out.join("a/cache")).unwrap();
            fs::write(out.join("a/cache/CACHEDIR.TAG"), SIGNATURE).unwrap();
        },
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let fx = Fx::new(&format!("retire-b-source-{index}"));
        let out = fx.output.to_path_buf();
        hook(RECHECKED, move || {
            change(&out);
            false
        });
        let detached = fx.scope.select().unwrap().detach().map(drop);
        assert!(
            matches!(detached, Err(RetireError::Deferred(_))),
            "{detached:?}"
        );
        assert!(!fx.slot().exists());
        assert_eq!(fs::read_dir(fx.state.join("retire")).unwrap().count(), 0);
        let kept = ["aside/cache/sub/a.bin", "a/old/sub/a.bin"][index];
        assert!(fx.output.join(kept).exists(), "{kept}");
    }
}

#[test]
fn retire_b_interrupt_points_detached_needs_the_recorded_tree() {
    let fx = Fx::new("retire-b-evidence-tree");
    let (tree, aside) = (fx.slot().join("tree"), fx.output.join("tree-aside"));
    hook(ADVANCING, move || fs::rename(&tree, &aside).is_err());
    let detached = fx.scope.select().unwrap().detach().map(drop);
    assert!(
        matches!(detached, Err(RetireError::Deferred(_))),
        "{detached:?}"
    );
    assert_eq!(last_phase(&fx), PREPARED);
    fs::rename(fx.output.join("tree-aside"), fx.slot().join("tree")).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();

    let fx = Fx::new("retire-b-evidence-other-tree");
    let (slot, aside) = (fx.slot(), fx.output.join("tree-aside"));
    hook(ADVANCING, move || {
        fs::rename(slot.join("tree"), &aside).unwrap();
        fs::create_dir(slot.join("tree")).unwrap();
        fs::rename(aside.join("CACHEDIR.TAG"), slot.join("tree/CACHEDIR.TAG")).is_err()
    });
    let detached = fx.scope.select().unwrap().detach().map(drop);
    assert!(
        matches!(detached, Err(RetireError::Deferred(_))),
        "{detached:?}"
    );
    assert_eq!(last_phase(&fx), PREPARED);
    assert!(fx.output.join("tree-aside/sub/a.bin").exists());
}

#[test]
fn retire_b_interrupt_points_detached_needs_its_tag_and_an_abort_an_empty_slot() {
    let fx = Fx::new("retire-b-evidence-tag");
    moved_prepared(&fx);
    let (tag, aside) = (
        fx.slot().join("tree/CACHEDIR.TAG"),
        fx.output.join("tag-aside"),
    );
    let (from, to) = (tag.clone(), aside.clone());
    hook(ADVANCING, move || fs::rename(&from, &to).is_err());
    let recovered = fx.scope.recover();
    assert!(
        matches!(
            recovered,
            Ok(Reclaimed::Partial {
                removed_bytes: 0,
                ..
            })
        ),
        "{recovered:?}"
    );
    assert_eq!(last_phase(&fx), PREPARED);
    fs::rename(&aside, &tag).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();

    let fx = Fx::new("retire-b-evidence-abort");
    let entry = fx.slot().join("unrelated");
    hook(RECHECKED, move || fs::write(&entry, "kept").is_err());
    let detached = fx.scope.select().unwrap().detach().map(drop);
    assert!(
        matches!(detached, Err(RetireError::Deferred(_))),
        "{detached:?}"
    );
    assert_eq!(last_phase(&fx), PREPARED);
    assert_eq!(fs::read(fx.slot().join("unrelated")).unwrap(), b"kept");
    assert!(fx.output.join("a/cache/sub/a.bin").exists());
}

#[test]
fn retire_b_substitution_drain_changed_tag_or_entry_before_its_unlink_is_kept() {
    let fx = Fx::new("retire-b-tag-in-place");
    let live = fx.work();
    let tag = fx.slot().join("tree/CACHEDIR.TAG");
    let rewritten = tag.clone();
    hook(UNLINKING, move || fs::write(&rewritten, "invalid").is_err());
    let finished = live.finish();
    assert!(
        matches!(
            finished,
            Reclaimed::Partial {
                removed_bytes: 0,
                ..
            }
        ),
        "{finished:?}"
    );
    assert!(fx.slot().join("tree/sub/a.bin").exists());
    fs::write(&tag, SIGNATURE).unwrap();
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE)));
    fx.assert_finished();

    let fx = Fx::new("retire-b-grown-entry");
    let live = fx.work();
    let tree = fx.slot().join("tree");
    let grown = tree.clone();
    hook(UNLINKING, move || {
        for file in ["sub/a.bin", "sub/deep/b.bin"] {
            let mut bytes = fs::read(grown.join(file)).unwrap();
            bytes.extend([3_u8; 41]);
            fs::write(grown.join(file), bytes).unwrap();
        }
        false
    });
    let Reclaimed::Partial {
        removed_bytes: 0,
        error: RetireError::Conflict(_),
    } = live.finish()
    else {
        panic!("a grown entry must be kept and not credited");
    };
    assert_eq!(fs::read(tree.join("sub/a.bin")).unwrap().len(), 61);
    assert_eq!(fx.scope.recover(), Ok(complete(CACHE + 82)));
    fx.assert_finished();
}
