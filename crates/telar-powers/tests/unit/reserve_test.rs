use super::super::census::Ident;
use super::codec::{Dec, Enc};
use super::state::{PathRow, State, fold};
use super::store::{STOP, begin};
use super::{
    Anchor, Attempt, Binding, Creation, Enrollment, Outcome, Pending, Reservations, Reserve,
    ReservedPath,
};
use crate::files::{FilesPower, RetireError};
use core::fmt::Debug;
use std::fs::{self, OpenOptions, Permissions, TryLockError};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use telar_core::protocol::sha256_bytes_hex;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::{Scratch, scratch};

type Change = (&'static str, fn(&Path));
type Listing = Vec<(String, u64, u32, Vec<u8>)>;

fn power(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

fn enrolled(name: &str) -> (Scratch, Reservations, Creation, Anchor) {
    let state = scratch(name).unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let creation = fresh.creation().clone();
    let (owner, anchor) = Reservations::enroll(
        &p,
        "inst",
        Enrollment::start(fresh, |bytes| Ok(bytes.to_vec())),
    )
    .unwrap();
    (state, owner, creation, anchor)
}

fn dir(state: &Path) -> PathBuf {
    state.join("reserve")
}

fn listing(state: &Path) -> Listing {
    let mut rows: Listing = fs::read_dir(dir(state))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            let bytes = fs::read(entry.path()).unwrap_or_default();
            let name = entry.file_name().into_string().unwrap();
            (name, meta.ino(), meta.mode(), bytes)
        })
        .collect();
    rows.sort();
    rows
}

fn row(relative: &str) -> PathRow {
    let tag = relative
        .bytes()
        .fold(7_u64, |h, b| h.wrapping_mul(257).wrapping_add(u64::from(b)));
    PathRow {
        root: "/out".to_owned(),
        relative: relative.to_owned(),
        root_id: Ident(1, 2),
        mount: 3,
        lock: Ident(1, tag),
        token: vec![7; 32],
        generation: 0,
        chain: vec![Ident(2, tag)],
    }
}

fn reserved(relative: &str) -> ReservedPath {
    ReservedPath {
        root: "/out".to_owned(),
        relative: relative.to_owned(),
        generation: 0,
    }
}

fn binding(attempt: &str, relative: &str) -> Binding {
    Binding {
        attempt: attempt.to_owned(),
        grant: "g".to_owned(),
        path: reserved(relative),
        key: "k".to_owned(),
        seat: "s-1".to_owned(),
        purpose: "launch".to_owned(),
        evidence: String::new(),
    }
}

fn sample() -> State {
    State {
        paths: vec![row("a"), row("bb"), row("c")],
        uses: vec![binding("t1", "a")],
        pending: vec![Pending {
            operation: "op1".to_owned(),
            grant: "g".to_owned(),
            paths: vec![reserved("bb")],
        }],
    }
}

fn commit(owner: &Reservations, state: State) -> Result<(), RetireError> {
    let mut txn = begin(owner)?;
    txn.state = state;
    txn.commit(&owner.anchor)
}

fn observed(state: &Path, creation: &Creation, anchor: &Anchor) -> (u64, State) {
    let seen = Reservations::reopen(&power(state), "inst", creation, anchor)
        .unwrap()
        .observe()
        .unwrap();
    (seen.revision(), seen.state)
}

fn refused(state: &Path, creation: &Creation, anchor: &Anchor) -> RetireError {
    Reservations::reopen(&power(state), "inst", creation, anchor).unwrap_err()
}

#[test]
fn enrollment_creates_only_private_coordination_files_and_reopens_from_its_anchor() {
    let (state, owner, creation, anchor) = enrolled("reserve-enroll");
    let names: Vec<_> = listing(&state).into_iter().map(|r| (r.0, r.2)).collect();
    let file = 0o100_600;
    let expected = [("control", file), ("slot-0", file), ("slot-1", file)];
    assert_eq!(names, expected.map(|(n, m)| (n.to_owned(), m)));
    assert_eq!(fs::metadata(dir(&state)).unwrap().mode() & 0o7777, 0o700);
    let seen = owner.observe().unwrap();
    assert_eq!(
        (seen.revision(), seen.uses(), seen.pending()),
        (1, &[][..], &[][..])
    );
    let carried = Anchor::from_bytes(&anchor.to_bytes()).unwrap();
    assert_eq!(carried, anchor);
    let carried_creation = Creation::from_bytes(&creation.to_bytes()).unwrap();
    assert_eq!(carried_creation, creation);
    assert_eq!(
        observed(&state, &carried_creation, &carried),
        (1, State::default())
    );
}

