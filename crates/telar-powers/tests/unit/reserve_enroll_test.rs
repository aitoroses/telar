use super::super::census::{Ident, Node};
use super::codec::Enc;
use super::enroll::{ControlPhase, derive_nonce, encode_control};
use super::state::State;
use super::store::{ON_REACH, ON_RECHECK, STOP, SYNCED_INODES};
use super::{Anchor, Creation, Enrollment, Reservations};
use crate::files::{FilesPower, RetireError};
use core::fmt::Debug;
use std::fs::{self, File, Permissions};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use telar_core::protocol::sha256_bytes_hex;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_scratch::scratch;

type Listing = Vec<(String, u64, u32, Vec<u8>)>;

fn power(root: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: root.to_str().unwrap().to_owned(),
    };
    FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
}

fn dir(state: &Path) -> PathBuf {
    state.join("reserve")
}

fn snap_tree(state: &Path) -> Option<Listing> {
    if !dir(state).exists() {
        return None;
    }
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
    Some(rows)
}

fn stopped_start(state: &Path, point: &'static str) -> (Vec<u8>, RetireError) {
    let p = power(state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let ticket = fresh.creation().to_bytes();
    STOP.set(point);
    let res = Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec())));
    STOP.set("");
    (ticket, res.unwrap_err())
}

fn control_ino(state: &Path) -> u64 {
    fs::metadata(dir(state).join("control")).unwrap().ino()
}

#[test]
fn interrupt_before_prepared_defers_and_preserves_every_byte() {
    let points = [
        "creation-confirmed",
        "mkdir-created",
        "dir-chmod",
        "control-created",
        "slot-0-created",
        "slot-1-created",
        "init-slot-written",
        "init-slot-synced",
        "init-slot-1-sync",
        "init-slot-1-synced",
    ];
    for point in points {
        let state = scratch(&format!("enroll-pre-{point}")).unwrap();
        let (ticket, err) = stopped_start(&state, point);
        assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
        let before = snap_tree(&state);
        if point == "creation-confirmed" {
            assert!(before.is_none(), "{point}: reserve must not exist");
        }
        let creation = Creation::from_bytes(&ticket).unwrap();
        let resumed = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
        assert!(
            matches!(resumed, Err(RetireError::Deferred(_))),
            "{point}: expected Deferred on resume, got {resumed:?}"
        );
        assert_eq!(snap_tree(&state), before, "{point}: resume mutated state");
        if point != "creation-confirmed" {
            let again = Reservations::prepare(&power(&state), "inst").unwrap_err();
            assert!(
                matches!(again, RetireError::Rejected(_)),
                "{point}: {again:?}"
            );
            assert_eq!(snap_tree(&state), before, "{point}: prepare mutated state");
        }
    }
}

#[test]
fn fresh_enrollment_slot1_sync_failure_defers_resume_with_empty_control() {
    let failed_state = scratch("enroll-slot1-sync-fail").unwrap();
    let (ticket, err) = stopped_start(&failed_state, "init-slot-1-sync");
    assert_eq!(err, RetireError::Io("init-slot-1-sync".to_owned()));
    assert_eq!(fs::read(dir(&failed_state).join("control")).unwrap(), b"");
    let creation = Creation::from_bytes(&ticket).unwrap();
    assert!(matches!(
        Reservations::enroll(&power(&failed_state), "inst", Enrollment::resume(&creation)),
        Err(RetireError::Deferred(_))
    ));
}

