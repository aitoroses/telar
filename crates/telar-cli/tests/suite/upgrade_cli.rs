#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Output, Stdio};
    use std::time::Duration;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scratch::{Scratch, scratch, wait_until};

    const NEXT: &str = "9.9.9";
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/upgrade/installation.mjs"
    );

    struct Home {
        root: Scratch,
        bin: PathBuf,
        team: PathBuf,
    }

    struct Fake<'a> {
        reports: &'a str,
        version_exit: u8,
        check_exit: u8,
        replay_exit: u8,
    }

    const GOOD: Fake<'static> = Fake {
        reports: NEXT,
        version_exit: 0,
        check_exit: 0,
        replay_exit: 0,
    };

    impl Home {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let bin = root.join("bin/telar");
            fs::create_dir_all(root.join("bin")).unwrap();
            if fs::hard_link(env!("CARGO_BIN_EXE_telar"), &bin).is_err() {
                fs::copy(env!("CARGO_BIN_EXE_telar"), &bin).unwrap();
            }
            let team = root.join("team");
            fs::create_dir_all(&team).unwrap();
            Self { root, bin, team }
        }

        #[expect(
            clippy::disallowed_methods,
            reason = "runs the copied telar binary that upgrade replaces"
        )]
        fn command(&self, cwd: &Path, args: &[&str]) -> Command {
            let mut cmd = Command::new(&self.bin);
            cmd.args(args)
                .current_dir(cwd)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", self.root.join("c"))
                .env("XDG_DATA_HOME", self.root.join("d"))
                .env("XDG_STATE_HOME", self.root.join("s"))
                .env("XDG_CACHE_HOME", self.root.join("k"));
            cmd
        }

        fn telar(&self, args: &[&str]) -> Output {
            self.command(&self.root, args).output().unwrap()
        }

        fn add_instance(&self) {
            fs::copy(FIXTURE, self.team.join("installation.mjs")).unwrap();
            let init = self
                .command(&self.team, &["init", "./installation.mjs"])
                .output()
                .unwrap();
            assert!(init.status.success(), "{init:?}");
            let resume = self
                .command(&self.team, &["resume", "fixture"])
                .output()
                .unwrap();
            assert!(resume.status.success(), "{resume:?}");
            let config = self.team.join("telar.config.ts");
            let text = fs::read_to_string(&config).unwrap().replace(
                "  name: \"fixture\",\n",
                "  name: \"fixture\",\n  pollIntervalMs: 50,\n",
            );
            fs::write(&config, text).unwrap();
        }

        fn host_once(&self) {
            let out = self
                .command(&self.team, &["host", "--once"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }

        fn spawn(&self, cwd: &Path, args: &[&str]) -> Hosted {
            let child = self
                .command(cwd, args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            Hosted(child)
        }

        fn seed_release(&self, fake: &Fake<'_>, sha_of: Option<&[u8]>) {
            let stage = self.root.join("stage");
            fs::create_dir_all(&stage).unwrap();
            let script = format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) echo \"telar {}\"; exit {} ;;\ncheck) echo '{{\"instances\":[{{\"instance\":\"fixture\",\"ok\":false}}]}}'; exit {} ;;\n-i) echo \"replay of $2 broke\" >&2; exit {} ;;\nhost) printf '{{\"lastPassAt\":99999999999999,\"version\":\"{NEXT}\"}}' >\"$XDG_STATE_HOME/telar/fixture/last-pass.json\" ;;\nesac\n",
                fake.reports, fake.version_exit, fake.check_exit, fake.replay_exit
            );
            write_executable(&stage.join("telar"), &script);
            let asset = format!("telar-{}.tar.gz", target());
            let dir = self.root.join(format!("k/telar/releases/telar/v{NEXT}"));
            fs::create_dir_all(&dir).unwrap();
            #[expect(
                clippy::disallowed_methods,
                reason = "packs the local release fixture the way release.yml does"
            )]
            let packed = Command::new("tar")
                .arg("-C")
                .arg(&stage)
                .arg("-czf")
                .arg(dir.join(&asset))
                .arg("telar")
                .status()
                .unwrap();
            assert!(packed.success());
            let tarball = fs::read(dir.join(&asset)).unwrap();
            let sum = sha256_bytes_hex(sha_of.unwrap_or(&tarball));
            fs::write(
                dir.join(format!("{asset}.sha256")),
                format!("{sum}  {asset}\n"),
            )
            .unwrap();
        }

        fn bin_bytes(&self) -> Vec<u8> {
            fs::read(&self.bin).unwrap()
        }
    }

    struct Hosted(Child);

    impl Drop for Hosted {
        fn drop(&mut self) {
            drop(self.0.kill());
            drop(self.0.wait());
        }
    }

    fn write_executable(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn target() -> &'static str {
        if cfg!(target_os = "macos") {
            "aarch64-apple-darwin"
        } else if cfg!(target_arch = "aarch64") {
            "aarch64-unknown-linux-musl"
        } else {
            "x86_64-unknown-linux-musl"
        }
    }

    fn refusal(out: &Output) -> Value {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        parse_refusal(&out.stdout)
    }

    fn refuses_and_keeps_bin(home: &Home, code: &str) -> Value {
        let before = home.bin_bytes();
        let err = refusal(&home.telar(&["upgrade", NEXT]));
        assert_eq!(err["code"], code, "{err}");
        assert!(home.bin_bytes() == before, "bin changed after {code}");
        err
    }

    fn tree(root: &Path) -> Vec<(PathBuf, u64)> {
        let mut out = Vec::new();
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            out.push((path.clone(), meta.mtime_nsec().unsigned_abs()));
            if meta.is_dir() {
                out.extend(tree(&path));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn upgrade_to_the_running_version_writes_nothing() {
        let home = Home::new("upgrade-same");
        home.add_instance();
        let current = env!("CARGO_PKG_VERSION");
        let before = tree(&home.root);
        for arg in [current.to_owned(), format!("v{current}")] {
            let out = home.telar(&["upgrade", &arg]);
            assert!(out.status.success(), "{out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert_eq!(text, format!("telar {current} is already installed\n"));
        }
        assert_eq!(tree(&home.root), before);
    }

    #[test]
    fn upgrade_refuses_a_tarball_whose_sha256_does_not_match() {
        let home = Home::new("upgrade-sha");
        home.seed_release(&GOOD, Some(b"another tarball"));
        refuses_and_keeps_bin(&home, "UPGRADE_CHECKSUM");
    }

    #[test]
    fn upgrade_refuses_a_binary_that_reports_another_version() {
        let home = Home::new("upgrade-mismatch");
        let fake = Fake {
            reports: "9.9.8",
            ..GOOD
        };
        home.seed_release(&fake, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_VERSION_MISMATCH");
        assert!(err["message"].as_str().unwrap().contains("telar 9.9.8"));
    }

    #[test]
    fn upgrade_refuses_a_binary_whose_version_probe_fails() {
        let home = Home::new("upgrade-probe-exit");
        let fake = Fake {
            version_exit: 23,
            ..GOOD
        };
        home.seed_release(&fake, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_VERSION_MISMATCH");
        assert!(err["message"].as_str().unwrap().contains("exited 23"));
    }

    #[test]
    fn upgrade_stops_when_the_new_binary_fails_check_all() {
        let home = Home::new("upgrade-check");
        home.add_instance();
        let fake = Fake {
            check_exit: 1,
            ..GOOD
        };
        home.seed_release(&fake, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_CHECK_FAILED");
        assert!(err["message"].as_str().unwrap().contains("fixture"));
    }

    #[test]
    fn upgrade_stops_when_the_new_binary_fails_to_replay_an_instance() {
        let home = Home::new("upgrade-replay");
        home.add_instance();
        home.host_once();
        let fake = Fake {
            replay_exit: 1,
            ..GOOD
        };
        home.seed_release(&fake, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_REPLAY_FAILED");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains("replay of fixture broke"), "{message}");
    }

    #[test]
    fn upgrade_stops_when_the_new_binary_fails_to_replay_a_paused_instance() {
        let home = Home::new("upgrade-replay-paused");
        home.add_instance();
        home.host_once();
        let paused = home.telar(&["pause", "fixture"]);
        assert!(paused.status.success(), "{paused:?}");
        let fake = Fake {
            replay_exit: 1,
            ..GOOD
        };
        home.seed_release(&fake, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_REPLAY_FAILED");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains("replay of fixture broke"), "{message}");
    }

    #[test]
    fn upgrade_stops_when_it_cannot_tell_whether_a_host_is_running() {
        let home = Home::new("upgrade-lock-probe");
        home.add_instance();
        home.host_once();
        let lock = home.root.join("s/telar/fixture/host.lock");
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o000)).unwrap();
        home.seed_release(&GOOD, None);
        let err = refuses_and_keeps_bin(&home, "UPGRADE_SWAP");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains("host of fixture"), "{message}");
    }

    #[test]
    fn upgrade_confirms_the_pass_of_a_host_that_was_running_at_the_swap() {
        let home = Home::new("upgrade-host-pass");
        home.add_instance();
        let _host = home.spawn(&home.team, &["host"]);
        let last_pass = home.root.join("s/telar/fixture/last-pass.json");
        wait_until(Duration::from_secs(20), "a host pass", || {
            last_pass.exists()
        })
        .unwrap();
        home.seed_release(&GOOD, None);
        let out = home.telar(&["upgrade", NEXT]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let current = env!("CARGO_PKG_VERSION");
        assert!(
            text.ends_with(&format!("UPGRADED {current} -> {NEXT}\n")),
            "{text}"
        );
    }

    #[test]
    fn upgrade_renames_the_verified_binary_over_the_running_one() {
        let home = Home::new("upgrade-swap");
        home.seed_release(&GOOD, None);
        let inode = fs::metadata(&home.bin).unwrap().ino();
        let out = home.telar(&["upgrade", &format!("v{NEXT}")]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let current = env!("CARGO_PKG_VERSION");
        assert!(
            text.contains(&format!("INSTALLED telar {NEXT} at ")),
            "{text}"
        );
        assert!(
            text.contains(&format!("UPGRADED {current} -> {NEXT}; no host is running")),
            "{text}"
        );
        assert_ne!(fs::metadata(&home.bin).unwrap().ino(), inode);
        let version = home.telar(&["--version"]);
        assert_eq!(String::from_utf8(version.stdout).unwrap(), "telar 9.9.9\n");
    }

    fn replace_with_recorder(home: &Home) -> PathBuf {
        let argv = home.root.join("argv");
        let next = home.root.join("bin/telar.next");
        let script = format!("#!/bin/sh\necho \"$*\" >>{}\n", argv.display());
        write_executable(&next, &script);
        fs::rename(&next, &home.bin).unwrap();
        argv
    }

    fn reexecs_with_same_argv(args: &[&str]) {
        let home = Home::new("upgrade-reexec");
        home.add_instance();
        let cwd = if args.contains(&"--all") {
            &*home.root
        } else {
            &home.team
        };
        let _host = home.spawn(cwd, args);
        let last_pass = home.root.join("s/telar/fixture/last-pass.json");
        wait_until(Duration::from_secs(20), "a host pass", || {
            last_pass.exists()
        })
        .unwrap();
        let record: Value = serde_json::from_str(&fs::read_to_string(&last_pass).unwrap()).unwrap();
        assert_eq!(record["version"], env!("CARGO_PKG_VERSION"));
        let recorded = replace_with_recorder(&home);
        wait_until(Duration::from_secs(20), "the re-exec", || {
            fs::read_to_string(&recorded).is_ok_and(|text| text.ends_with('\n'))
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(&recorded).unwrap(),
            format!("{}\n", args.join(" "))
        );
    }

    #[test]
    fn upgrade_host_reexecs_its_replaced_binary_with_the_same_argv() {
        reexecs_with_same_argv(&["host"]);
    }

    #[test]
    fn upgrade_host_all_reexecs_its_replaced_binary_with_the_same_argv() {
        reexecs_with_same_argv(&["host", "--all"]);
    }
}