#[test]
fn a_second_enrollment_is_refused_and_changes_nothing() {
    let (state, _owner, _creation, _anchor) = enrolled("reserve-twice");
    let before = listing(&state);
    let again = Reservations::prepare(&power(&state), "inst").unwrap_err();
    assert!(matches!(again, RetireError::Rejected(_)), "{again:?}");
    assert_eq!(listing(&state), before);
}

#[test]
fn a_committed_snapshot_is_what_a_fresh_reopen_reads() {
    let (state, owner, creation, anchor) = enrolled("reserve-commit");
    commit(&owner, sample()).unwrap();
    assert_eq!(observed(&state, &creation, &anchor), (2, sample()));
    let seen = owner.observe().unwrap();
    assert_eq!(seen.uses(), &[binding("t1", "a")]);
    assert_eq!(seen.pending()[0].paths, vec![reserved("bb")]);
}

#[test]
fn a_stop_before_the_control_record_keeps_the_prior_snapshot() {
    for point in ["slot-written", "slot-synced"] {
        let (state, owner, creation, anchor) = enrolled(&format!("reserve-stop-{point}"));
        STOP.set(point);
        let stopped = commit(&owner, sample());
        STOP.set("");
        assert_eq!(stopped, Err(RetireError::Io(point.to_owned())));
        assert_eq!(observed(&state, &creation, &anchor), (1, State::default()));
        commit(&owner, sample()).unwrap();
        assert_eq!(observed(&state, &creation, &anchor), (2, sample()));
    }
}

#[test]
fn a_stop_after_the_control_record_reads_the_whole_successor() {
    let (state, owner, creation, anchor) = enrolled("reserve-stop-control");
    STOP.set("control-written");
    let stopped = commit(&owner, sample());
    STOP.set("");
    assert_eq!(stopped, Err(RetireError::Io("control-written".to_owned())));
    assert_eq!(observed(&state, &creation, &anchor), (2, sample()));
}

#[test]
fn an_open_transaction_defers_another() {
    let (_state, owner, _creation, _anchor) = enrolled("reserve-busy");
    let held = begin(&owner).unwrap();
    let busy = owner.observe().unwrap_err();
    assert!(matches!(busy, RetireError::Deferred(_)), "{busy:?}");
    drop(held);
    assert!(owner.observe().is_ok());
}

#[test]
fn an_inconsistent_state_is_never_committed() {
    let (state, owner, creation, anchor) = enrolled("reserve-inconsistent");
    let before = listing(&state);
    let mut dangling = sample();
    dangling.uses.push(binding("t2", "missing"));
    let mut shared = sample();
    shared.uses.push(binding("t2", "bb"));
    let mut alias = sample();
    alias.paths.push(row("A"));
    let mut unsorted = sample();
    unsorted.uses.insert(0, binding("t9", "a"));
    let mut old_generation = sample();
    old_generation.uses[0].path.generation = 1;
    let mut split = sample();
    split.uses.push(Binding {
        seat: "s-2".to_owned(),
        ..binding("t1", "c")
    });
    for bad in [dangling, shared, alias, unsorted, old_generation, split] {
        let refused = commit(&owner, bad).unwrap_err();
        assert!(matches!(refused, RetireError::Rejected(_)), "{refused:?}");
    }
    assert_eq!(listing(&state), before);
    assert_eq!(observed(&state, &creation, &anchor), (1, State::default()));
}

fn tamper(name: &str, change: impl Fn(&Path)) -> RetireError {
    let (state, owner, creation, anchor) = enrolled(&format!("reserve-tamper-{name}"));
    commit(&owner, sample()).unwrap();
    change(&dir(&state));
    refused(&state, &creation, &anchor)
}

fn rewrite(path: &Path, change: impl Fn(&mut Vec<u8>)) {
    let mut bytes = fs::read(path).unwrap();
    change(&mut bytes);
    fs::write(path, bytes).unwrap();
}

fn torn_slot(d: &Path) {
    rewrite(&d.join("slot-1"), |b| b[40] ^= 1);
}

fn torn_control(d: &Path) {
    rewrite(&d.join("control"), |b| b.truncate(50));
}

fn stale_slot(d: &Path) {
    fs::copy(d.join("slot-0"), d.join("slot-1")).unwrap();
}

fn replaced_slot(d: &Path) {
    fs::copy(d.join("slot-0"), d.join("copy")).unwrap();
    fs::rename(d.join("copy"), d.join("slot-0")).unwrap();
}