#[test]
fn fresh_enrollment_syncs_second_slot_inode_before_control_publication() {
    let state = scratch("enroll-slot1-sync-ok").unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    SYNCED_INODES.with(|log| log.borrow_mut().clear());
    let (owner, anchor) =
        Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
    let slot0_ino = Node::of(File::open(dir(&state).join("slot-0")).unwrap())
        .unwrap()
        .ident
        .1;
    let slot1_ino = Node::of(File::open(dir(&state).join("slot-1")).unwrap())
        .unwrap()
        .ident
        .1;
    let ctrl_ino = Node::of(File::open(dir(&state).join("control")).unwrap())
        .unwrap()
        .ident
        .1;
    let synced = SYNCED_INODES.with(|log| log.borrow().clone());
    let slot1_pos = synced
        .iter()
        .position(|&ino| ino == slot1_ino)
        .expect("slot-1 must be synced during fresh enrollment");
    let ctrl_pos = synced
        .iter()
        .position(|&ino| ino == ctrl_ino)
        .expect("control must be synced during fresh enrollment");
    assert!(synced.contains(&slot0_ino));
    assert!(
        slot1_pos < ctrl_pos,
        "slot-1 must be synced before control publication: {synced:?}"
    );
    assert_eq!(owner.observe().unwrap().revision(), 1);
    assert_eq!(Anchor::from_bytes(&anchor.to_bytes()).unwrap(), anchor);
}

fn synthetic_anchor(state: &Path, creation: &Creation) -> Anchor {
    let id = |p: PathBuf| Node::of(File::open(p).unwrap()).unwrap().ident;
    let d = dir(state);
    let files = [
        id(d.clone()),
        id(d.join("control")),
        id(d.join("slot-0")),
        id(d.join("slot-1")),
    ];
    let nonce = derive_nonce(creation, &files);
    Anchor::from_parts(creation, files, nonce)
}

fn assert_prepared_rivals_conflict(
    p: &FilesPower,
    rival_fresh: super::Fresh,
    competing: &Creation,
    point: &'static str,
) {
    let rival_resume = Reservations::enroll(p, "inst", Enrollment::resume(competing));
    assert!(
        matches!(rival_resume, Err(RetireError::Conflict(msg)) if msg.contains("another creation")),
        "{point}: same-root Prepared rival resume must conflict on creation, got {rival_resume:?}"
    );
    let rival_start = Reservations::enroll(
        p,
        "inst",
        Enrollment::start(rival_fresh, |b| Ok(b.to_vec())),
    );
    assert!(
        matches!(rival_start, Err(RetireError::Conflict(msg)) if msg.contains("another creation")),
        "{point}: same-root Prepared rival start must conflict on creation, got {rival_start:?}"
    );
}

fn verify_prepared_point(point: &'static str) {
    let state = scratch(&format!("enroll-prep-{point}")).unwrap();
    let p = power(&state);
    let winner_fresh = Reservations::prepare(&p, "inst").unwrap();
    let rival_fresh = Reservations::prepare(&p, "inst").unwrap();
    let ticket = winner_fresh.creation().to_bytes();
    let competing = rival_fresh.creation().clone();
    STOP.set(point);
    let err = Reservations::enroll(
        &p,
        "inst",
        Enrollment::start(winner_fresh, |b| Ok(b.to_vec())),
    )
    .unwrap_err();
    STOP.set("");
    assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
    let before = snap_tree(&state);
    let ctrl_ino = control_ino(&state);
    let creation = Creation::from_bytes(&ticket).unwrap();
    let forged_anchor = synthetic_anchor(&state, &creation);
    let reopened = Reservations::reopen(&p, "inst", &creation, &forged_anchor);
    assert!(
        matches!(reopened, Err(RetireError::Rejected(msg)) if msg.contains("not committed")),
        "{point}: reopen on Prepared must reject as not committed, got {reopened:?}"
    );
    assert_eq!(
        snap_tree(&state),
        before,
        "{point}: reopen mutated Prepared"
    );
    assert_prepared_rivals_conflict(&p, rival_fresh, &competing, point);
    assert_eq!(snap_tree(&state), before, "{point}: rival mutated Prepared");
    let (owner, anchor) = Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(
        control_ino(&state),
        ctrl_ino,
        "{point}: control inode changed"
    );
    assert_eq!(anchor.to_bytes(), forged_anchor.to_bytes(), "{point}");
    assert_eq!(owner.observe().unwrap().revision(), 1);
    let after = snap_tree(&state);
    let (_, anchor2) = Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(anchor2.to_bytes(), anchor.to_bytes(), "{point}");
    assert_eq!(
        snap_tree(&state),
        after,
        "{point}: second resume mutated state"
    );
}

