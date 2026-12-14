#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::fs;
    use telar_core::world::{Grant, GrantError, GrantIssuer, PowerKind};
    use telar_powers::clock::ClockPower;
    use telar_powers::files::{FilesError, FilesPower};
    use telar_powers::network::NetworkPower;
    use telar_powers::process::ProcessPower;
    use telar_scratch::Scratch;

    #[test]
    fn powers_cannot_be_constructed_without_a_grant() {
        trybuild::TestCases::new().compile_fail("tests/grants/*.rs");
    }

    #[test]
    fn each_power_accepts_only_its_own_grant() {
        let files_kind = PowerKind::Files {
            root: String::from("/granted"),
        };
        let process_kind = PowerKind::Process {
            allowed_execs: Vec::new(),
        };
        let network_kind = PowerKind::Network {
            allowed_origins: Vec::new(),
        };
        let issuer = GrantIssuer::new(vec![
            PowerKind::Clock,
            files_kind.clone(),
            network_kind.clone(),
            process_kind.clone(),
        ]);
        let clock = issuer.issue(PowerKind::Clock).unwrap();
        let files = issuer.issue(files_kind).unwrap();
        let network = issuer.issue(network_kind).unwrap();
        let process = issuer.issue(process_kind.clone()).unwrap();

        assert_eq!(
            GrantIssuer::new(Vec::new())
                .issue(process_kind.clone())
                .unwrap_err(),
            GrantError::NotGranted { kind: process_kind }
        );
        assert_eq!(
            ClockPower::from_grant(clock.clone()).unwrap().grant(),
            &clock
        );
        assert_eq!(
            FilesPower::from_grant(files.clone()).unwrap().grant(),
            &files
        );
        assert_eq!(
            NetworkPower::from_grant(network.clone()).unwrap().grant(),
            &network
        );
        assert_eq!(
            ProcessPower::from_grant(process.clone()).unwrap().grant(),
            &process
        );
        assert_wrong_powers(files, network, clock, process);
    }

    fn assert_wrong_powers(files: Grant, network: Grant, clock: Grant, process: Grant) {
        let files_kind = files.kind().clone();
        let process_kind = process.kind().clone();
        assert_eq!(
            ProcessPower::from_grant(files).unwrap_err(),
            GrantError::WrongPower {
                expected: process_kind.clone(),
                actual: files_kind,
            }
        );
        assert_eq!(
            FilesPower::from_grant(network).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Files {
                    root: String::new(),
                },
                actual: PowerKind::Network {
                    allowed_origins: Vec::new(),
                },
            }
        );
        assert_eq!(
            NetworkPower::from_grant(clock).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Network {
                    allowed_origins: Vec::new(),
                },
                actual: PowerKind::Clock,
            }
        );
        assert_eq!(
            ClockPower::from_grant(process).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Clock,
                actual: process_kind,
            }
        );
    }

    fn granted_files(tag: &str) -> (Scratch, FilesPower) {
        let dir = telar_scratch::scratch(tag).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        (dir, FilesPower::from_grant(grant).unwrap())
    }

    #[test]
    fn files_watch_enforces_root_containment_and_observes_sqlite_wal() {
        let (_dir, files) = granted_files("files-watch");

        assert!(matches!(
            files.watch("../escape.sqlite").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            files.watch("/etc/passwd").unwrap_err(),
            FilesError::PathEscape { .. }
        ));

        let mut watcher = files.watch("trail.sqlite").unwrap();
        files.write_string("trail.sqlite-wal", "wal-frame").unwrap();
        let got = watcher.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(got.is_some(), "expected WAL write to wake watcher");

        assert!(matches!(
            watcher.add_dir_json(&files, "../outside", &[]).unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            watcher
                .add_dir_json(&files, "missing-subdir", &[])
                .unwrap_err(),
            FilesError::NotFound { .. }
        ));
        let (state_dir, state_files) = granted_files("files-watch-state");
        fs::create_dir_all(state_dir.join("roots")).unwrap();
        watcher
            .add_dir_json(&state_files, ".", &["turns", "seats"])
            .unwrap();
        while watcher.try_recv().is_some() {}
        state_files.write_string("roots/nested.json", "{}").unwrap();
        state_files.write_string("host.log", "line\n").unwrap();
        state_files
            .replace_string("last-pass.json", "{\"at\":1}\n")
            .unwrap();
        let state_got = watcher.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            state_got.is_some(),
            "expected top-level JSON write to wake watcher"
        );
    }

    #[test]
    fn files_dirty_watcher_coalesces_many_writes_into_one_flag() {
        use std::thread;

        let (_dir, files) = granted_files("files-watch-dirty");
        files.write_string("history.jsonl", "seed\n").unwrap();
        let dirty = files.watch_dirty("history.jsonl").unwrap();
        let queue = files.watch("history.jsonl").unwrap();
        let _was = dirty.take();
        while queue.try_recv().is_some() {}
        for i in 0..64 {
            files
                .append_string("history.jsonl", &format!("line-{i}\n"))
                .unwrap();
        }
        queue.recv().unwrap();
        while !dirty.take() {
            thread::yield_now();
        }
        assert!(
            !dirty.take(),
            "second take is immediately clean with no queued backlog"
        );
        assert!(
            files.watch_dirty("../escape.jsonl").is_err(),
            "watch_dirty rejects path escape"
        );
    }

    #[test]
    fn files_watcher_add_tree_wakes_on_non_json_shm_and_nested_files() {
        let (_share_dir, share_files) = granted_files("files-watch-tree-share");
        let (state_dir, state_files) = granted_files("files-watch-tree-state");
        share_files.write_string("trail.sqlite", "init").unwrap();
        fs::create_dir_all(state_dir.join("roots/work")).unwrap();

        let mut watcher = share_files.watch("trail.sqlite").unwrap();
        assert!(matches!(
            watcher.add_tree(&state_files, "../outside").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        watcher.add_tree(&state_files, ".").unwrap();
        while watcher.try_recv().is_some() {}

        state_files.append_string("host.log", "line\n").unwrap();
        assert!(
            watcher
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_some(),
            "expected host.log append to wake tree watcher"
        );
        while watcher.try_recv().is_some() {}

        state_files.write_string("payload-shm", "bytes").unwrap();
        assert!(
            watcher
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_some(),
            "expected -shm file write to wake tree watcher"
        );
        while watcher.try_recv().is_some() {}

        state_files
            .write_string("roots/work/blob.bin", "payload")
            .unwrap();
        assert!(
            watcher
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_some(),
            "expected nested file write to wake tree watcher"
        );
    }

    #[test]
    fn files_watcher_add_tree_does_not_follow_symlinks_outside_root() {
        use std::os::unix::fs::symlink;
        use std::path::Path;

        let (_share_dir, share_files) = granted_files("files-watch-tree-sym-share");
        let (state_dir, state_files) = granted_files("files-watch-tree-sym-state");
        let outside = telar_scratch::scratch("files-watch-tree-outside").unwrap();
        let outside_file = outside.join("target.txt");
        fs::write(&outside_file, "before").unwrap();
        share_files.write_string("trail.sqlite", "init").unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        symlink(Path::new("/"), state_dir.join("loop")).unwrap();
        symlink(&outside, state_dir.join("outside-link")).unwrap();
        symlink(&outside_file, state_dir.join("outside-file-link")).unwrap();
        symlink(outside.join("missing.txt"), state_dir.join("dangling")).unwrap();

        let mut watcher = share_files.watch("trail.sqlite").unwrap();
        watcher.add_tree(&state_files, ".").unwrap();
        while watcher.try_recv().is_some() {}

        fs::write(&outside_file, "outside-file").unwrap();
        fs::write(outside.join("external.txt"), "outside-dir").unwrap();
        assert!(
            watcher
                .recv_timeout(Duration::from_millis(250))
                .unwrap()
                .is_none(),
            "writes to symlinked outside targets must not wake tree watcher"
        );

        state_files.write_string("inside.txt", "ok").unwrap();
        assert!(
            watcher
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .is_some(),
            "expected in-root write to wake tree watcher"
        );
    }
}