fn linked_control(d: &Path) {
    fs::hard_link(d.join("control"), d.join("alias")).unwrap();
}

fn open_control(d: &Path) {
    fs::set_permissions(d.join("control"), Permissions::from_mode(0o644)).unwrap();
}

fn open_dir(d: &Path) {
    fs::set_permissions(d, Permissions::from_mode(0o755)).unwrap();
}

fn symlinked_control(d: &Path) {
    fs::rename(d.join("control"), d.join("real")).unwrap();
    symlink(d.join("real"), d.join("control")).unwrap();
}

fn missing_slot(d: &Path) {
    fs::remove_file(d.join("slot-0")).unwrap();
}

fn oversized_slot(d: &Path) {
    let slot = OpenOptions::new().write(true).open(d.join("slot-1"));
    slot.unwrap().set_len(5 << 20).unwrap();
}

#[test]
fn reopen_fails_closed_on_torn_stale_or_replaced_state() {
    let cases: [Change; 10] = [
        ("torn-slot", torn_slot),
        ("torn-control", torn_control),
        ("stale-slot", stale_slot),
        ("replaced-slot", replaced_slot),
        ("linked-control", linked_control),
        ("open-control", open_control),
        ("open-dir", open_dir),
        ("symlinked-control", symlinked_control),
        ("missing-slot", missing_slot),
        ("oversized-slot", oversized_slot),
    ];
    for (name, change) in cases {
        let err = tamper(name, change);
        assert!(matches!(err, RetireError::Rejected(_)), "{name}: {err:?}");
    }
}

#[test]
fn a_missing_state_directory_is_refused_and_never_recreated() {
    let (state, _owner, creation, anchor) = enrolled("reserve-missing");
    fs::rename(dir(&state), state.join("moved")).unwrap();
    assert!(matches!(
        refused(&state, &creation, &anchor),
        RetireError::Rejected(_)
    ));
    assert!(!dir(&state).exists());
    fs::rename(state.join("moved"), dir(&state)).unwrap();
    assert_eq!(observed(&state, &creation, &anchor), (1, State::default()));
}

#[test]
fn another_enrollments_records_never_read_as_this_one() {
    let (state, _owner, creation, anchor) = enrolled("reserve-copied-a");
    let (other, other_owner, _, _) = enrolled("reserve-copied-b");
    commit(&other_owner, sample()).unwrap();
    for name in ["control", "slot-0", "slot-1"] {
        let bytes = fs::read(dir(&other).join(name)).unwrap();
        rewrite(&dir(&state).join(name), |b| b.clone_from(&bytes));
    }
    assert!(matches!(
        refused(&state, &creation, &anchor),
        RetireError::Rejected(_)
    ));
    let wrong_root = Reservations::reopen(&power(&other), "inst", &creation, &anchor).unwrap_err();
    assert!(
        matches!(wrong_root, RetireError::Conflict(_)),
        "{wrong_root:?}"
    );
}

#[test]
fn records_are_bounded_digested_and_exact() {
    let mut big = Enc::new("m");
    big.num(u64::MAX);
    let big = big.seal();
    let mut dec = Dec::open(&big, "m").unwrap();
    assert!(matches!(dec.bytes(16), Err(RetireError::Rejected(_))));
    let mut trailing = Enc::new("m");
    trailing.num(1).num(2);
    let trailing = trailing.seal();
    let mut dec = Dec::open(&trailing, "m").unwrap();
    assert_eq!(dec.num().unwrap(), 1);
    assert!(matches!(dec.end(), Err(RetireError::Rejected(_))));
    let mut sealed = Enc::new("m").seal();
    sealed[0] ^= 1;
    assert!(matches!(
        Dec::open(&sealed, "m"),
        Err(RetireError::Rejected(_))
    ));
    assert!(matches!(
        Dec::open(b"short", "m"),
        Err(RetireError::Rejected(_))
    ));
    let (_state, _owner, _creation, anchor) = enrolled("reserve-anchor-bytes");
    let mut bytes = anchor.to_bytes();
    bytes[3] ^= 1;
    assert!(matches!(
        Anchor::from_bytes(&bytes),
        Err(RetireError::Rejected(_))
    ));
}

fn out_set(out: &Path, paths: &[&str]) -> Vec<Reserve> {
    let item = |relative: &&str| Reserve {
        out: power(out),
        key: "k".to_owned(),
        relative: (*relative).to_owned(),
    };
    paths.iter().map(item).collect()
}

fn attempt(id: &str) -> Attempt {
    Attempt {
        seat: "s-1".to_owned(),
        purpose: "hold".to_owned(),
        id: id.to_owned(),
    }
}