#[test]
fn interrupt_after_prepared_resumes_to_same_anchor_and_rejects_reopen() {
    for point in [
        "prepared-written",
        "prepared-synced",
        "prepared-dir-synced",
        "prepared-parent-synced",
    ] {
        verify_prepared_point(point);
    }
}

#[test]
fn interrupt_after_committed_and_during_resume_recovers_identical_anchor() {
    let points = [
        "committed-written",
        "committed-synced",
        "committed-dir-synced",
        "committed-parent-synced",
    ];
    for point in points {
        let state = scratch(&format!("enroll-comm-{point}")).unwrap();
        let (ticket, err) = stopped_start(&state, point);
        assert_eq!(err, RetireError::Io(point.to_owned()), "{point}");
        let before = snap_tree(&state);
        let creation = Creation::from_bytes(&ticket).unwrap();
        let (owner, anchor) =
            Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(snap_tree(&state), before, "{point}: recovery rewrote store");
        assert_eq!(owner.observe().unwrap().revision(), 1);
        let (_, anchor2) =
            Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(anchor2.to_bytes(), anchor.to_bytes(), "{point}");
        assert_eq!(
            snap_tree(&state),
            before,
            "{point}: second recovery rewrote store"
        );
        let reopened = Reservations::reopen(&power(&state), "inst", &creation, &anchor).unwrap();
        assert_eq!(reopened.observe().unwrap().revision(), 1);
    }
    let state = scratch("enroll-interrupt-during-resume").unwrap();
    let (ticket, err) = stopped_start(&state, "prepared-synced");
    assert_eq!(err, RetireError::Io("prepared-synced".to_owned()));
    let creation = Creation::from_bytes(&ticket).unwrap();
    STOP.set("committed-written");
    let mid = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
    STOP.set("");
    assert_eq!(
        mid.unwrap_err(),
        RetireError::Io("committed-written".to_owned())
    );
    let before = snap_tree(&state);
    let (owner, anchor) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(snap_tree(&state), before);
    assert_eq!(owner.observe().unwrap().revision(), 1);
    let (_, anchor2) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(anchor2.to_bytes(), anchor.to_bytes());
}

fn flip_control_in_place(control: &File) {
    let mut byte = [0_u8; 1];
    control.read_exact_at(&mut byte, 0).unwrap();
    byte[0] ^= 0xff;
    control.write_all_at(&byte, 0).unwrap();
}

fn assert_control_recheck_conflict<T: Debug>(
    state: &Path,
    restore: &[u8],
    op: impl FnOnce() -> Result<T, RetireError>,
) {
    ON_RECHECK.set(Some(flip_control_in_place));
    let res = op();
    ON_RECHECK.set(None);
    assert!(
        matches!(res, Err(RetireError::Conflict(msg)) if msg.contains("control record changed")),
        "expected Conflict on in-place control change, got {res:?}"
    );
    let mut expected_mutated = restore.to_vec();
    expected_mutated[0] ^= 0xff;
    assert_eq!(
        fs::read(dir(state).join("control")).unwrap(),
        expected_mutated
    );
    fs::write(dir(state).join("control"), restore).unwrap();
}

fn setup_prepared_fixture(tag: &str) -> (telar_scratch::Scratch, Creation, Vec<u8>) {
    let state = scratch(tag).unwrap();
    let (ticket, err) = stopped_start(&state, "prepared-synced");
    assert_eq!(err, RetireError::Io("prepared-synced".to_owned()));
    let creation = Creation::from_bytes(&ticket).unwrap();
    let orig_prep = fs::read(dir(&state).join("control")).unwrap();
    (state, creation, orig_prep)
}

