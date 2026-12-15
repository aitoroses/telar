#[cfg(test)]
mod tests {
    use super::super::super::cursor::{CursorOp, DenialContext, classify_denial};
    use super::super::backend::{InotifyBackend, RawInotifyEvent};
    use super::super::engine::Engine;
    use super::super::linux_test::tests::{
        ModeGuard, RecordingBackend, allow_under_allowed, dir_dev_ino, drain_engine, drain_rx,
        real_engine, watched_identities,
    };
    use super::super::{WatchSignal, WatchSink};
    use rustix::fs::inotify::ReadFlags;
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use telar_scratch::scratch;

    fn assert_all_marked(
        watched: &BTreeSet<(u64, u64)>,
        required: &[PathBuf],
    ) -> Result<(), String> {
        for path in required {
            let id = dir_dev_ino(path);
            if !watched.contains(&id) {
                return Err(format!("missing mark for {}", path.display()));
            }
        }
        Ok(())
    }

    fn verify_fixture_denial(locked: &Path, nested: &Path, mode: u32) -> Result<(), String> {
        if !locked.is_dir() {
            return Err(String::from("missing fixture locked dir"));
        }
        if mode == 0o400 {
            if fs::read_dir(locked).is_err() {
                return Err(String::from("0400 dir unexpectedly unreadable"));
            }
            match fs::symlink_metadata(nested) {
                Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(()),
                other => Err(format!("expected 0400 PermissionDenied, got {other:?}")),
            }
        } else {
            match fs::read_dir(locked) {
                Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(()),
                other => Err(format!("expected 0300 PermissionDenied, got {other:?}")),
            }
        }
    }