fn stopped<T: Debug>(point: &'static str, run: impl FnOnce() -> Result<T, RetireError>) {
    STOP.set(point);
    let result = run();
    STOP.set("");
    assert_eq!(result.unwrap_err(), RetireError::Io(point.to_owned()));
}

fn lock_inodes(state: &Path) -> Vec<u64> {
    let locks = listing(state)
        .into_iter()
        .filter(|r| r.0.starts_with("path-"));
    locks.map(|r| r.1).collect()
}

#[test]
fn an_enrollment_stopped_after_its_lock_file_adopts_that_inode_on_retry() {
    let (state, owner, creation, anchor) = enrolled("reserve-stop-lock");
    let out = scratch("reserve-stop-lock-out").unwrap();
    stopped("lock-created", || owner.extend(&out_set(&out, &["a"])));
    let orphan = lock_inodes(&state);
    assert_eq!(
        (orphan.len(), observed(&state, &creation, &anchor).1),
        (1, State::default())
    );
    owner.extend(&out_set(&out, &["a"])).unwrap();
    assert_eq!(lock_inodes(&state), orphan);
    assert_eq!(
        observed(&state, &creation, &anchor).1.paths[0].lock.1,
        orphan[0]
    );
}

#[test]
fn a_use_stopped_before_its_record_grants_nothing_and_releases_its_locks() {
    let (state, owner, creation, anchor) = enrolled("reserve-stop-use");
    let out = scratch("reserve-stop-use-out").unwrap();
    for leaf in ["a", "b"] {
        fs::create_dir(out.join(leaf)).unwrap();
    }
    owner.extend(&out_set(&out, &["a", "b"])).unwrap();
    let (revision, before) = observed(&state, &creation, &anchor);
    for point in ["slot-written", "slot-synced"] {
        stopped(point, || {
            owner.try_use(&out_set(&out, &["a", "b"]), &attempt("t1"))
        });
        assert_eq!(
            observed(&state, &creation, &anchor),
            (revision, before.clone())
        );
    }
    let handoff = owner
        .try_handoff(&out_set(&out, &["a", "b"]), "op1")
        .unwrap();
    let seen = owner.observe().unwrap();
    stopped("slot-synced", || {
        handoff.resolve(&seen, Outcome::Transferred)
    });
    let pending = owner.observe().unwrap();
    assert_eq!(pending.pending().len(), 1);
    assert_eq!(pending.state.paths[0].generation, 0);
    owner
        .resolve(&pending, "op1", Outcome::Transferred)
        .unwrap();
    let after = owner.observe().unwrap();
    assert_eq!(
        (after.pending(), after.state.paths[1].generation),
        (&[][..], 1)
    );
}

#[test]
fn a_clear_stopped_before_its_record_keeps_the_binding() {
    let (state, owner, creation, anchor) = enrolled("reserve-stop-clear");
    let out = scratch("reserve-stop-clear-out").unwrap();
    owner.extend(&out_set(&out, &["a"])).unwrap();
    drop(
        owner
            .try_use(&out_set(&out, &["a"]), &attempt("t1"))
            .unwrap(),
    );
    let seen = owner.observe().unwrap();
    stopped("slot-synced", || owner.clear(&seen, "t1"));
    assert_eq!(observed(&state, &creation, &anchor).1.uses.len(), 1);
    owner.clear(&seen, "t1").unwrap();
    assert_eq!(observed(&state, &creation, &anchor).1.uses, []);
}

fn bounds_cases() -> Vec<(&'static str, State)> {
    let named = |n: usize| (0..n).map(|i| row(&format!("p{i:03}"))).collect::<Vec<_>>();
    let paths = State {
        paths: named(257),
        ..State::default()
    };
    let mut uses = sample();
    uses.uses = (0..4097)
        .map(|i| binding(&format!("t{i:05}"), "a"))
        .collect();
    let pending = State {
        paths: named(65),
        uses: Vec::new(),
        pending: (0..65)
            .map(|i| Pending {
                operation: format!("op{i:03}"),
                grant: "g".to_owned(),
                paths: vec![ReservedPath {
                    relative: format!("p{i:03}"),
                    ..reserved("a")
                }],
            })
            .collect(),
    };
    let mut chain = sample();
    chain.paths[0].chain = vec![Ident(1, 9); 513];
    let mut token = sample();
    token.paths[0].token.pop();
    let mut bytes = sample();
    bytes.uses = (0..1100)
        .map(|i| Binding {
            key: "k".repeat(4096),
            ..binding(&format!("t{i:05}"), "a")
        })
        .collect();
    vec![
        ("paths", paths),
        ("uses", uses),
        ("pending", pending),
        ("chain", chain),
        ("token", token),
        ("bytes", bytes),
    ]
}

