use super::super::drain::Work;
use super::super::intent::{DETACHED, PREPARED, frame, lookup};
use super::super::{FilesPower, Reclaimed, RetireError, RetireScope, RetireTarget};
use crate::process::ProcessPower;
use rustix::fs::{RenameFlags, renameat_with};
use std::fs;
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
    let opened = lookup(&fx.scope).unwrap().unwrap().open(&fx.scope).unwrap();
    let intent = opened.unwrap().acquire(&fx.scope).unwrap().unwrap();
    let aside = substitute(&fx, COPY);
    let before = fx.snapshot();
    let work = Work {
        scope: fx.scope.clone(),
        intent,
    };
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