struct CommittedFixture {
    state: telar_scratch::Scratch,
    owner: Reservations,
    creation: Creation,
    anchor: Anchor,
    committed: Vec<u8>,
}

fn setup_committed_fixture(tag: &str) -> CommittedFixture {
    let (state, creation, _) = setup_prepared_fixture(tag);
    let (owner, anchor) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    let committed = fs::read(dir(&state).join("control")).unwrap();
    CommittedFixture {
        state,
        owner,
        creation,
        anchor,
        committed,
    }
}

#[test]
fn resumed_prepared_refuses_slot_mutation_during_sync() {
    let (state, creation, orig_prep) = setup_prepared_fixture("enroll-resume-slot-sync");
    let slot0_path = dir(&state).join("slot-0");
    let orig_slot0 = fs::read(&slot0_path).unwrap();
    let ctrl_ino = control_ino(&state);
    let slot0_ino = fs::metadata(&slot0_path).unwrap().ino();
    let mutate_path = slot0_path.clone();
    ON_REACH.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |seen| {
            if seen == "sync-control" {
                let file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&mutate_path)
                    .unwrap();
                let mut byte = [0_u8; 1];
                file.read_exact_at(&mut byte, 16).unwrap();
                byte[0] ^= 0xff;
                file.write_all_at(&byte, 16).unwrap();
            }
        }));
    });
    let res = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
    ON_REACH.with(|slot| *slot.borrow_mut() = None);
    assert!(
        matches!(res, Err(RetireError::Io(ref msg)) if msg.contains("did not read back")),
        "expected readback refusal after in-place slot-0 mutation during sync, got {res:?}"
    );
    assert_eq!(fs::read(dir(&state).join("control")).unwrap(), orig_prep);
    assert_eq!(control_ino(&state), ctrl_ino);
    assert_eq!(fs::metadata(&slot0_path).unwrap().ino(), slot0_ino);
    assert_eq!(fs::read(&slot0_path).unwrap().len(), orig_slot0.len());
    let restored = fs::OpenOptions::new()
        .write(true)
        .open(&slot0_path)
        .unwrap();
    restored.write_all_at(&orig_slot0, 0).unwrap();
    let (owner, anchor) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(owner.observe().unwrap().revision(), 1);
    let reopened = Reservations::reopen(&power(&state), "inst", &creation, &anchor).unwrap();
    assert_eq!(reopened.observe().unwrap().revision(), 1);
}

#[test]
fn control_recheck_refuses_in_place_change_on_prepared_resume() {
    let (state, creation, orig_prep) = setup_prepared_fixture("enroll-recheck-prep");
    assert_control_recheck_conflict(&state, &orig_prep, || {
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation))
    });
    let (owner, _) =
        Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation)).unwrap();
    assert_eq!(owner.observe().unwrap().revision(), 1);
}

#[test]
fn control_recheck_refuses_in_place_change_on_committed_resume() {
    let fx = setup_committed_fixture("enroll-recheck-comm");
    assert_control_recheck_conflict(&fx.state, &fx.committed, || {
        Reservations::enroll(&power(&fx.state), "inst", Enrollment::resume(&fx.creation))
    });
    let (_, recovered) =
        Reservations::enroll(&power(&fx.state), "inst", Enrollment::resume(&fx.creation)).unwrap();
    assert_eq!(recovered.to_bytes(), fx.anchor.to_bytes());
}

#[test]
fn control_recheck_refuses_in_place_change_on_reopen() {
    let fx = setup_committed_fixture("enroll-recheck-reopen");
    assert_control_recheck_conflict(&fx.state, &fx.committed, || {
        Reservations::reopen(&power(&fx.state), "inst", &fx.creation, &fx.anchor)
    });
    let reopened =
        Reservations::reopen(&power(&fx.state), "inst", &fx.creation, &fx.anchor).unwrap();
    assert_eq!(reopened.observe().unwrap().revision(), 1);
}

