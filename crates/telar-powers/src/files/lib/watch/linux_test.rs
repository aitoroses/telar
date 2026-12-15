#[cfg(test)]
pub(super) mod tests {
    use super::super::super::FilesError;
    use super::super::backend::{InotifyBackend, PollOutcome, RawInotifyEvent, RealInotify};
    use super::super::engine::{BranchState, Engine, SubState};
    use super::super::{FileWatcher, WatchChange, WatchSignal, WatchSink};
    use core::time::Duration;
    use rustix::fs::inotify::{ReadFlags, WatchFlags};
    use rustix::io::Errno;
    use std::collections::{BTreeSet, VecDeque};
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use telar_scratch::scratch;

    pub(in super::super) struct ModeGuard(Vec<PathBuf>);

    impl ModeGuard {
        pub(in super::super) const fn new() -> Self {
            Self(Vec::new())
        }

        pub(in super::super) fn lock(&mut self, path: &Path, mode: u32) {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            self.0.push(path.to_path_buf());
        }

        pub(in super::super) fn restore(&mut self) {
            for path in self.0.drain(..).rev() {
                drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
            }
        }
    }

    impl Drop for ModeGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }

    pub(in super::super) fn allow_under_allowed(rel: &Path) -> bool {
        let mut comps = rel.components();
        comps.next().is_some_and(|c| c.as_os_str() == "allowed") && comps.next().is_some()
    }

    pub(in super::super) type RealEngine = Engine<RealInotify, fn(&Path) -> bool>;

    pub(in super::super) type RealEngineRig = (
        RealEngine,
        mpsc::Receiver<WatchSignal>,
        Arc<Mutex<Option<FilesError>>>,
    );

    pub(in super::super) fn real_engine(root: &Path) -> RealEngineRig {
        let (backend, _stop) = RealInotify::new().unwrap();
        let (tx, rx) = mpsc::channel();
        let sticky = Arc::new(Mutex::new(None));
        let sink = WatchSink::new(tx, Arc::clone(&sticky));
        let policy: fn(&Path) -> bool = allow_under_allowed;
        let engine = Engine::new(backend, root.to_path_buf(), PathBuf::new(), policy, sink);
        (engine, rx, sticky)
    }

    pub(in super::super) fn drain_engine<B: InotifyBackend, F: Fn(&Path) -> bool>(
        engine: &mut Engine<B, F>,
    ) {
        for _ in 0..4096 {
            engine.step_turn().unwrap();
            if engine.has_pending_work() {
                continue;
            }
            engine.drain_events_bounded().unwrap();
            if !engine.has_pending_work() {
                return;
            }
        }
        panic!("engine did not drain within 4096 bounded turns");
    }

    pub(in super::super) fn node_state_for<B, F>(
        engine: &Engine<B, F>,
        rel: &str,
    ) -> Option<BranchState> {
        engine
            .nodes
            .values()
            .find(|node| node.rel == Path::new(rel))
            .map(|node| node.state)
    }

    pub(in super::super) fn watched_identities<B, F>(
        engine: &Engine<B, F>,
    ) -> BTreeSet<(u64, u64)> {
        engine
            .nodes
            .values()
            .map(|node| node.identity.dev_ino())
            .collect()
    }

    pub(in super::super) fn drain_rx(rx: &mpsc::Receiver<WatchSignal>) -> Vec<WatchChange> {
        let mut out = Vec::new();
        while let Ok(sig) = rx.try_recv() {
            match sig {
                WatchSignal::Change(c) => out.push(c),
                WatchSignal::TreeWake(w) => out.push(w.consume()),
                WatchSignal::Fatal => {}
            }
        }
        out
    }

    pub(in super::super) fn dir_dev_ino(path: &Path) -> (u64, u64) {
        let meta = fs::metadata(path).unwrap();
        (meta.dev(), meta.ino())
    }

    pub(in super::super) struct RecordingBackend {
        pub(in super::super) inner: RealInotify,
        pub(in super::super) recorded: Vec<RawInotifyEvent>,
    }

    impl RecordingBackend {
        pub(in super::super) fn new() -> Self {
            let (inner, _stop) = RealInotify::new().unwrap();
            Self {
                inner,
                recorded: Vec::new(),
            }
        }
    }

    impl InotifyBackend for RecordingBackend {
        fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
            self.inner.add_watch(path, flags)
        }

        fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
            self.inner.remove_watch(wd)
        }

        fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
            let ev = self.inner.try_read_event()?;
            if let Some(ref item) = ev {
                self.recorded.push(item.clone());
            }
            Ok(ev)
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

    struct FaultBackend {
        inner: RealInotify,
        injected_events: VecDeque<RawInotifyEvent>,
        fail_add_watch: Option<Errno>,
        fail_read: Option<Errno>,
        fail_poll: Option<Errno>,
    }

    impl FaultBackend {
        fn new() -> Self {
            let (inner, _stop) = RealInotify::new().unwrap();
            Self {
                inner,
                injected_events: VecDeque::new(),
                fail_add_watch: None,
                fail_read: None,
                fail_poll: None,
            }
        }
    }

    impl InotifyBackend for FaultBackend {
        fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
            if let Some(err) = self.fail_add_watch.take() {
                return Err(err);
            }
            self.inner.add_watch(path, flags)
        }

        fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
            self.inner.remove_watch(wd)
        }

        fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
            if let Some(err) = self.fail_read.take() {
                return Err(err);
            }
            if let Some(ev) = self.injected_events.pop_front() {
                return Ok(Some(ev));
            }
            self.inner.try_read_event()
        }

        fn has_buffered(&self) -> bool {
            !self.injected_events.is_empty() || self.inner.has_buffered()
        }

        fn stop_requested(&self) -> bool {
            self.inner.stop_requested()
        }

        fn poll_wait(&mut self) -> Result<PollOutcome, Errno> {
            if let Some(err) = self.fail_poll.take() {
                return Err(err);
            }
            if self.has_buffered() || self.fail_read.is_some() {
                return Ok(PollOutcome::Ready);
            }
            Ok(PollOutcome::StopRequested)
        }
    }

    fn assert_queued_arrival_blocks_and_healthy_advances(
        engine: &mut RealEngine,
        locked: &Path,
        sibling: &Path,
        arrival: &Path,
        guard: &mut ModeGuard,
    ) {
        fs::create_dir(arrival).unwrap();
        engine.drain_events_bounded().unwrap();
        assert_eq!(
            node_state_for(engine, "allowed/locked"),
            Some(BranchState::Dirty)
        );
        assert!(node_state_for(engine, "allowed/locked/new").is_none());

        guard.lock(locked, 0o400);
        assert_eq!(
            fs::symlink_metadata(arrival).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        drain_engine(engine);
        assert_eq!(engine.sub_state, SubState::Active);
        assert_eq!(
            node_state_for(engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        assert!(engine.metrics.scoped_denials >= 1);
        assert!(node_state_for(engine, "allowed/locked/new").is_none());

        fs::create_dir(sibling.join("healthy-sub")).unwrap();
        drain_engine(engine);
        assert_eq!(
            node_state_for(engine, "allowed/sibling/healthy-sub"),
            Some(BranchState::Covered)
        );
        let turns_at_idle = engine.metrics.turns;
        assert!(!engine.has_pending_work());
        assert_eq!(engine.metrics.turns, turns_at_idle);
    }

    #[test]
    fn linux_watch_queued_arrival_then_search_removal_blocks_and_recovers() {
        let dir = scratch("lx-queued-arrival-0400").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let sibling = root.join("allowed/sibling");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let arrival = locked.join("new");
        let mut guard = ModeGuard::new();
        assert_queued_arrival_blocks_and_healthy_advances(
            &mut engine,
            &locked,
            &sibling,
            &arrival,
            &mut guard,
        );

        guard.restore();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(&engine, "allowed/locked/new"),
            Some(BranchState::Covered)
        );
        drop(drain_rx(&rx));
        fs::write(arrival.join("probe.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_queued_arrival_reverse_attach_before_denial_recovers() {
        let dir = scratch("lx-queued-arrival-rev").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let sibling = root.join("allowed/sibling");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let arrival = locked.join("new");
        fs::create_dir(&arrival).unwrap();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked/new"),
            Some(BranchState::Covered)
        );

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        assert_eq!(
            node_state_for(&engine, "allowed/locked/new"),
            Some(BranchState::Covered)
        );

        fs::create_dir(sibling.join("still-ok")).unwrap();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/sibling/still-ok"),
            Some(BranchState::Covered)
        );

        guard.restore();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(&engine, "allowed/locked/new"),
            Some(BranchState::Covered)
        );

        drop(drain_rx(&rx));
        fs::write(arrival.join("after.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_ne!(drain_rx(&rx), Vec::new());
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BurstMode {
        Healthy,
        BesideDenial,
    }

    fn seed_burst_300_dirs(parent: &Path, outside: &Path) -> (Vec<PathBuf>, PathBuf) {
        let mut expected_dirs = Vec::with_capacity(303);
        for i in 1..=300 {
            let sub = parent.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            expected_dirs.push(sub);
        }
        let moved_src = outside.join("moved-in");
        fs::create_dir_all(moved_src.join("nest-a/nest-b")).unwrap();
        let moved_dst = parent.join("moved-in");
        fs::rename(&moved_src, &moved_dst).unwrap();
        expected_dirs.push(moved_dst.clone());
        expected_dirs.push(moved_dst.join("nest-a"));
        expected_dirs.push(moved_dst.join("nest-a/nest-b"));
        (expected_dirs, moved_dst)
    }

    type RecordingEngine = Engine<RecordingBackend, fn(&Path) -> bool>;

    fn drain_and_assert_burst_queued(engine: &mut RecordingEngine) {
        for _ in 0..16 {
            let before = engine.metrics.events_ingested;
            engine.drain_events_bounded().unwrap();
            if engine.metrics.events_ingested == before {
                break;
            }
        }
        let queued_names: BTreeSet<String> = engine
            .backend
            .recorded
            .iter()
            .filter_map(|ev| {
                ev.name
                    .as_deref()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned)
            })
            .collect();
        for i in 1..=300 {
            let want = format!("d{i:03}");
            assert!(
                queued_names.contains(&want),
                "missing queued arrival {want} before reconciliation"
            );
        }
        assert!(queued_names.contains("moved-in"));
        assert_eq!(engine.dirty_queue.len(), 1);
    }

    fn assert_burst_settled(
        engine: &mut RecordingEngine,
        expected_dirs: &[PathBuf],
        mode: BurstMode,
    ) {
        drain_engine(engine);
        assert_eq!(engine.sub_state, SubState::Active);
        assert!(!engine.has_pending_work());
        assert!(engine.dirty_queue.is_empty());
        assert!(engine.active_scans.is_empty());
        assert!(engine.metrics.active_cursors_high_water <= 4);
        assert!(engine.metrics.marks >= expected_dirs.len());
        if mode == BurstMode::BesideDenial {
            let reruns_idle = engine.metrics.reruns;
            engine.step_turn().unwrap();
            assert_eq!(engine.metrics.reruns, reruns_idle);
            assert!(!engine.has_pending_work());
            assert!(engine.dirty_queue.is_empty());
            assert!(engine.active_scans.is_empty());
        }
        let watched = watched_identities(engine);
        for sub in expected_dirs {
            assert!(
                watched.contains(&dir_dev_ino(sub)),
                "missing mark on {}",
                sub.display()
            );
        }
    }

    fn verify_burst_scenario(tag: &str, branch: &str, mode: BurstMode) {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch(&format!("{tag}-out")).unwrap();
        let parent = root.join(branch);
        fs::create_dir_all(&parent).unwrap();
        let mut guard = ModeGuard::new();
        if mode == BurstMode::BesideDenial {
            let locked = root.join("allowed/locked");
            fs::create_dir_all(&locked).unwrap();
            guard.lock(&locked, 0o300);
        }

        let (tx, rx) = mpsc::channel();
        let policy: fn(&Path) -> bool = allow_under_allowed;
        let mut engine = Engine::new(
            RecordingBackend::new(),
            root,
            PathBuf::new(),
            policy,
            WatchSink::new(tx, Arc::new(Mutex::new(None))),
        );
        engine.initialize().unwrap();

        let (expected_dirs, moved_dst) = seed_burst_300_dirs(&parent, &outside);
        drain_and_assert_burst_queued(&mut engine);
        assert_burst_settled(&mut engine, &expected_dirs, mode);

        drop(drain_rx(&rx));
        assert_eq!(drain_rx(&rx), Vec::new());
        fs::write(parent.join("d300/probe.bin"), b"300").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);

        drop(drain_rx(&rx));
        fs::write(moved_dst.join("nest-a/nest-b/leaf.bin"), b"leaf").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_burst_pending_arrivals_300_and_moved_in_subtree() {
        verify_burst_scenario("lx-burst-temp-healthy", "allowed/burst", BurstMode::Healthy);
        verify_burst_scenario(
            "lx-burst-temp-denied",
            "allowed/burst",
            BurstMode::BesideDenial,
        );
        verify_burst_scenario(
            "lx-burst-ordinary-healthy",
            "ordinary/burst",
            BurstMode::Healthy,
        );
        verify_burst_scenario(
            "lx-burst-ordinary-denied",
            "ordinary/burst",
            BurstMode::BesideDenial,
        );
    }

    #[test]
    fn linux_watch_burst_pending_arrivals_consumer_held_without_overflow() {
        let dir = scratch("lx-burst-consumer-held").unwrap();
        let root = dir.canonicalize().unwrap();
        let seed_dir = scratch("lx-burst-consumer-held-seed").unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let burst = root.join("ordinary/burst");
        fs::create_dir_all(&burst).unwrap();

        let (tx, rx) = mpsc::channel();
        let sticky = Arc::new(Mutex::new(None));
        let sink = WatchSink::new(tx, Arc::clone(&sticky));
        let _handle =
            super::super::handle::spawn_linux_tree(&root, ".", allow_under_allowed, sink).unwrap();

        let mut dirs = Vec::with_capacity(300);
        for i in 1..=300 {
            let sub = burst.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        let d300_ino = fs::metadata(dirs.last().unwrap()).unwrap().ino();
        while !self_fdinfo_has_inode(d300_ino) {
            thread::yield_now();
        }
        assert!(sticky.lock().unwrap().is_none());
        assert!(matches!(rx.try_recv(), Ok(WatchSignal::TreeWake(_))));
        assert!(rx.try_recv().is_err());
    }

    fn raw_has_inode(raw: &str, target_ino: u64) -> bool {
        raw.lines()
            .filter(|line| line.starts_with("inotify "))
            .flat_map(str::split_whitespace)
            .filter_map(|tok| tok.strip_prefix("ino:"))
            .filter_map(|hex| u64::from_str_radix(hex, 16).ok())
            .any(|ino| ino == target_ino)
    }

    fn self_fdinfo_has_inode(target_ino: u64) -> bool {
        let Ok(entries) = fs::read_dir("/proc/self/fdinfo") else {
            return false;
        };
        entries.flatten().any(|entry| {
            fs::read_to_string(entry.path()).is_ok_and(|raw| raw_has_inode(&raw, target_ino))
        })
    }

    type FaultEngine = Engine<FaultBackend, fn(&Path) -> bool>;

    fn assert_live_fault_sticky_refusal(
        tag: &str,
        expect_substr: &str,
        inject: impl FnOnce(&mut FaultEngine, &Path),
    ) {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let backend = FaultBackend::new();
        let (tx, rx) = mpsc::channel();
        let sticky = Arc::new(Mutex::new(None));
        let sink = WatchSink::new(tx.clone(), Arc::clone(&sticky));
        let policy: fn(&Path) -> bool = allow_under_allowed;
        let mut engine = Engine::new(backend, root.clone(), PathBuf::new(), policy, sink);
        engine.initialize().unwrap();
        engine.sink.wake_dir();
        inject(&mut engine, &root);
        engine.run_loop();
        assert_eq!(engine.sub_state, SubState::Fatal);

        let watcher = FileWatcher {
            watchers: Vec::new(),
            linux_trees: Vec::new(),
            tx,
            rx,
            sticky_error: sticky,
        };
        assert_eq!(watcher.try_recv(), None);
        assert!(matches!(
            watcher.recv(),
            Err(FilesError::Io { message }) if message.contains(expect_substr)
        ));
        assert!(matches!(
            FileWatcher::recv_timeout(&watcher, Duration::ZERO),
            Err(FilesError::Io { message }) if message.contains(expect_substr)
        ));
    }

    fn fault_event_wd(engine: &FaultEngine, flags: ReadFlags) -> i32 {
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            -1
        } else {
            engine.nodes.values().next().unwrap().wd
        }
    }

    #[test]
    fn linux_watch_fatal_queue_overflow_and_mark_loss_and_unmount_and_io() {
        for (tag, flags, expect_substr) in [
            ("lx-fatal-overflow", ReadFlags::QUEUE_OVERFLOW, "overflow"),
            ("lx-fatal-unmount", ReadFlags::UNMOUNT, "unmounted"),
            ("lx-fatal-ignored", ReadFlags::IGNORED, "unexpected"),
        ] {
            assert_live_fault_sticky_refusal(tag, expect_substr, |engine, _| {
                let target_wd = fault_event_wd(engine, flags);
                engine.backend.injected_events.push_back(RawInotifyEvent {
                    wd: target_wd,
                    flags,
                    cookie: 0,
                    name: None,
                });
            });
        }
        assert_live_fault_sticky_refusal("lx-fatal-poll-io", "os error 5", |engine, _| {
            engine.backend.fail_poll = Some(Errno::IO);
        });
    }

    #[test]
    fn linux_watch_fatal_resource_exhaustion_and_read_io_surface_error() {
        let dir = scratch("lx-fatal-startup-enospc").unwrap();
        let root = dir.canonicalize().unwrap();
        let mut backend = FaultBackend::new();
        backend.fail_add_watch = Some(Errno::NOSPC);
        let (tx, _rx) = mpsc::channel();
        let sticky = Arc::new(Mutex::new(None));
        let mut engine = Engine::new(
            backend,
            root,
            PathBuf::new(),
            allow_under_allowed,
            WatchSink::new(tx, sticky),
        );
        assert!(matches!(engine.initialize(), Err(FilesError::Io { .. })));

        assert_live_fault_sticky_refusal("lx-fatal-live-enospc", "os error 28", |engine, root| {
            let root_wd = engine.nodes.values().next().unwrap().wd;
            fs::create_dir(root.join("live-child")).unwrap();
            engine.backend.fail_add_watch = Some(Errno::NOSPC);
            engine.backend.injected_events.push_back(RawInotifyEvent {
                wd: root_wd,
                flags: ReadFlags::CREATE | ReadFlags::ISDIR,
                cookie: 0,
                name: Some(OsString::from("live-child")),
            });
        });

        assert_live_fault_sticky_refusal("lx-fatal-read-io", "os error 5", |engine, _| {
            engine.backend.fail_read = Some(Errno::IO);
        });
    }

    fn assert_repeat_denial_recovers(engine: &mut RealEngine, locked: &Path) {
        let mut guard = ModeGuard::new();
        for mode in [0o300, 0o400] {
            guard.lock(locked, mode);
            drain_engine(engine);
            assert_eq!(
                node_state_for(engine, "allowed/locked"),
                Some(BranchState::Blocked)
            );
            guard.restore();
            drain_engine(engine);
            assert_eq!(
                node_state_for(engine, "allowed/locked"),
                Some(BranchState::Covered)
            );
            assert_eq!(
                node_state_for(engine, "allowed/locked/nested/deeper"),
                Some(BranchState::Covered)
            );
        }
    }

    #[test]
    fn linux_watch_lifecycle_delete_rename_out_replace_and_repeat_denial() {
        let dir = scratch("lx-lifecycle").unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch("lx-lifecycle-out").unwrap();
        let locked = root.join("allowed/locked");
        let deep = locked.join("nested/deeper");
        let movable = root.join("ordinary/movable");
        let repl = root.join("ordinary/replace-me");
        for path in [&deep, &movable, &repl] {
            fs::create_dir_all(path).unwrap();
        }
        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        assert_repeat_denial_recovers(&mut engine, &locked);

        let moved_outside = outside.join("moved-away");
        fs::rename(&movable, &moved_outside).unwrap();
        drain_engine(&mut engine);
        assert!(node_state_for(&engine, "ordinary/movable").is_none());
        drop(drain_rx(&rx));
        fs::write(moved_outside.join("silent.bin"), b"outside").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), Vec::new());

        fs::remove_dir_all(&repl).unwrap();
        fs::create_dir_all(&repl).unwrap();
        let new_id = dir_dev_ino(&repl);
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "ordinary/replace-me"),
            Some(BranchState::Covered)
        );
        assert!(watched_identities(&engine).contains(&new_id));
        drop(drain_rx(&rx));
        fs::write(repl.join("after-replace.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_ne!(drain_rx(&rx), Vec::new());

        let dest = root.join("ordinary/moved-inside");
        fs::rename(&repl, &dest).unwrap();
        drain_engine(&mut engine);
        assert!(node_state_for(&engine, "ordinary/replace-me").is_none());
        assert_eq!(
            node_state_for(&engine, "ordinary/moved-inside"),
            Some(BranchState::Covered)
        );
    }

    fn run_queued_swap_error(tag: &str, swap: impl FnOnce(&Path, &Path)) -> FilesError {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let sub = root.join("allowed/sub");
        let child = sub.join("sib");
        fs::create_dir_all(&child).unwrap();
        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let child_id = engine
            .nodes
            .iter()
            .find(|(_, n)| n.rel == Path::new("allowed/sub/sib"))
            .map(|(id, _)| *id)
            .unwrap();
        engine.mark_dirty(child_id);
        swap(&sub, &child);
        engine.step_reconciliation().unwrap_err()
    }

    fn assert_strict_root_file_swap_fails() {
        let root_dir = scratch("lx-swap-root-file").unwrap();
        let root_canon = root_dir.canonicalize().unwrap();
        let subroot = root_canon.join("subroot");
        fs::create_dir_all(&subroot).unwrap();
        let (backend, _stop) = RealInotify::new().unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut engine = Engine::new(
            backend,
            root_canon,
            PathBuf::from("subroot"),
            allow_under_allowed,
            WatchSink::new(tx, Arc::new(Mutex::new(None))),
        );
        engine.initialize().unwrap();
        let root_id = engine.root_id.unwrap();
        engine.mark_dirty(root_id);
        fs::remove_dir_all(&subroot).unwrap();
        fs::write(&subroot, b"root-file").unwrap();
        let err_root = engine.step_reconciliation().unwrap_err();
        assert!(matches!(err_root, FilesError::Io { .. }), "{err_root:?}");
    }

    #[test]
    fn linux_watch_rejects_queued_symlink_and_ancestor_file_swaps() {
        let outside = scratch("lx-swap-symlink-out").unwrap();
        fs::create_dir_all(outside.join("leaf")).unwrap();

        let err_leaf = run_queued_swap_error("lx-swap-symlink", |_sub, child| {
            fs::remove_dir_all(child).unwrap();
            symlink(outside.as_ref(), child).unwrap();
        });
        assert!(
            matches!(err_leaf, FilesError::SymlinkRejected { .. }),
            "{err_leaf:?}"
        );

        let err_ancestor = run_queued_swap_error("lx-swap-ancestor", |sub, _child| {
            fs::remove_dir_all(sub).unwrap();
            symlink(outside.as_ref(), sub).unwrap();
        });
        assert!(
            matches!(err_ancestor, FilesError::SymlinkRejected { .. }),
            "{err_ancestor:?}"
        );

        let err_ancestor_file = run_queued_swap_error("lx-swap-ancestor-file", |sub, _child| {
            fs::remove_dir_all(sub).unwrap();
            fs::write(sub, b"regular-file").unwrap();
        });
        assert!(
            matches!(err_ancestor_file, FilesError::Io { .. }),
            "{err_ancestor_file:?}"
        );
        assert_strict_root_file_swap_fails();
    }

    #[test]
    fn linux_watch_access_loss_after_mark_before_enumeration_recovers() {
        let dir = scratch("lx-loss-mid-start").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        fs::create_dir_all(&nested).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        let locked_id = engine
            .nodes
            .iter()
            .find(|(_, n)| n.rel == Path::new("allowed/locked"))
            .map(|(id, _)| *id)
            .unwrap();
        engine.mark_dirty(locked_id);
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        guard.restore();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        drop(drain_rx(&rx));
        fs::write(nested.join("ok.bin"), b"ok").unwrap();
        drain_engine(&mut engine);
        assert_ne!(drain_rx(&rx), Vec::new());
    }
}