    #[test]
    fn linux_watch_control_queue_truncation_after_256_is_detected() {
        let dir = scratch("ctl-trunc-256").unwrap();
        let root = dir.canonicalize().unwrap();
        let burst = root.join("allowed/burst");
        fs::create_dir_all(&burst).unwrap();
        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();

        let mut dirs = Vec::with_capacity(300);
        for i in 1..=300 {
            let sub = burst.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        drain_engine(&mut engine);

        let full_watched = watched_identities(&engine);
        assert!(assert_all_marked(&full_watched, &dirs).is_ok());

        let mut truncated = full_watched;
        for dropped in dirs.iter().skip(256) {
            truncated.remove(&dir_dev_ino(dropped));
        }
        let err = assert_all_marked(&truncated, &dirs).unwrap_err();
        assert!(err.contains("d257"), "{err}");
    }

    #[test]
    fn linux_watch_control_erased_typed_denial_is_detected() {
        let rel = Path::new("allowed");
        let name = OsStr::new("locked");
        let typed = classify_denial(
            &DenialContext {
                op: CursorOp::OpenDir,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::PermissionDenied,
            },
            || true,
            &allow_under_allowed,
        );
        assert!(typed.is_some());

        let erased = classify_denial(
            &DenialContext {
                op: CursorOp::OpenDir,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::Other,
            },
            || true,
            &allow_under_allowed,
        );
        assert!(erased.is_none());

        let unsearchable_parent = classify_denial(
            &DenialContext {
                op: CursorOp::EntryMetadata,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::PermissionDenied,
            },
            || false,
            &allow_under_allowed,
        );
        assert!(unsearchable_parent.is_none());
    }

    #[test]
    fn linux_watch_control_no_descent_below_0400_mark_is_detected() {
        let dir = scratch("ctl-0400-descent").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        let deeper = nested.join("deeper");
        fs::create_dir_all(&deeper).unwrap();
        let locked_id = dir_dev_ino(&locked);
        let nested_id = dir_dev_ino(&nested);
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        verify_fixture_denial(&locked, &nested, 0o400).unwrap();

        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let before = watched_identities(&engine);
        assert!(before.contains(&locked_id));
        assert!(!before.contains(&nested_id));

        guard.restore();
        let required = vec![locked, nested, deeper];
        let stale_fault_err = assert_all_marked(&before, &required).unwrap_err();
        assert!(stale_fault_err.contains("nested"), "{stale_fault_err}");

        drain_engine(&mut engine);
        let after = watched_identities(&engine);
        assert!(assert_all_marked(&after, &required).is_ok());
    }

    #[test]
    fn linux_watch_control_omitted_d300_mark_is_detected() {
        let dir = scratch("ctl-omit-d300").unwrap();
        let root = dir.canonicalize().unwrap();
        let burst = root.join("ordinary/burst");
        fs::create_dir_all(&burst).unwrap();
        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();

        let mut dirs = Vec::with_capacity(300);
        for i in 1..=300 {
            let sub = burst.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        drain_engine(&mut engine);

        let full = watched_identities(&engine);
        assert!(assert_all_marked(&full, &dirs).is_ok());

        let mut omitted = full;
        omitted.remove(&dir_dev_ino(&burst.join("d300")));
        let err = assert_all_marked(&omitted, &dirs).unwrap_err();
        assert!(err.contains("d300"), "{err}");
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum WakeProduced {
        No,
        Yes,
    }

    struct DispatchedRecord {
        event: RawInotifyEvent,
        woke: WakeProduced,
    }

    fn assert_causal_probe_crossing(
        steps: &[DispatchedRecord],
        expected_wd: Option<i32>,
        probe_name: &OsStr,
        observed_bytes: u64,
        budget_bytes: u64,
    ) -> Result<(), String> {
        let Some(wd) = expected_wd else {
            return Err(String::from("missing watch descriptor for probe directory"));
        };
        if observed_bytes <= budget_bytes {
            return Err(String::from("probe write did not cross disk budget"));
        }
        let mut saw_matching_wake = false;
        for step in steps {
            let is_probe = step.event.wd == wd
                && step
                    .event
                    .flags
                    .intersects(ReadFlags::MODIFY | ReadFlags::ATTRIB)
                && step.event.name.as_deref() == Some(probe_name);
            if !is_probe && step.woke == WakeProduced::Yes {
                return Err(String::from("unrelated event supplied the consumer wake"));
            }
            if is_probe && step.woke == WakeProduced::Yes {
                saw_matching_wake = true;
            }
        }
        if !saw_matching_wake {
            return Err(String::from(
                "probe event did not directly produce a consumer wake",
            ));
        }
        Ok(())
    }

    type RecordingEngine = Engine<RecordingBackend, fn(&Path) -> bool>;

    fn wd_for_rel(engine: &RecordingEngine, rel: &str) -> Option<i32> {
        engine
            .nodes
            .values()
            .find(|n| n.rel == Path::new(rel))
            .map(|n| n.wd)
    }

    fn dispatch_with_wake_trace(
        engine: &mut RecordingEngine,
        rx: &mpsc::Receiver<WatchSignal>,
    ) -> Vec<DispatchedRecord> {
        let mut trace = Vec::new();
        while let Some(ev) = engine.backend.try_read_event().unwrap() {
            engine.handle_raw_event(&ev).unwrap();
            let woke = if drain_rx(rx).is_empty() {
                WakeProduced::No
            } else {
                WakeProduced::Yes
            };
            trace.push(DispatchedRecord { event: ev, woke });
        }
        drain_engine(engine);
        trace
    }

    fn swallow_probe_events_without_dispatch(
        engine: &mut RecordingEngine,
    ) -> Vec<DispatchedRecord> {
        let mut dropped = Vec::new();
        while let Some(ev) = engine.backend.try_read_event().unwrap() {
            dropped.push(DispatchedRecord {
                event: ev,
                woke: WakeProduced::No,
            });
        }
        dropped
    }

    fn assert_dropped_probe_with_late_sibling_fails(
        engine: &mut RecordingEngine,
        rx: &mpsc::Receiver<WatchSignal>,
        deeper: &Path,
        sibling: &Path,
        deeper_wd: Option<i32>,
    ) {
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(deeper.join("probe.bin"))
            .unwrap();
        probe.set_len(1_000_000).unwrap();
        let mut trace = swallow_probe_events_without_dispatch(engine);
        assert!(
            trace.iter().any(|rec| Some(rec.event.wd) == deeper_wd
                && rec.event.name.as_deref() == Some(OsStr::new("probe.bin"))),
            "expected real kernel events from probe set_len before swallowing"
        );
        assert_eq!(drain_rx(rx), Vec::new());

        let observed = fs::metadata(deeper.join("probe.bin")).unwrap().len();
        let err_dropped = assert_causal_probe_crossing(
            &trace,
            deeper_wd,
            OsStr::new("probe.bin"),
            observed,
            500_000,
        )
        .unwrap_err();
        assert!(
            err_dropped.contains("did not directly produce"),
            "{err_dropped}"
        );

        fs::write(sibling.join("late-after-drop.bin"), b"noise").unwrap();
        let sibling_trace = dispatch_with_wake_trace(engine, rx);
        assert!(
            sibling_trace
                .iter()
                .any(|rec| rec.woke == WakeProduced::Yes),
            "expected sibling write to supply a real wake"
        );
        trace.extend(sibling_trace);
        let err_late = assert_causal_probe_crossing(
            &trace,
            deeper_wd,
            OsStr::new("probe.bin"),
            observed,
            500_000,
        )
        .unwrap_err();
        assert!(err_late.contains("unrelated event supplied"), "{err_late}");

        probe.set_len(0).unwrap();
        drop(probe);
        drain_engine(engine);
        drop(drain_rx(rx));
    }

    fn assert_probe_set_len_passes(
        engine: &mut RecordingEngine,
        rx: &mpsc::Receiver<WatchSignal>,
        deeper: &Path,
        deeper_wd: Option<i32>,
    ) {
        assert!(!engine.has_pending_work());
        assert_eq!(drain_rx(rx), Vec::new());
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(deeper.join("probe.bin"))
            .unwrap();
        probe.set_len(1_000_000).unwrap();
        let trace = dispatch_with_wake_trace(engine, rx);
        let observed = fs::metadata(deeper.join("probe.bin")).unwrap().len();
        assert!(
            assert_causal_probe_crossing(
                &trace,
                deeper_wd,
                OsStr::new("probe.bin"),
                observed,
                500_000,
            )
            .is_ok()
        );
        drop(probe);
        assert!(assert_all_marked(&watched_identities(engine), &[deeper.to_path_buf()]).is_ok());
    }

    #[test]
    fn linux_watch_control_late_unrelated_event_cannot_satisfy_causal_oracle() {
        let dir = scratch("ctl-late-unrelated").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let deeper = locked.join("nested/deeper");
        let sibling = root.join("allowed/sibling");
        fs::create_dir_all(&deeper).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        File::create(deeper.join("probe.bin")).unwrap();

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);
        verify_fixture_denial(&locked, &deeper, 0o300).unwrap();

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
        drop(drain_rx(&rx));

        let deeper_rel = "allowed/locked/nested/deeper";
        fs::write(sibling.join("late-unrelated.bin"), b"noise").unwrap();
        let before_trace = dispatch_with_wake_trace(&mut engine, &rx);
        let err_before = assert_causal_probe_crossing(
            &before_trace,
            wd_for_rel(&engine, deeper_rel),
            OsStr::new("probe.bin"),
            1_000_000,
            500_000,
        )
        .unwrap_err();
        assert!(
            err_before.contains("missing watch descriptor"),
            "{err_before}"
        );

        guard.restore();
        drain_engine(&mut engine);
        drop(drain_rx(&rx));
        let deeper_wd = wd_for_rel(&engine, deeper_rel);
        assert!(deeper_wd.is_some());

        assert_dropped_probe_with_late_sibling_fails(
            &mut engine,
            &rx,
            &deeper,
            &sibling,
            deeper_wd,
        );
        assert_probe_set_len_passes(&mut engine, &rx, &deeper, deeper_wd);
    }

    #[test]
    fn linux_watch_control_missing_fixture_and_ineffective_denial_are_detected() {
        let dir = scratch("ctl-missing-fixture").unwrap();
        let missing = dir.join("does-not-exist");
        let nested = missing.join("nested");
        assert!(verify_fixture_denial(&missing, &nested, 0o300).is_err());

        let open = dir.join("open");
        let open_nested = open.join("nested");
        fs::create_dir_all(&open_nested).unwrap();
        assert!(verify_fixture_denial(&open, &open_nested, 0o300).is_err());
        assert!(verify_fixture_denial(&open, &open_nested, 0o400).is_err());

        let mut guard = ModeGuard::new();
        guard.lock(&open, 0o300);
        assert!(verify_fixture_denial(&open, &open_nested, 0o300).is_ok());
        guard.restore();
        guard.lock(&open, 0o400);
        assert!(verify_fixture_denial(&open, &open_nested, 0o400).is_ok());
    }
}