#[test]
fn control_recheck_refuses_in_place_change_on_observe() {
    let fx = setup_committed_fixture("enroll-recheck-obs");
    assert_control_recheck_conflict(&fx.state, &fx.committed, || fx.owner.observe());
    assert_eq!(fx.owner.observe().unwrap().revision(), 1);
}

#[derive(Clone, Copy)]
enum CallOrder {
    WinnerFirst,
    RivalFirst,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PausePhase {
    Running,
    Paused,
    Released,
    Done,
}

struct PauseGate {
    phase: Mutex<PausePhase>,
    cv: Condvar,
}

impl PauseGate {
    fn new() -> Self {
        Self {
            phase: Mutex::new(PausePhase::Running),
            cv: Condvar::new(),
        }
    }

    fn pause_and_wait(&self) {
        {
            let mut guard = self.phase.lock().unwrap();
            if *guard == PausePhase::Running {
                *guard = PausePhase::Paused;
            }
        }
        self.cv.notify_all();
        let waited = self
            .cv
            .wait_while(self.phase.lock().unwrap(), |phase| {
                *phase == PausePhase::Paused
            })
            .unwrap();
        drop(waited);
    }

    fn mark_done(&self) {
        *self.phase.lock().unwrap() = PausePhase::Done;
        self.cv.notify_all();
    }

    fn wait_until_paused(&self) -> bool {
        let guard = self
            .cv
            .wait_while(self.phase.lock().unwrap(), |phase| {
                *phase == PausePhase::Running
            })
            .unwrap();
        *guard == PausePhase::Paused
    }

    fn release(&self) {
        {
            let mut guard = self.phase.lock().unwrap();
            if *guard != PausePhase::Done {
                *guard = PausePhase::Released;
            }
        }
        self.cv.notify_all();
    }
}

struct DoneGuard(Arc<PauseGate>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.mark_done();
    }
}

struct ReleaseGuard(Arc<PauseGate>);

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

struct ReachClearGuard;

impl Drop for ReachClearGuard {
    fn drop(&mut self) {
        ON_REACH.with(|slot| *slot.borrow_mut() = None);
    }
}

fn spawn_paused_publisher(
    p: &FilesPower,
    winner_fresh: super::Fresh,
    point: &'static str,
    gate: &Arc<PauseGate>,
    committed_writes: Arc<AtomicUsize>,
) -> Result<Anchor, RetireError> {
    let _done = DoneGuard(Arc::clone(gate));
    let _clear = ReachClearGuard;
    let hook_gate = Arc::clone(gate);
    ON_REACH.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |seen| {
            if seen == "committed-written" {
                committed_writes.fetch_add(1, Ordering::SeqCst);
            }
            if seen == point {
                hook_gate.pause_and_wait();
            }
        }));
    });
    Reservations::enroll(
        p,
        "inst",
        Enrollment::start(winner_fresh, |b| Ok(b.to_vec())),
    )
    .map(|(_, anchor)| anchor)
}

struct ContentionOutcome {
    label: &'static str,
    result: Result<Anchor, RetireError>,
    before: Option<Listing>,
    after: Option<Listing>,
}

struct RaceContext {
    state: telar_scratch::Scratch,
    p: FilesPower,
    winner_creation: Creation,
    rival_creation: Creation,
    order: CallOrder,
    ctx: String,
}

struct RaceRun {
    paused: bool,
    ctrl_during_lock: Option<u64>,
    contended: Vec<ContentionOutcome>,
    pub_res: Result<Anchor, RetireError>,
}

fn run_contender(
    state: &Path,
    label: &'static str,
    op: impl FnOnce() -> Result<(Reservations, Anchor), RetireError>,
) -> ContentionOutcome {
    let before = snap_tree(state);
    let result = op().map(|(_, anchor)| anchor);
    let after = snap_tree(state);
    ContentionOutcome {
        label,
        result,
        before,
        after,
    }
}

