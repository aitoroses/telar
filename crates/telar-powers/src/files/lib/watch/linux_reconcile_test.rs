#[cfg(test)]
mod tests {
    use super::super::super::FilesError;
    use super::super::anchor::{
        PinOutcome, SearchProbe, classify_search_probe_io, confirm_child_identity,
    };
    use super::super::backend::{InotifyBackend, PollOutcome, RawInotifyEvent, RealInotify};
    use super::super::engine::{BranchState, Engine, STEP_BUDGET, SubState};
    use super::super::linux_test::tests::{
        ModeGuard, allow_under_allowed, dir_dev_ino, drain_engine, drain_rx, node_state_for,
        real_engine, watched_identities,
    };
    use super::super::{WatchChange, WatchSink};
    use rustix::fd::AsFd;
    use rustix::fs::inotify::{ReadFlags, WatchFlags};
    use rustix::fs::{CWD, Mode, OFlags, Stat, fstat, openat};
    use rustix::io::Errno;
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use telar_scratch::scratch;

    #[test]
    fn linux_watch_queued_arrival_below_marked_child_recovers_after_ancestor_restore() {
        let dir = scratch("lx-queued-deep-child").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        fs::create_dir_all(&nested).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        assert_eq!(
            node_state_for(&engine, "allowed/locked/nested"),
            Some(BranchState::Covered)
        );

        let arrival = nested.join("new");
        fs::create_dir(&arrival).unwrap();
        engine.drain_events_bounded().unwrap();
        assert_eq!(
            node_state_for(&engine, "allowed/locked/nested"),
            Some(BranchState::Dirty)
        );
        assert!(node_state_for(&engine, "allowed/locked/nested/new").is_none());

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        assert_eq!(
            fs::symlink_metadata(&nested).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked/nested"),
            Some(BranchState::Blocked)
        );
        assert!(!engine.has_pending_work());

        guard.restore();
        engine.drain_events_bounded().unwrap();
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);

        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
        for rel in [
            "allowed/locked",
            "allowed/locked/nested",
            "allowed/locked/nested/new",
        ] {
            assert_eq!(node_state_for(&engine, rel), Some(BranchState::Covered));
        }

        fs::write(arrival.join("probe.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_existing_blocked_mark_emits_completion_wake_after_attrib_consumed() {
        let dir = scratch("lx-blocked-completion-wake").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let existing = locked.join("existing");
        fs::create_dir_all(&existing).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        drop(drain_rx(&rx));

        guard.restore();
        engine.drain_events_bounded().unwrap();
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);

        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    fn assert_search_probe_cases(st_locked: Stat, st_other: Stat) {
        let allowed_rel = Path::new("allowed/locked");
        assert!(matches!(
            classify_search_probe_io(
                Ok(st_locked),
                Err(Errno::IO),
                allowed_rel,
                &allow_under_allowed
            ),
            Err(FilesError::Io { .. })
        ));
        assert!(matches!(
            classify_search_probe_io(
                Err(Errno::IO),
                Ok(st_locked),
                allowed_rel,
                &allow_under_allowed
            ),
            Err(FilesError::Io { .. })
        ));
        assert!(matches!(
            classify_search_probe_io(Ok(st_locked), Ok(st_other), allowed_rel, &allow_under_allowed),
            Err(FilesError::Io { message }) if message.contains("identity mismatch")
        ));
        assert!(matches!(
            classify_search_probe_io(
                Ok(st_locked),
                Err(Errno::ACCESS),
                allowed_rel,
                &allow_under_allowed
            ),
            Ok(SearchProbe::ScopedDenied(_))
        ));
        assert!(matches!(
            classify_search_probe_io(
                Ok(st_other),
                Err(Errno::ACCESS),
                Path::new("other/dir"),
                &allow_under_allowed
            ),
            Err(FilesError::Io { .. })
        ));
    }

    #[test]
    fn linux_watch_search_probe_distinguishes_denial_from_io_and_confirm_statat_loss() {
        let dir = scratch("lx-search-probe-typed").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let child = locked.join("child");
        let other = root.join("other/dir");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&other).unwrap();

        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let locked_fd = openat(CWD, &locked, flags, Mode::empty()).unwrap();
        let other_fd = openat(CWD, &other, flags, Mode::empty()).unwrap();
        assert_search_probe_cases(fstat(&locked_fd).unwrap(), fstat(&other_fd).unwrap());

        let child_fd = openat(locked_fd.as_fd(), "child", flags, Mode::empty()).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        let confirm = confirm_child_identity(
            locked_fd.as_fd(),
            Path::new("allowed/locked"),
            OsStr::new("child"),
            child_fd,
            &allow_under_allowed,
        );
        assert!(matches!(confirm, Ok(PinOutcome::ScopedDenied(_))));

        let other_sub = other.join("sub");
        fs::create_dir_all(&other_sub).unwrap();
        let other_sub_fd = openat(other_fd.as_fd(), "sub", flags, Mode::empty()).unwrap();
        guard.lock(&other, 0o400);
        let confirm_out = confirm_child_identity(
            other_fd.as_fd(),
            Path::new("other/dir"),
            OsStr::new("sub"),
            other_sub_fd,
            &allow_under_allowed,
        );
        assert!(matches!(confirm_out, Err(FilesError::Io { .. })));
    }

