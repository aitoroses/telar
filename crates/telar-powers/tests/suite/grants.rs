#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::fs;
    use telar_core::world::{Grant, GrantError, GrantIssuer, PowerKind};
    use telar_powers::clock::ClockPower;
    use telar_powers::files::{FilesError, FilesPower};
    use telar_powers::network::NetworkPower;
    use telar_powers::process::ProcessPower;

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

    #[test]
    fn files_watch_enforces_root_containment_and_observes_sqlite_wal() {
        let dir = telar_scratch::scratch("files-watch").unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();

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
            watcher.add_dir_json(&files, "../outside").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            watcher.add_dir_json(&files, "missing-subdir").unwrap_err(),
            FilesError::NotFound { .. }
        ));
        let state_dir = telar_scratch::scratch("files-watch-state").unwrap();
        fs::create_dir_all(state_dir.join("roots")).unwrap();
        let state_kind = PowerKind::Files {
            root: state_dir.to_str().unwrap().to_owned(),
        };
        let state_grant = GrantIssuer::new(vec![state_kind.clone()])
            .issue(state_kind)
            .unwrap();
        let state_files = FilesPower::from_grant(state_grant).unwrap();
        watcher.add_dir_json(&state_files, ".").unwrap();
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
}