fn collect_contention(race: &RaceContext, rival_fresh: super::Fresh) -> Vec<ContentionOutcome> {
    let s = &race.state;
    let p = &race.p;
    match race.order {
        CallOrder::WinnerFirst => vec![
            run_contender(s, "winner-resume", || {
                Reservations::enroll(p, "inst", Enrollment::resume(&race.winner_creation))
            }),
            run_contender(s, "rival-resume", || {
                Reservations::enroll(p, "inst", Enrollment::resume(&race.rival_creation))
            }),
            run_contender(s, "rival-start", || {
                Reservations::enroll(
                    p,
                    "inst",
                    Enrollment::start(rival_fresh, |b| Ok(b.to_vec())),
                )
            }),
        ],
        CallOrder::RivalFirst => vec![
            run_contender(s, "rival-start", || {
                Reservations::enroll(
                    p,
                    "inst",
                    Enrollment::start(rival_fresh, |b| Ok(b.to_vec())),
                )
            }),
            run_contender(s, "rival-resume", || {
                Reservations::enroll(p, "inst", Enrollment::resume(&race.rival_creation))
            }),
            run_contender(s, "winner-resume", || {
                Reservations::enroll(p, "inst", Enrollment::resume(&race.winner_creation))
            }),
        ],
    }
}

fn assert_post_release_order(race: &RaceContext, anchor: &Anchor) {
    let after = snap_tree(&race.state);
    let run_rival = || {
        let rival = Reservations::enroll(&race.p, "inst", Enrollment::resume(&race.rival_creation));
        assert!(
            matches!(rival, Err(RetireError::Conflict(msg)) if msg.contains("another creation")),
            "{}: rival must conflict after publication: {rival:?}",
            race.ctx
        );
        assert_eq!(snap_tree(&race.state), after, "{}: rival mutated", race.ctx);
    };
    let run_winner = || {
        let (_, recovered) =
            Reservations::enroll(&race.p, "inst", Enrollment::resume(&race.winner_creation))
                .unwrap();
        assert_eq!(recovered.to_bytes(), anchor.to_bytes(), "{}", race.ctx);
        assert_eq!(
            snap_tree(&race.state),
            after,
            "{}: winner mutated",
            race.ctx
        );
    };
    match race.order {
        CallOrder::WinnerFirst => {
            run_winner();
            run_rival();
        }
        CallOrder::RivalFirst => {
            run_rival();
            run_winner();
        }
    }
}

fn assert_contention_outcomes(contended: Vec<ContentionOutcome>, ctx: &str) {
    for outcome in contended {
        assert!(
            matches!(outcome.result, Err(RetireError::Deferred(_))),
            "{ctx} {}: expected Deferred under live lock, got {:?}",
            outcome.label,
            outcome.result
        );
        assert_eq!(
            outcome.after, outcome.before,
            "{ctx} {}: contention refusal mutated bytes or inodes",
            outcome.label
        );
    }
}

fn execute_race(
    race: &RaceContext,
    winner_fresh: super::Fresh,
    rival_fresh: super::Fresh,
    point: &'static str,
    committed_writes: &Arc<AtomicUsize>,
) -> RaceRun {
    let gate = Arc::new(PauseGate::new());
    thread::scope(|scope| {
        let (pw, gw, cw) = (
            race.p.clone(),
            Arc::clone(&gate),
            Arc::clone(committed_writes),
        );
        let publisher =
            scope.spawn(move || spawn_paused_publisher(&pw, winner_fresh, point, &gw, cw));
        let _release = ReleaseGuard(Arc::clone(&gate));
        let paused = gate.wait_until_paused();
        let (ctrl_during_lock, contended) = if paused {
            (
                Some(control_ino(&race.state)),
                collect_contention(race, rival_fresh),
            )
        } else {
            (None, Vec::new())
        };
        gate.release();
        RaceRun {
            paused,
            ctrl_during_lock,
            contended,
            pub_res: publisher.join().unwrap(),
        }
    })
}