    #[test]
    fn linux_watch_paused_scan_moved_out_between_turns_never_registers_outside_descendants() {
        let dir = scratch("lx-paused-move-out").unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch("lx-paused-move-out-dest").unwrap();
        let moving = root.join("ordinary/moving");
        fs::create_dir_all(&moving).unwrap();
        for i in 1..=100 {
            fs::create_dir(moving.join(format!("d{i:03}"))).unwrap();
        }

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let moving_id = engine
            .nodes
            .iter()
            .find(|(_, n)| n.rel == Path::new("ordinary/moving"))
            .map(|(id, _)| *id)
            .unwrap();
        engine.mark_dirty(moving_id);
        engine.step_reconciliation().unwrap();
        assert_eq!(engine.active_scans.len(), 1);

        let moved_dest = outside.join("moved-away");
        fs::rename(&moving, &moved_dest).unwrap();
        let extra = moved_dest.join("outside-only");
        fs::create_dir(&extra).unwrap();
        let extra_id = dir_dev_ino(&extra);

        engine.step_reconciliation().unwrap();
        assert_eq!(engine.active_scans.len(), 0);
        assert!(!watched_identities(&engine).contains(&extra_id));
        drain_engine(&mut engine);
        assert!(node_state_for(&engine, "ordinary/moving").is_none());
        assert!(!watched_identities(&engine).contains(&extra_id));

        drop(drain_rx(&rx));
        fs::write(extra.join("silent.bin"), b"outside").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), Vec::new());
    }

    struct ContinuousChurnBackend {
        inner: RealInotify,
        churn_wd: Option<i32>,
        reads: usize,
        stop_after_reads: usize,
    }

    impl InotifyBackend for ContinuousChurnBackend {
        fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
            self.inner.add_watch(path, flags)
        }

        fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
            self.inner.remove_watch(wd)
        }

        fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
            if let Some(wd) = self.churn_wd {
                self.reads = self.reads.saturating_add(1);
                return Ok(Some(RawInotifyEvent {
                    wd,
                    flags: ReadFlags::CREATE | ReadFlags::ISDIR,
                    cookie: 0,
                    name: Some(OsString::from("churn")),
                }));
            }
            self.inner.try_read_event()
        }

        fn has_buffered(&self) -> bool {
            self.churn_wd.is_some() || self.inner.has_buffered()
        }

        fn stop_requested(&self) -> bool {
            self.churn_wd.is_some() && self.reads >= self.stop_after_reads
        }

        fn poll_wait(&mut self) -> Result<PollOutcome, Errno> {
            if self.stop_requested() {
                return Ok(PollOutcome::StopRequested);
            }
            Ok(PollOutcome::Ready)
        }
    }

    #[test]
    fn linux_watch_stop_exits_within_bounded_work_under_continuous_dirty_churn() {
        let dir = scratch("lx-stop-bounded-churn").unwrap();
        let root = dir.canonicalize().unwrap();
        let wide = root.join("ordinary/wide");
        fs::create_dir_all(&wide).unwrap();
        for i in 1..=200 {
            fs::create_dir(wide.join(format!("d{i:03}"))).unwrap();
        }
        let (inner, _stop) = RealInotify::new().unwrap();
        let backend = ContinuousChurnBackend {
            inner,
            churn_wd: None,
            reads: 0,
            stop_after_reads: 128,
        };
        let (tx, _rx) = mpsc::channel();
        let sticky = Arc::new(Mutex::new(None));
        let mut engine = Engine::new(
            backend,
            root,
            PathBuf::new(),
            allow_under_allowed,
            WatchSink::new(tx, sticky),
        );
        engine.initialize().unwrap();
        let wide_wd = engine
            .nodes
            .values()
            .find(|n| n.rel == Path::new("ordinary/wide"))
            .map(|n| n.wd)
            .unwrap();
        let before_turns = engine.metrics.turns;
        let before_entries = engine.metrics.entries_scanned;
        engine.backend.churn_wd = Some(wide_wd);
        engine.run_loop();

        assert_eq!(engine.sub_state, SubState::Active);
        let ran_turns = engine.metrics.turns.saturating_sub(before_turns);
        let ran_entries = engine
            .metrics
            .entries_scanned
            .saturating_sub(before_entries);
        assert!(
            ran_turns <= 4,
            "expected bounded stop turns, got {ran_turns}"
        );
        assert!(
            ran_entries <= ran_turns.saturating_mul(u64::try_from(STEP_BUDGET).unwrap()),
            "entries {ran_entries} exceeded {ran_turns} * {STEP_BUDGET}"
        );
    }

    #[test]
    fn linux_watch_paused_intermediate_scan_preserves_newer_blocked_descendant_frontier() {
        let dir = scratch("lx-stale-frontier-interleave").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let mid = locked.join("mid");
        let nested = mid.join("nested");
        let other = root.join("other");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&other).unwrap();
        for i in 1..=31 {
            fs::create_dir(mid.join(format!("s{i:02}"))).unwrap();
        }

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        fs::set_permissions(&mid, Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&other, Permissions::from_mode(0o700)).unwrap();
        engine.step_turn().unwrap();
        assert!(
            !engine.active_scans.is_empty(),
            "expected mid scan to remain paused across turn boundary"
        );

        let arrival = nested.join("new");
        fs::create_dir(&arrival).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        engine.step_turn().unwrap();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked/mid/nested"),
            Some(BranchState::Blocked)
        );
        assert!(!engine.has_pending_work());

        guard.restore();
        drain_engine(&mut engine);
        for rel in [
            "allowed/locked/mid",
            "allowed/locked/mid/nested",
            "allowed/locked/mid/nested/new",
        ] {
            assert_eq!(node_state_for(&engine, rel), Some(BranchState::Covered));
        }

        drop(drain_rx(&rx));
        fs::write(arrival.join("probe.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    struct MoveTrap {
        target_id: (u64, u64),
        src: PathBuf,
        dst: PathBuf,
    }

    struct MoveDuringAddBackend {
        inner: RealInotify,
        armed: Option<MoveTrap>,
        intercepted_wds: Vec<i32>,
        removed_wds: Vec<i32>,
    }

    fn trigger_move_trap(armed: &mut Option<MoveTrap>, path: &Path) -> bool {
        let matched = armed.as_ref().is_some_and(|trap| {
            fs::metadata(path).is_ok_and(|meta| (meta.dev(), meta.ino()) == trap.target_id)
        });
        if !matched {
            return false;
        }
        let Some(trap) = armed.take() else {
            return false;
        };
        assert!(fs::rename(&trap.src, &trap.dst).is_ok());
        true
    }

    impl InotifyBackend for MoveDuringAddBackend {
        fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
            let moved = trigger_move_trap(&mut self.armed, path);
            let wd = self.inner.add_watch(path, flags)?;
            if moved {
                self.intercepted_wds.push(wd);
            }
            Ok(wd)
        }

        fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
            self.removed_wds.push(wd);
            self.inner.remove_watch(wd)
        }

        fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
            next_unfiltered_event(&mut self.inner)
        }

        fn has_buffered(&self) -> bool {
            self.inner.has_buffered()
        }

        fn stop_requested(&self) -> bool {
            self.inner.stop_requested()
        }

        fn poll_wait(&mut self) -> Result<PollOutcome, Errno> {
            self.inner.poll_wait()
        }
    }

    fn next_unfiltered_event(inner: &mut RealInotify) -> Result<Option<RawInotifyEvent>, Errno> {
        while let Some(ev) = inner.try_read_event()? {
            let withheld = ev
                .flags
                .intersects(ReadFlags::MOVED_FROM | ReadFlags::DELETE)
                && ev.name.as_deref() == Some(OsStr::new("escaping"));
            if !withheld {
                return Ok(Some(ev));
            }
        }
        Ok(None)
    }

    #[test]
    fn linux_watch_child_moved_out_during_add_watch_is_rejected_and_unwound() {
        let dir = scratch("lx-move-during-add").unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch("lx-move-during-add-out").unwrap();
        let parent = root.join("ordinary/parent");
        let keep = parent.join("keep");
        fs::create_dir_all(&keep).unwrap();

        let (inner, _stop) = RealInotify::new().unwrap();
        let backend = MoveDuringAddBackend {
            inner,
            armed: None,
            intercepted_wds: Vec::new(),
            removed_wds: Vec::new(),
        };
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::new(
            backend,
            root,
            PathBuf::new(),
            allow_under_allowed,
            WatchSink::new(tx, Arc::new(Mutex::new(None))),
        );
        engine.initialize().unwrap();

        let escaping = parent.join("escaping");
        let escaped = outside.join("escaped");
        fs::create_dir(&escaping).unwrap();
        let escaped_id = dir_dev_ino(&escaping);
        engine.backend.armed = Some(MoveTrap {
            target_id: escaped_id,
            src: escaping,
            dst: escaped.clone(),
        });

        engine.step_turn().unwrap();
        assert_eq!(engine.backend.intercepted_wds.len(), 1);
        let leaked_wd = engine.backend.intercepted_wds[0];
        assert!(engine.backend.removed_wds.contains(&leaked_wd));
        assert!(!watched_identities(&engine).contains(&escaped_id));
        assert!(node_state_for(&engine, "ordinary/parent/escaping").is_none());
        assert_eq!(
            node_state_for(&engine, "ordinary/parent/keep"),
            Some(BranchState::Covered)
        );

        drain_engine(&mut engine);
        drop(drain_rx(&rx));
        fs::write(escaped.join("silent.bin"), b"outside").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), Vec::new());

        fs::write(keep.join("alive.bin"), b"inside").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }
}