#[test]
fn a_state_past_any_bound_is_never_published() {
    let (state, owner, creation, anchor) = enrolled("reserve-bounds");
    commit(&owner, sample()).unwrap();
    let before = listing(&state);
    for (name, bad) in bounds_cases() {
        let refused = commit(&owner, bad).unwrap_err();
        assert!(
            matches!(refused, RetireError::Rejected(_)),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(listing(&state), before);
    assert_eq!(observed(&state, &creation, &anchor), (2, sample()));
}

fn lock_path(state: &Path, out: &Path, relative: &str) -> PathBuf {
    let (root, relative) = fold(out.to_str().unwrap(), relative);
    let name = sha256_bytes_hex(format!("{root}\0{relative}").as_bytes());
    dir(state).join(format!("path-{name}"))
}

fn private(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn an_empty_guard_is_inert_and_a_stale_guard_cannot_touch_a_reused_attempt() {
    let (state, owner, creation, anchor) = enrolled("reserve-inert");
    let out = scratch("reserve-inert-out").unwrap();
    for leaf in ["a", "b"] {
        fs::create_dir(out.join(leaf)).unwrap();
    }
    owner.extend(&out_set(&out, &["a", "b"])).unwrap();
    let empty_use = owner.try_use(&[], &attempt("t1")).unwrap();
    let empty_handoff = owner.try_handoff(&[], "op1").unwrap();
    let old_guard = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap();
    let handoff = owner.try_handoff(&out_set(&out, &["b"]), "op1").unwrap();
    let before = observed(&state, &creation, &anchor);
    let seen = owner.observe().unwrap();
    empty_use.associate("forged").unwrap();
    empty_use.finish(&seen).unwrap();
    empty_handoff.resolve(&seen, Outcome::Transferred).unwrap();
    assert_eq!(observed(&state, &creation, &anchor), before);
    owner.clear(&seen, "t1").unwrap();
    let fresh = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap();
    let later = owner.observe().unwrap();
    let forged = old_guard.associate("forged").unwrap_err();
    let refused = [forged, old_guard.finish(&later).unwrap_err()];
    assert!(
        refused
            .iter()
            .all(|e| matches!(e, RetireError::Conflict(_))),
        "{refused:?}"
    );
    assert_eq!(observed(&state, &creation, &anchor).1, later.state);
    fresh.associate("ok").unwrap();
    handoff
        .resolve(&owner.observe().unwrap(), Outcome::Aborted)
        .unwrap();
    assert_eq!(owner.observe().unwrap().uses()[0].evidence, "ok");
}

#[test]
fn a_leaf_created_under_a_use_is_recorded_and_its_replacement_refused() {
    let (_state, owner, _creation, _anchor) = enrolled("reserve-leaf");
    let out = scratch("reserve-leaf-out").unwrap();
    owner.extend(&out_set(&out, &["a", "b"])).unwrap();
    let finished = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap();
    let live = owner
        .try_use(&out_set(&out, &["b"]), &attempt("t2"))
        .unwrap();
    for leaf in ["a", "b"] {
        fs::create_dir(out.join(leaf)).unwrap();
    }
    finished.finish(&owner.observe().unwrap()).unwrap();
    live.associate("ev").unwrap();
    assert!(matches!(
        owner.try_handoff(&out_set(&out, &["a"]), "op-wait"),
        Err(RetireError::Deferred(_))
    ));
    live.finish(&owner.observe().unwrap()).unwrap();
    let held = owner
        .try_use(&out_set(&out, &["b"]), &attempt("t2-est"))
        .unwrap();
    for leaf in ["a", "b"] {
        fs::rename(out.join(leaf), out.join(format!("{leaf}-old"))).unwrap();
        fs::create_dir(out.join(leaf)).unwrap();
        let again = owner.try_use(&out_set(&out, &[leaf]), &attempt("t3"));
        assert!(
            matches!(again, Err(RetireError::Conflict(_))),
            "{leaf}: {again:?}"
        );
    }
    let refused = held.finish(&owner.observe().unwrap()).unwrap_err();
    assert!(matches!(refused, RetireError::Conflict(_)), "{refused:?}");
}

#[test]
fn a_lock_file_must_carry_its_own_record() {
    let (state, owner, creation, anchor) = enrolled("reserve-lock-record");
    let out = scratch("reserve-lock-record-out").unwrap();
    private(&lock_path(&state, &out, "a"), b"");
    private(&lock_path(&state, &out, "b"), b"garbage");
    let orphans = lock_inodes(&state);
    owner.extend(&out_set(&out, &["a", "b"])).unwrap();
    assert_eq!(lock_inodes(&state), orphans);
    let before = observed(&state, &creation, &anchor);
    let lock = lock_path(&state, &out, "a");
    let record = fs::read(&lock).unwrap();
    assert!(record.len() > 64);
    fs::write(&lock, b"garbage").unwrap();
    let malformed = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap_err();
    let held = fs::File::open(&lock).unwrap();
    fs::remove_file(&lock).unwrap();
    private(&lock, &record);
    let replaced = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap_err();
    let refused = [malformed, replaced];
    assert!(
        refused
            .iter()
            .all(|e| matches!(e, RetireError::Rejected(_))),
        "{refused:?}"
    );
    assert_eq!(observed(&state, &creation, &anchor), before);
    drop(held);
}

#[test]
fn an_enrollment_stopped_before_its_lock_record_is_durable_retries_on_the_same_inode() {
    for point in ["lock-emptied", "lock-written"] {
        let (state, owner, creation, anchor) = enrolled(&format!("reserve-{point}"));
        let out = scratch(&format!("reserve-{point}-out")).unwrap();
        stopped(point, || owner.extend(&out_set(&out, &["a"])));
        let orphan = lock_inodes(&state);
        stopped(point, || owner.extend(&out_set(&out, &["a"])));
        assert_eq!(
            observed(&state, &creation, &anchor),
            (1, State::default()),
            "{point}"
        );
        assert_eq!(lock_inodes(&state), orphan, "{point}");
        owner.extend(&out_set(&out, &["a"])).unwrap();
        let (revision, enrolled) = observed(&state, &creation, &anchor);
        assert_eq!(
            (revision, enrolled.paths[0].lock.1),
            (2, orphan[0]),
            "{point}"
        );
        drop(
            owner
                .try_use(&out_set(&out, &["a"]), &attempt("t1"))
                .unwrap(),
        );
    }
}

#[test]
fn a_short_lock_record_left_by_an_interrupted_enrollment_is_rewritten() {
    let (state, owner, creation, anchor) = enrolled("reserve-short-lock");
    let out = scratch("reserve-short-lock-out").unwrap();
    stopped("lock-created", || owner.extend(&out_set(&out, &["a"])));
    let lock = lock_path(&state, &out, "a");
    let full = fs::read(&lock).unwrap();
    let file = OpenOptions::new().write(true).open(&lock).unwrap();
    file.set_len(u64::try_from(full.len() / 2).unwrap())
        .unwrap();
    let orphan = lock_inodes(&state);
    owner.extend(&out_set(&out, &["a"])).unwrap();
    assert_eq!(lock_inodes(&state), orphan);
    assert_eq!(fs::read(&lock).unwrap().len(), full.len());
    assert_eq!(observed(&state, &creation, &anchor).1.paths.len(), 1);
    drop(
        owner
            .try_use(&out_set(&out, &["a"]), &attempt("t1"))
            .unwrap(),
    );
}

#[test]
fn a_refused_extension_preserves_an_enrolled_lock_record() {
    let (state, owner, creation, anchor) = enrolled("reserve-preserve-enrolled");
    let out = scratch("reserve-preserve-enrolled-out").unwrap();
    owner.extend(&out_set(&out, &["a"])).unwrap();
    let first = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t1"))
        .unwrap();
    let before = observed(&state, &creation, &anchor);
    let lock_a = lock_path(&state, &out, "a");
    let lock_b = lock_path(&state, &out, "b");
    let bytes = fs::read(&lock_a).unwrap();
    fs::rename(&lock_a, &lock_b).unwrap();
    let refused = owner.extend(&out_set(&out, &["b"])).unwrap_err();
    assert!(matches!(refused, RetireError::Rejected(_)), "{refused:?}");
    assert_eq!(observed(&state, &creation, &anchor), before);
    fs::rename(&lock_b, &lock_a).unwrap();
    assert_eq!(
        fs::read(&lock_a).unwrap(),
        bytes,
        "failed extension altered the enrolled lock record"
    );
    let second = owner
        .try_use(&out_set(&out, &["a"]), &attempt("t2"))
        .unwrap();
    assert_eq!(observed(&state, &creation, &anchor).1.uses.len(), 2);
    drop((second, first));
}

fn identity_bad_states() -> Vec<(&'static str, State)> {
    let mut dup_leaf = sample();
    dup_leaf.paths[1].chain = dup_leaf.paths[0].chain.clone();
    let mut overlong = sample();
    overlong.paths[0].chain.push(Ident(2, 999));
    let mut leaf_as_root = sample();
    leaf_as_root.paths[1].root = "/other".to_owned();
    leaf_as_root.paths[1].root_id = leaf_as_root.paths[0].chain[0];
    let mut leaf_above = sample();
    leaf_above.paths[1].relative = "p/sub".to_owned();
    leaf_above.paths[1].chain = vec![leaf_above.paths[0].chain[0]];
    let mut prefix_split = State {
        paths: vec![
            PathRow {
                chain: vec![Ident(2, 50), Ident(2, 51)],
                ..row("dir/a")
            },
            PathRow {
                chain: vec![Ident(2, 52), Ident(2, 53)],
                ..row("dir/b")
            },
        ],
        ..State::default()
    };
    let mut cycle = sample();
    cycle.paths[0].chain = vec![cycle.paths[0].root_id];
    prefix_split.paths[0].root_id = Ident(1, 2);
    vec![
        ("dup-leaf", dup_leaf),
        ("overlong", overlong),
        ("leaf-as-root", leaf_as_root),
        ("leaf-above", leaf_above),
        ("prefix-split", prefix_split),
        ("cycle", cycle),
    ]
}

#[test]
fn state_check_and_decode_reject_physical_identity_conflicts_and_accept_shared_ancestors() {
    let (state, owner, creation, anchor) = enrolled("reserve-ident-check");
    let before = listing(&state);
    for (name, bad) in identity_bad_states() {
        let refused = commit(&owner, bad.clone()).unwrap_err();
        assert!(
            matches!(refused, RetireError::Rejected(_)),
            "{name}: {refused:?}"
        );
        let raw = bad.encode(&anchor, 2);
        let decoded = State::decode(&raw, &anchor, 2).unwrap_err();
        assert!(
            matches!(decoded, RetireError::Rejected(_)),
            "{name}: {decoded:?}"
        );
    }
    assert_eq!(listing(&state), before);
    let valid = State {
        paths: vec![
            PathRow {
                chain: vec![Ident(2, 50), Ident(2, 51)],
                ..row("dir/a")
            },
            PathRow {
                chain: vec![Ident(2, 50)],
                ..row("dir/b")
            },
        ],
        ..State::default()
    };
    commit(&owner, valid.clone()).unwrap();
    assert_eq!(observed(&state, &creation, &anchor), (2, valid));
}

type PendingFixture = (
    Scratch,
    Scratch,
    Reservations,
    Creation,
    Anchor,
    (u64, u64),
    (u64, u64),
);

fn dir_ident_unit(path: &Path) -> (u64, u64) {
    let meta = fs::metadata(path).unwrap();
    assert!(meta.is_dir(), "{} must be a directory", path.display());
    (meta.dev(), meta.ino())
}

fn lock_free(state: &Path, out: &Path, relative: &str) -> bool {
    match fs::File::open(lock_path(state, out, relative))
        .unwrap()
        .try_lock()
    {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(err)) => panic!("{err}"),
    }
}

fn move_a_above_right_unit(base: &Path) -> fs::File {
    fs::rename(base.join("p"), base.join("old")).unwrap();
    let dir_fd = fs::File::open(base.join("left/a")).unwrap();
    let ident = (
        dir_fd.metadata().unwrap().dev(),
        dir_fd.metadata().unwrap().ino(),
    );
    fs::rename(base.join("left/a"), base.join("p")).unwrap();
    let moved = fs::metadata(base.join("p")).unwrap();
    assert_eq!((moved.dev(), moved.ino()), ident);
    let pinned = dir_fd.metadata().unwrap();
    assert_eq!((pinned.dev(), pinned.ino()), ident);
    fs::rename(base.join("old/right"), base.join("p/right")).unwrap();
    dir_fd
}

fn restore_a_from_above_unit(base: &Path) {
    fs::rename(base.join("p/right"), base.join("old/right")).unwrap();
    fs::rename(base.join("p"), base.join("left/a")).unwrap();
    fs::rename(base.join("old"), base.join("p")).unwrap();
}

fn seed_unestablished_pending(name: &str) -> PendingFixture {
    let base = scratch(&format!("{name}-base")).unwrap();
    let (state, owner, creation, anchor) = enrolled(&format!("{name}-state"));
    for rel in ["left", "p/right/b", "p/right/b0"] {
        fs::create_dir_all(base.join(rel)).unwrap();
    }
    let (left, right) = (base.join("left"), base.join("p/right"));
    let (id_b, id_b0) = (
        dir_ident_unit(&right.join("b")),
        dir_ident_unit(&right.join("b0")),
    );
    let mut enrolled_set = out_set(&left, &["a"]);
    enrolled_set.extend(out_set(&right, &["b", "b0"]));
    owner.extend(&enrolled_set).unwrap();
    let (_, mut snap) = observed(&state, &creation, &anchor);
    assert_eq!(snap.paths[0].relative, "a");
    assert_eq!(snap.paths[0].chain, &[][..]);
    snap.pending.push(Pending {
        operation: "op-hist".to_owned(),
        grant: "hist-grant".to_owned(),
        paths: vec![snap.paths[0].reserved()],
    });
    commit(&owner, snap).unwrap();
    let (_, persisted) = observed(&state, &creation, &anchor);
    assert_eq!(persisted.pending.len(), 1);
    assert_eq!(persisted.pending[0].operation, "op-hist");
    assert_eq!(persisted.paths[0].chain, &[][..]);
    assert!(lock_free(&state, &left, "a"));
    (base, state, owner, creation, anchor, id_b, id_b0)
}

fn assert_all_locks_free(state: &Path, left: &Path, right: &Path) {
    assert!(lock_free(state, left, "a"));
    assert!(lock_free(state, right, "b"));
    assert!(lock_free(state, right, "b0"));
}

fn run_reverse_moved_pending(name: &str, names: &[&str]) {
    let (base, state, owner, creation, anchor, id_b, id_b0) = seed_unestablished_pending(name);
    let (left, right) = (base.join("left"), base.join("p/right"));
    fs::create_dir(left.join("a")).unwrap();
    fs::write(left.join("a/payload.txt"), name.as_bytes()).unwrap();
    let dir_fd = move_a_above_right_unit(&base);
    assert_eq!(dir_ident_unit(&right.join("b")), id_b);
    assert_eq!(dir_ident_unit(&right.join("b0")), id_b0);
    let payload = base.join("p/payload.txt");
    assert_eq!(fs::read(&payload).unwrap(), name.as_bytes());
    let before = observed(&state, &creation, &anchor);
    let files_before = listing(&state);
    assert_eq!(before.1.pending[0].operation, "op-hist");
    assert_eq!(before.1.paths[0].chain, &[][..]);
    let reopened = Reservations::reopen(&power(&state), "inst", &creation, &anchor).unwrap();
    let targets = out_set(&right, names);
    let res = reopened.try_use(&targets, &attempt("t-competing"));
    assert!(
        matches!(res, Err(RetireError::Deferred(_))),
        "{name}: try_use must defer for moved unestablished pending: {res:?}"
    );
    assert_eq!(observed(&state, &creation, &anchor), before);
    assert_eq!(listing(&state), files_before);
    assert_eq!(fs::read(&payload).unwrap(), name.as_bytes());
    assert_all_locks_free(&state, &left, &right);
    restore_a_from_above_unit(&base);
    assert_eq!(
        fs::read(left.join("a/payload.txt")).unwrap(),
        name.as_bytes()
    );
    assert_eq!(dir_ident_unit(&right.join("b")), id_b);
    assert_eq!(dir_ident_unit(&right.join("b0")), id_b0);
    let still = reopened.try_use(&targets, &attempt("t-restored"));
    assert!(
        matches!(still, Err(RetireError::Deferred(_))),
        "{name}: try_use must still defer before resolve: {still:?}"
    );
    drop(dir_fd);
    owner
        .resolve(&owner.observe().unwrap(), "op-hist", Outcome::Aborted)
        .unwrap();
    assert_eq!(observed(&state, &creation, &anchor).1.pending, &[][..]);
    reopened
        .try_use(&targets, &attempt("t-after"))
        .unwrap()
        .finish(&owner.observe().unwrap())
        .unwrap();
    assert_eq!(observed(&state, &creation, &anchor).1.uses, &[][..]);
    assert_all_locks_free(&state, &left, &right);
}

#[test]
fn reverse_moved_pending_blocks_shared_use() {
    run_reverse_moved_pending("reverse_moved_pending_blocks_shared_use", &["b"]);
}

#[test]
fn reverse_moved_pending_blocks_shared_use_batch() {
    run_reverse_moved_pending(
        "reverse_moved_pending_blocks_shared_use_batch",
        &["b0", "b"],
    );
}