fn run_overlapping_publication_race(point: &'static str, order: CallOrder) {
    let tag = match order {
        CallOrder::WinnerFirst => "winner-first",
        CallOrder::RivalFirst => "rival-first",
    };
    let state = scratch(&format!("enroll-overlap-{point}-{tag}")).unwrap();
    let p = power(&state);
    let fresh_a = Reservations::prepare(&p, "inst").unwrap();
    let fresh_b = Reservations::prepare(&p, "inst").unwrap();
    let (winner_fresh, rival_fresh) = match order {
        CallOrder::WinnerFirst => (fresh_a, fresh_b),
        CallOrder::RivalFirst => (fresh_b, fresh_a),
    };
    let race = RaceContext {
        winner_creation: winner_fresh.creation().clone(),
        rival_creation: rival_fresh.creation().clone(),
        state,
        p,
        order,
        ctx: format!("{point}/{tag}"),
    };
    let committed_writes = Arc::new(AtomicUsize::new(0));
    let _clear = ReachClearGuard;
    let main_counter = Arc::clone(&committed_writes);
    ON_REACH.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |seen| {
            if seen == "committed-written" {
                main_counter.fetch_add(1, Ordering::SeqCst);
            }
        }));
    });
    let run = execute_race(&race, winner_fresh, rival_fresh, point, &committed_writes);
    assert!(run.paused, "{}: publisher exited before {point}", race.ctx);
    let anchor = run.pub_res.expect("paused publisher must commit");
    assert_contention_outcomes(run.contended, &race.ctx);
    assert_eq!(
        Some(control_ino(&race.state)),
        run.ctrl_during_lock,
        "{}",
        race.ctx
    );
    assert_post_release_order(&race, &anchor);
    assert_eq!(
        committed_writes.load(Ordering::SeqCst),
        1,
        "{}: committed control must be written exactly once",
        race.ctx
    );
}

#[test]
fn same_root_prepared_rivalry_and_overlapping_publication_contention() {
    let stops = [
        "prepared-written",
        "prepared-synced",
        "prepared-dir-synced",
        "prepared-parent-synced",
        "committed-written",
        "committed-synced",
        "committed-dir-synced",
        "committed-parent-synced",
    ];
    for point in stops {
        run_overlapping_publication_race(point, CallOrder::WinnerFirst);
        run_overlapping_publication_race(point, CallOrder::RivalFirst);
    }
}

fn check_prepared_tamper(name: &str, mutate: impl FnOnce(&Path, &Creation)) {
    let state = scratch(&format!("enroll-bad-prep-{name}")).unwrap();
    let (ticket, err) = stopped_start(&state, "prepared-synced");
    assert_eq!(err, RetireError::Io("prepared-synced".to_owned()));
    let creation = Creation::from_bytes(&ticket).unwrap();
    mutate(&state, &creation);
    let before = snap_tree(&state);
    let res = Reservations::enroll(&power(&state), "inst", Enrollment::resume(&creation));
    assert!(
        matches!(res, Err(RetireError::Rejected(_))),
        "{name}: expected Rejected, got {res:?}"
    );
    assert_eq!(snap_tree(&state), before, "{name}: mutated on refusal");
}

