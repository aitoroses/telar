use super::super::census::Ident;
use super::codec::{Dec, Enc};
use super::state::{PathRow, State};
use super::store::{STOP, begin};
use super::{Anchor, Binding, Pending, Reservations, ReservedPath};
use crate::files::{FilesPower, RetireError};
use std::fs::{self, OpenOptions, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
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

fn enrolled(name: &str) -> (Scratch, Reservations, Anchor) {
    let state = scratch(name).unwrap();
    let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
    (state, owner, anchor)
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
    PathRow {
        root: "/out".to_owned(),
        relative: relative.to_owned(),
        root_id: Ident(1, 2),
        mount: 3,
        lock: Ident(
            1,
            relative
                .bytes()
                .fold(7, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b))),
        ),
        token: vec![7; 32],
        generation: 0,
        chain: vec![Ident(1, 9)],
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
            paths: vec![reserved("bb")],
        }],
    }
}

fn commit(owner: &Reservations, state: State) -> Result<(), RetireError> {
    let mut txn = begin(owner)?;
    txn.state = state;
    txn.commit(&owner.anchor)
}

fn observed(state: &Path, anchor: &Anchor) -> (u64, State) {
    let seen = Reservations::reopen(&power(state), anchor)
        .unwrap()
        .observe()
        .unwrap();
    (seen.revision(), seen.state)
}

fn refused(state: &Path, anchor: &Anchor) -> RetireError {
    Reservations::reopen(&power(state), anchor).unwrap_err()
}

#[test]
fn enrollment_creates_only_private_coordination_files_and_reopens_from_its_anchor() {
    let (state, owner, anchor) = enrolled("reserve-enroll");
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
    assert_eq!(observed(&state, &carried), (1, State::default()));
}

#[test]
fn a_second_enrollment_is_refused_and_changes_nothing() {
    let (state, _owner, _anchor) = enrolled("reserve-twice");
    let before = listing(&state);
    let again = Reservations::enroll(&power(&state), "inst").unwrap_err();
    assert!(matches!(again, RetireError::Rejected(_)), "{again:?}");
    assert_eq!(listing(&state), before);
}

#[test]
fn a_committed_snapshot_is_what_a_fresh_reopen_reads() {
    let (state, owner, anchor) = enrolled("reserve-commit");
    commit(&owner, sample()).unwrap();
    assert_eq!(observed(&state, &anchor), (2, sample()));
    let seen = owner.observe().unwrap();
    assert_eq!(seen.uses(), &[binding("t1", "a")]);
    assert_eq!(seen.pending()[0].paths, vec![reserved("bb")]);
}

#[test]
fn a_stop_before_the_control_record_keeps_the_prior_snapshot() {
    for point in ["slot-written", "slot-synced"] {
        let (state, owner, anchor) = enrolled(&format!("reserve-stop-{point}"));
        STOP.set(point);
        let stopped = commit(&owner, sample());
        STOP.set("");
        assert_eq!(stopped, Err(RetireError::Io(point.to_owned())));
        assert_eq!(observed(&state, &anchor), (1, State::default()));
        commit(&owner, sample()).unwrap();
        assert_eq!(observed(&state, &anchor), (2, sample()));
    }
}

#[test]
fn a_stop_after_the_control_record_reads_the_whole_successor() {
    let (state, owner, anchor) = enrolled("reserve-stop-control");
    STOP.set("control-written");
    let stopped = commit(&owner, sample());
    STOP.set("");
    assert_eq!(stopped, Err(RetireError::Io("control-written".to_owned())));
    assert_eq!(observed(&state, &anchor), (2, sample()));
}

#[test]
fn an_open_transaction_defers_another() {
    let (_state, owner, _anchor) = enrolled("reserve-busy");
    let held = begin(&owner).unwrap();
    let busy = owner.observe().unwrap_err();
    assert!(matches!(busy, RetireError::Deferred(_)), "{busy:?}");
    drop(held);
    assert!(owner.observe().is_ok());
}

#[test]
fn an_inconsistent_state_is_never_committed() {
    let (state, owner, anchor) = enrolled("reserve-inconsistent");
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
    assert_eq!(observed(&state, &anchor), (1, State::default()));
}

fn tamper(name: &str, change: impl Fn(&Path)) -> RetireError {
    let (state, owner, anchor) = enrolled(&format!("reserve-tamper-{name}"));
    commit(&owner, sample()).unwrap();
    change(&dir(&state));
    refused(&state, &anchor)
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
    let (state, _owner, anchor) = enrolled("reserve-missing");
    fs::rename(dir(&state), state.join("moved")).unwrap();
    assert!(matches!(refused(&state, &anchor), RetireError::Rejected(_)));
    assert!(!dir(&state).exists());
    fs::rename(state.join("moved"), dir(&state)).unwrap();
    assert_eq!(observed(&state, &anchor), (1, State::default()));
}

#[test]
fn another_enrollments_records_never_read_as_this_one() {
    let (state, _owner, anchor) = enrolled("reserve-copied-a");
    let (other, other_owner, _) = enrolled("reserve-copied-b");
    commit(&other_owner, sample()).unwrap();
    for name in ["control", "slot-0", "slot-1"] {
        let bytes = fs::read(dir(&other).join(name)).unwrap();
        rewrite(&dir(&state).join(name), |b| b.clone_from(&bytes));
    }
    assert!(matches!(refused(&state, &anchor), RetireError::Rejected(_)));
    let wrong_root = Reservations::reopen(&power(&other), &anchor).unwrap_err();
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
    let (_state, _owner, anchor) = enrolled("reserve-anchor-bytes");
    let mut bytes = anchor.to_bytes();
    bytes[3] ^= 1;
    assert!(matches!(
        Anchor::from_bytes(&bytes),
        Err(RetireError::Rejected(_))
    ));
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
    let (state, owner, anchor) = enrolled("reserve-bounds");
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
    assert_eq!(observed(&state, &anchor), (2, sample()));
}