#[test]
fn prepared_with_tampered_slot_extra_entry_or_torn_control_refuses_resume() {
    check_prepared_tamper("nonempty-slot1", |state, _| {
        fs::write(dir(state).join("slot-1"), b"stale").unwrap();
    });
    check_prepared_tamper("corrupt-slot0", |state, _| {
        let mut bytes = fs::read(dir(state).join("slot-0")).unwrap();
        bytes[20] ^= 1;
        fs::write(dir(state).join("slot-0"), bytes).unwrap();
    });
    check_prepared_tamper("extra-entry", |state, _| {
        let p = dir(state).join("path-stray");
        fs::write(&p, b"x").unwrap();
        fs::set_permissions(&p, Permissions::from_mode(0o600)).unwrap();
    });
    check_prepared_tamper("missing-slot1", |state, _| {
        fs::remove_file(dir(state).join("slot-1")).unwrap();
    });
    check_prepared_tamper("torn-transition", |state, _| {
        let mut ctrl = fs::read(dir(state).join("control")).unwrap();
        ctrl[34] ^= 1;
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
    check_prepared_tamper("truncated-control", |state, _| {
        let mut ctrl = fs::read(dir(state).join("control")).unwrap();
        ctrl.truncate(40);
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
    check_prepared_tamper("wrong-revision-prepared", |state, creation| {
        let anchor = synthetic_anchor(state, creation);
        let raw = State::default().encode(&anchor, 2);
        let digest = sha256_bytes_hex(&raw);
        let ctrl = encode_control(ControlPhase::Prepared, &anchor, 0, 2, &digest);
        fs::write(dir(state).join("slot-0"), raw).unwrap();
        fs::write(dir(state).join("control"), ctrl).unwrap();
    });
}

#[test]
fn legacy_v1_control_and_anchor_are_rejected_without_mutation() {
    let state = scratch("enroll-legacy-v1").unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let creation = fresh.creation().clone();
    drop(fresh);
    let mut v1_anchor_enc = Enc::new("telar.reserve.anchor/1");
    v1_anchor_enc
        .text("inst")
        .text(state.to_str().unwrap())
        .bytes(&[9_u8; 32]);
    for n in 1..=4 {
        v1_anchor_enc.ident(Ident(1, n));
    }
    let v1_anchor = v1_anchor_enc.seal();
    let decoded = Anchor::from_bytes(&v1_anchor).unwrap_err();
    assert!(
        matches!(decoded, RetireError::Rejected(msg) if msg.contains("legacy v1")),
        "{decoded:?}"
    );
    fs::create_dir(dir(&state)).unwrap();
    fs::set_permissions(dir(&state), Permissions::from_mode(0o700)).unwrap();
    for name in ["control", "slot-0", "slot-1"] {
        let path = dir(&state).join(name);
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
    }
    let mut v1_ctrl = Enc::new("telar.reserve.control/1");
    v1_ctrl
        .bytes(&[9_u8; 32])
        .len(0)
        .num(1)
        .text(&sha256_bytes_hex(b""));
    fs::write(dir(&state).join("control"), v1_ctrl.seal()).unwrap();
    let before = snap_tree(&state);
    let resumed = Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap_err();
    assert!(
        matches!(resumed, RetireError::Rejected(msg) if msg.contains("legacy v1")),
        "{resumed:?}"
    );
    assert_eq!(snap_tree(&state), before);
    let prep = Reservations::prepare(&p, "inst").unwrap_err();
    assert!(matches!(prep, RetireError::Rejected(_)), "{prep:?}");
    assert_eq!(snap_tree(&state), before);
}

#[test]
fn prepared_and_committed_control_records_share_exact_encoded_width() {
    let state = scratch("enroll-ctrl-width").unwrap();
    let p = power(&state);
    let fresh = Reservations::prepare(&p, "inst").unwrap();
    let creation = fresh.creation().clone();
    let (_, anchor) =
        Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
    let digest = sha256_bytes_hex(&State::default().encode(&anchor, 1));
    let prep = encode_control(ControlPhase::Prepared, &anchor, 0, 1, &digest);
    let comm = encode_control(ControlPhase::Committed, &anchor, 0, 1, &digest);
    assert_eq!(prep.len(), comm.len());
    assert!(comm.len() <= 512);
    assert_ne!(prep, comm);
    assert!(Reservations::reopen(&p, "inst", &creation, &anchor).is_ok());
}
