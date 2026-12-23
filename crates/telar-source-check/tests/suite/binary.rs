#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use predicates::prelude::PredicateBooleanExt;
    use predicates::str::contains;
    use std::env::current_exe;
    use std::fs;
    use std::path::Path;
    use telar_scratch::{Scratch, scratch};

    fn repository(name: &str, files: &[(&str, &str)], tracked: &[&str]) -> Scratch {
        let dir = scratch(&format!("source-check-{name}")).unwrap();
        for (path, text) in files {
            let file = dir.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        git(&dir, &["init", "--quiet"]);
        git(&dir, &["config", "--local", "core.fsmonitor", "false"]);
        git(&dir, &[&["add", "--"], tracked].concat());
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .assert()
            .success();
    }

    fn check(dir: &Path) -> Assert {
        Command::cargo_bin("telar-source-check")
            .unwrap()
            .arg(dir)
            .assert()
    }

    #[test]
    fn only_tracked_files_are_read_and_a_clean_tree_passes() {
        let dir = repository(
            "clean",
            &[
                ("a.rs", "fn a() -> &'static str { \"//\" }\n"),
                ("loose.rs", "// not tracked\n"),
            ],
            &["a.rs"],
        );
        check(&dir)
            .code(0)
            .stdout(contains("files: 1 comments: 0"))
            .stdout(contains("temp dirs: 0"))
            .stdout(contains("stray test binaries: 0"));
    }

    #[test]
    fn a_comment_in_any_tracked_source_fails_with_its_file_and_line() {
        let dir = repository(
            "commented",
            &[
                ("src/b.rs", "fn b() {}\n/// doc\n"),
                (".github/probe.sh", "#!/bin/sh\necho ok # said\n"),
                ("target/c.rs", "// built\n"),
            ],
            &["src/b.rs", ".github/probe.sh", "target/c.rs"],
        );
        check(&dir)
            .code(1)
            .stdout(contains("src/b.rs:2: comment"))
            .stdout(contains(".github/probe.sh:2: comment"))
            .stdout(contains("target/c.rs:1: comment"))
            .stdout(contains("files: 3 comments: 3"));
    }

    #[test]
    fn a_temp_dir_in_a_tracked_test_fails_with_its_file_and_line() {
        let dir = repository(
            "stray",
            &[
                (
                    "tests/t.rs",
                    "fn t() {\n    let d = std::env::temp_dir();\n}\n",
                ),
                ("src/s.rs", "fn s() -> &'static str { \"temp_dir\" }\n"),
                (
                    "tests/u.rs",
                    "fn u() {\n    let d = std::env::var_os(\"TMPDIR\");\n    let e = std::env::r#temp_dir();\n}\n",
                ),
            ],
            &["tests/t.rs", "src/s.rs", "tests/u.rs"],
        );
        check(&dir)
            .code(1)
            .stdout(contains(
                "tests/t.rs:2: temp_dir; a test takes its directory from telar_scratch::scratch",
            ))
            .stdout(contains("tests/u.rs:2: reads TMPDIR;"))
            .stdout(contains("tests/u.rs:3: temp_dir;"))
            .stdout(contains("temp dirs: 3"));
    }

    const POLICY: &str = r#"[workspace]
members = ["crates/*", "tools/stray"]

[workspace.dependencies]
js = { package = "rquickjs", version = "0.14" }

[workspace.metadata.dependencies.telar-core]
normal = ["serde"]
dev = ["trybuild"]

[workspace.metadata.dependencies.telar-std]
normal = ["telar-core"]
"#;

    const CORE: &str = r#"[package]
name = "telar-core"

[dependencies]
serde = "1"
telar-std = { path = "../telar-std" }
js.workspace = true

[dev-dependencies]
trybuild = "1"
tempfile = "3"

[build-dependencies]
cc = "1"

[target.'cfg(unix)'.dependencies]
libc = "0.2"
"#;

    const STD: &str = "[package]\nname = \"telar-std\"\n\n[dependencies]\ntelar-core = { path = \"../telar-core\" }\n";

    const STRAY: &str = "[package]\nname = \"stray\"\n";

    #[test]
    fn a_crate_that_depends_on_what_the_policy_does_not_allow_fails_and_the_tree_passes() {
        let files = [
            ("Cargo.toml", POLICY),
            ("crates/telar-core/Cargo.toml", CORE),
            ("crates/telar-core/src/lib.rs", ""),
            ("crates/telar-std/Cargo.toml", STD),
            ("crates/telar-std/src/lib.rs", ""),
            ("tools/stray/Cargo.toml", STRAY),
            ("tools/stray/src/lib.rs", ""),
        ];
        let tracked = files.map(|(path, _)| path);
        let dir = repository("planted", &files, &tracked);
        let breaks = [
            "telar-core has the dev dependency tempfile,",
            "telar-core has the build dependency cc,",
            "telar-core has the normal dependency libc (for cfg(unix)),",
            "telar-core has the normal dependency telar-std,",
            "telar-core has the normal dependency rquickjs (as js),",
        ];
        let planted = breaks.iter().fold(check(&dir).code(1), |assert, line| {
            assert.stdout(contains(format!(
                "crates/telar-core/Cargo.toml: {line} which [workspace.metadata.dependencies] does not allow"
            )))
        });
        planted
            .stdout(contains(
                "tools/stray/Cargo.toml: stray has no entry in [workspace.metadata.dependencies]",
            ))
            .stdout(contains("crates: 3 dependency breaks: 6"));
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        check(Path::new(root))
            .code(0)
            .stdout(contains("crates: 10 dependency breaks: 0"));
    }

    #[test]
    fn a_test_file_that_is_its_own_binary_or_is_never_declared_fails_with_its_fix() {
        let files = [
            ("crates/k/Cargo.toml", STRAY),
            ("crates/k/tests/stray.rs", ""),
            ("crates/k/tests/extra/main.rs", ""),
            ("crates/k/tests/suite/main.rs", "mod a;\nmod helper;\n"),
            ("crates/k/tests/suite/a.rs", ""),
            ("crates/k/tests/suite/b.rs", ""),
            ("crates/k/tests/suite/helper/mod.rs", ""),
            ("crates/k/tests/suite/lost/mod.rs", ""),
            ("crates/k/tests/surface/case.rs", ""),
            ("crates/telar-core/Cargo.toml", STRAY),
            ("crates/telar-core/tests/formal/main.rs", "mod e;\n"),
            ("crates/telar-core/tests/formal/e.rs", ""),
            ("loose/tests/t.rs", ""),
        ];
        let tracked = files.map(|(path, _)| path);
        let dir = repository("binaries", &files, &tracked);
        check(&dir)
            .code(1)
            .stdout(contains("crates/k/tests/stray.rs: a test file is its own binary; move it to crates/k/tests/suite/stray.rs and declare `mod stray;` in crates/k/tests/suite/main.rs"))
            .stdout(contains("crates/k/tests/extra/main.rs: a test directory is its own binary; move its modules to crates/k/tests/suite/ and declare them in crates/k/tests/suite/main.rs"))
            .stdout(contains("crates/k/tests/suite/b.rs: crates/k/tests/suite/main.rs does not declare `mod b;`, so its tests never run; add it"))
            .stdout(contains("crates/k/tests/suite/lost/mod.rs: crates/k/tests/suite/main.rs does not declare `mod lost;`"))
            .stdout(contains("stray test binaries: 4"));
    }

    const DIAGNOSTIC: &str = "crates/k/tests/suite/garden_sample.rs: crates/k/tests/suite/main.rs does not declare `mod garden_sample;`, so its tests never run; add it";

    fn suite(name: &str, main: &str, extra: &[(&str, &str)], tracked: &[&str]) -> Scratch {
        let mut files = vec![
            ("crates/k/Cargo.toml", STRAY),
            ("crates/k/tests/suite/main.rs", main),
        ];
        files.extend_from_slice(extra);
        let mut staged = vec!["crates/k/Cargo.toml", "crates/k/tests/suite/main.rs"];
        staged.extend_from_slice(tracked);
        repository(name, &files, &staged)
    }

    #[test]
    fn an_undeclared_module_is_reported_before_and_after_it_is_added_to_the_index() {
        let files = [("crates/k/tests/suite/garden_sample.rs", "")];
        let dir = suite("fresh", "", &files, &[]);
        let found = |dir: &Path| {
            let out = check(dir).code(1).get_output().stdout.clone();
            String::from_utf8(out)
                .unwrap()
                .lines()
                .filter(|line| line.contains("garden_sample") || line.starts_with("stray"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let fresh = found(&dir);
        assert_eq!(fresh, [DIAGNOSTIC, "stray test binaries: 1"]);
        git(&dir, &["add", "crates/k/tests/suite/garden_sample.rs"]);
        assert_eq!(found(&dir), fresh);
    }

    #[test]
    fn a_new_module_that_is_declared_or_ignored_passes_and_stays_out_of_other_rules() {
        let declared = suite(
            "declared",
            "mod garden_sample;\n",
            &[("crates/k/tests/suite/garden_sample.rs", "// loose\n")],
            &[],
        );
        check(&declared)
            .code(0)
            .stdout(contains("files: 1 comments: 0"))
            .stdout(contains("stray test binaries: 0"));
        let ignored = suite(
            "ignored",
            "",
            &[
                (".gitignore", "garden_sample.rs\n"),
                ("crates/k/tests/suite/garden_sample.rs", ""),
            ],
            &[".gitignore"],
        );
        check(&ignored)
            .code(0)
            .stdout(contains("stray test binaries: 0"));
    }

    #[test]
    fn an_untracked_main_does_not_become_a_source_of_declarations() {
        let dir = repository(
            "untracked-main",
            &[
                ("crates/k/Cargo.toml", STRAY),
                ("crates/k/tests/suite/main.rs", "mod a;\n"),
                ("crates/k/tests/suite/a.rs", ""),
                ("crates/k/tests/other/main.rs", ""),
                ("crates/k/tests/other/b.rs", ""),
            ],
            &[
                "crates/k/Cargo.toml",
                "crates/k/tests/suite/main.rs",
                "crates/k/tests/suite/a.rs",
            ],
        );
        check(&dir)
            .code(0)
            .stdout(contains("stray test binaries: 0"));
    }

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

    fn sample(name: &str, source: &str) -> Scratch {
        let root = Path::new(ROOT);
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let lints = manifest
            .find("[workspace.lints.rust]")
            .and_then(|start| manifest.get(start..))
            .unwrap();
        let workspace = format!("[workspace]\nresolver = \"3\"\nmembers = [\"probe\"]\n\n{lints}");
        let package = "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[lints]\nworkspace = true\n";
        let dir = repository(
            name,
            &[
                ("Cargo.toml", &workspace),
                ("probe/Cargo.toml", package),
                ("probe/src/lib.rs", source),
            ],
            &["Cargo.toml"],
        );
        for config in ["rustfmt.toml", "clippy.toml", "rust-toolchain.toml"] {
            fs::copy(root.join(config), dir.join(config)).unwrap();
        }
        shell(&dir, "cargo generate-lockfile --offline --quiet").success();
        dir
    }

    fn shell(dir: &Path, line: &str) -> Assert {
        let binary = current_exe().unwrap();
        let output = telar_scratch::scratch_in(binary.parent().unwrap(), "probe").unwrap();
        Command::new("sh")
            .arg("-c")
            .arg(line)
            .current_dir(dir)
            .env("CARGO_TARGET_DIR", output.as_os_str())
            .env("CARGO_BUILD_BUILD_DIR", output.as_os_str())
            .assert()
    }

    #[test]
    fn a_format_violation_planted_in_a_copy_fails_fmt_check_and_clean_passes() {
        let clean = "pub fn step(n: usize) -> usize {\n    n.saturating_sub(1)\n}\n";
        let broken = "pub fn step(n:usize)->usize{n.saturating_sub(1)}\n";
        let fmt_check = "cargo fmt --all --check";
        shell(&sample("fmt-clean", clean), fmt_check).success();
        shell(&sample("fmt-broken", broken), fmt_check)
            .code(1)
            .stdout(contains("probe/src/lib.rs"));
    }

    #[test]
    fn planted_lint_violations_fail_clippy_and_clean_passes() {
        let clean = "mod inner {\n    #[must_use]\n    pub const fn step(n: usize) -> usize {\n        n.saturating_sub(1)\n    }\n}\n\npub use inner::step;\n";
        let arithmetic = "#[must_use]\npub const fn step(n: usize) -> usize {\n    n - 1\n}\n";
        let leaked_pub = "mod inner {\n    #[must_use]\n    pub const fn leaked() -> usize {\n        1\n    }\n}\n";
        let clippy = "cargo clippy --workspace --all-targets --locked -- -D warnings";
        shell(&sample("lint-clean", clean), clippy).success();
        shell(&sample("lint-arith", arithmetic), clippy)
            .failure()
            .stderr(contains("probe/src/lib.rs"))
            .stderr(contains("arithmetic_side_effects"));
        shell(&sample("lint-unreachable", leaked_pub), clippy)
            .failure()
            .stderr(contains("probe/src/lib.rs"))
            .stderr(contains("unreachable-pub"));
    }

    #[test]
    fn a_planted_import_cycle_fails_rules_sh() {
        let dir = repository(
            "cycle",
            &[
                (
                    "crates/demo/src/lib.rs",
                    "mod a;\nmod b;\npub fn run() -> usize { a::f() }\n",
                ),
                (
                    "crates/demo/src/a.rs",
                    "use crate::b;\npub(crate) fn f() -> usize { b::g() }\npub(crate) fn h() -> usize { 1 }\n",
                ),
                (
                    "crates/demo/src/b.rs",
                    "use crate::a;\npub(crate) fn g() -> usize { a::h() }\n",
                ),
            ],
            &[
                "crates/demo/src/lib.rs",
                "crates/demo/src/a.rs",
                "crates/demo/src/b.rs",
            ],
        );
        let root = Path::new(ROOT);
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::create_dir_all(dir.join("rules")).unwrap();
        fs::create_dir_all(dir.join("utils")).unwrap();
        fs::copy(root.join("sgconfig.yml"), dir.join("sgconfig.yml")).unwrap();
        fs::copy(root.join("scripts/rules.sh"), dir.join("scripts/rules.sh")).unwrap();
        Command::new("bash")
            .arg(dir.join("scripts/rules.sh"))
            .arg("check")
            .current_dir(&dir)
            .assert()
            .code(1)
            .stdout(contains("in an import cycle of its crate (structural, A4)"));
    }

    fn install_wall_clock_rules(dir: &Path) {
        let root = Path::new(ROOT);
        for sub in ["scripts", "rules", "utils"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for file in [
            "sgconfig.yml",
            "scripts/rules.sh",
            "rules/no-wall-clock-tests.yml",
        ] {
            fs::copy(root.join(file), dir.join(file)).unwrap();
        }
        for entry in fs::read_dir(root.join("utils")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) == Some("yml") {
                fs::copy(&path, dir.join("utils").join(path.file_name().unwrap())).unwrap();
            }
        }
    }

    fn rules_sh(dir: &Path, args: &[&str]) -> Assert {
        Command::new("bash")
            .arg(dir.join("scripts/rules.sh"))
            .args(args)
            .current_dir(dir)
            .assert()
    }

    #[test]
    fn a_planted_watch_recv_timeout_in_a_test_fails_rules_sh_and_names_the_helper() {
        let old_watch_test = "struct WatchPipe { lines: Receiver<Option<String>> }\nimpl WatchPipe {\n    fn next_json(&self) -> String {\n        self.lines.recv_timeout(Duration::from_secs(10)).unwrap().unwrap()\n    }\n}\nfn completion_fast() {\n    let start = Instant::now();\n    assert!(start.elapsed() < Duration::from_millis(300));\n}\n";
        let prod_with_test = "pub fn wait(&self, timeout: Duration) {\n    let _ = self.rx.recv_timeout(timeout);\n}\n#[test]\nfn unrelated_unit_test() {\n    assert_eq!(1, 1);\n}\n";
        let explore_mod = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod unit_checks;\n";
        let out_of_line_mod = "fn helper_wait(rx: &Receiver<()>) {\n    assert!(rx.recv_timeout(std::time::Duration::from_secs(1)).is_ok());\n}\n#[test]\nfn calls_helper() {\n    let (_tx, rx) = channel();\n    helper_wait(&rx);\n}\n";
        let ts_test =
            "import { setTimeout as delay } from \"node:timers/promises\";\nawait delay(50);\n";
        let ts_fake_clock = "const clock = { setTimeout: (cb: () => void, _ms: number) => cb(), setInterval: (cb: () => void, _ms: number) => cb() };\nclock.setTimeout(() => {}, 50);\nclock.setInterval(() => {}, 50);\n";
        let files = [
            ("crates/demo/src/lib.rs", prod_with_test),
            ("crates/demo/src/explore/mod.rs", explore_mod),
            ("crates/demo/src/explore/tests.rs", out_of_line_mod),
            ("crates/demo/src/explore/unit_checks.rs", out_of_line_mod),
            ("crates/demo/tests/suite/watch.rs", old_watch_test),
            ("packages/telar/tests/watch.test.ts", ts_test),
            ("packages/telar/tests/fake_clock.test.ts", ts_fake_clock),
        ];
        let dir = repository("wall-clock-test", &files, &files.map(|(p, _)| p));
        install_wall_clock_rules(&dir);
        rules_sh(&dir, &["check"])
            .code(1)
            .stdout(contains("crates/demo/src/lib.rs").not())
            .stdout(contains("packages/telar/tests/fake_clock.test.ts").not())
            .stdout(contains("crates/demo/src/explore/tests.rs:2:"))
            .stdout(contains("crates/demo/src/explore/unit_checks.rs:2:"))
            .stdout(contains("crates/demo/tests/suite/watch.rs:4:"))
            .stdout(contains("WatchSource"))
            .stdout(contains("watch_case_with_source"))
            .stdout(contains("crates/demo/tests/suite/watch.rs:9:"))
            .stdout(contains("complete_cases_with_stats_in"))
            .stdout(contains("packages/telar/tests/watch.test.ts:1:"))
            .stdout(contains("fake clock"));
    }

    fn commit_baseline(dir: &Path) {
        install_wall_clock_rules(dir);
        rules_sh(dir, &["write"]).success();
        git(dir, &["add", "."]);
        git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "base",
            ],
        );
    }

    #[test]
    fn a_touched_grandfathered_offender_loses_its_waiver_while_untouched_passes() {
        let base_grants = "#[test]\nfn old_wait() {\n    let ready = true;\n    let got = watcher.recv_timeout(Duration::from_secs(5)).unwrap();\n    assert!(ready && got.is_ok());\n}\n#[test]\nfn other_test() {\n    assert_eq!(1, 1);\n}\n";
        let files = [
            ("crates/demo/src/lib.rs", "pub fn ok() {}\n"),
            ("crates/demo/tests/suite/grants.rs", base_grants),
        ];
        let dir = repository("wall-clock-touched", &files, &files.map(|(p, _)| p));
        commit_baseline(&dir);
        let grants = dir.join("crates/demo/tests/suite/grants.rs");
        rules_sh(&dir, &["check", "HEAD"]).success();
        let untouched = base_grants.replace("assert_eq!(1, 1)", "assert_eq!(2, 2)");
        fs::write(&grants, untouched).unwrap();
        rules_sh(&dir, &["check", "HEAD"]).success();
        let line_edit = base_grants.replace(".unwrap()", ".expect(\"expected file event\")");
        fs::write(&grants, line_edit).unwrap();
        rules_sh(&dir, &["check", "HEAD"])
            .code(1)
            .stdout(contains("crates/demo/tests/suite/grants.rs:4:"))
            .stdout(contains("WatchSource"));
        rules_sh(&dir, &["write"]).success();
        rules_sh(&dir, &["check", "HEAD"])
            .code(1)
            .stdout(contains("a list only shrinks"));
        git(
            &dir,
            &["checkout", "--", "rules/no-wall-clock-tests.failures"],
        );
        let test_edit = base_grants.replace("let ready = true;", "let ready = !false;");
        fs::write(&grants, test_edit).unwrap();
        rules_sh(&dir, &["check", "HEAD"])
            .code(1)
            .stdout(contains("crates/demo/tests/suite/grants.rs:4:"))
            .stdout(contains("WatchSource"));
    }

    #[test]
    fn out_of_line_cfg_module_tree_distinguishes_prod_and_nested_test_modules() {
        let lib_rs = "#[cfg(not(test))]\nmod prod;\n#[cfg(any(test, feature = \"bench\"))]\nmod dual;\n#[cfg(test)]\nmod unit {\n    mod inner;\n}\n#[cfg(all(test, unix))]\nmod unix_unit {\n    mod leaf;\n}\n";
        let prod_wait = "pub fn wait(rx: &Receiver<()>) {\n    let _ = rx.recv_timeout(Duration::from_secs(1));\n}\n";
        let test_helper = "fn wait_helper(rx: &Receiver<()>) {\n    assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());\n}\n#[test]\nfn exercises_helper() {\n    let (_tx, rx) = channel();\n    wait_helper(&rx);\n}\n";
        let files = [
            ("crates/demo/src/lib.rs", lib_rs),
            ("crates/demo/src/prod.rs", prod_wait),
            ("crates/demo/src/dual.rs", prod_wait),
            ("crates/demo/src/unit/inner.rs", test_helper),
            ("crates/demo/src/unix_unit/leaf.rs", test_helper),
        ];
        let dir = repository("wall-clock-cfg-tree", &files, &files.map(|(p, _)| p));
        install_wall_clock_rules(&dir);
        rules_sh(&dir, &["check"])
            .code(1)
            .stdout(contains("crates/demo/src/prod.rs").not())
            .stdout(contains("crates/demo/src/dual.rs").not())
            .stdout(contains("crates/demo/src/unit/inner.rs:2:"))
            .stdout(contains("crates/demo/src/unix_unit/leaf.rs:2:"))
            .stdout(contains("WatchSource"));
    }

    #[test]
    fn file_size_ratchet_enforces_limit_ceiling_shrink_and_stale() {
        let big = "fn f() {}\n".repeat(1_005);
        let dir = repository("file-size", &[("src/big.rs", &big)], &["src/big.rs"]);
        check(&dir)
            .code(1)
            .stdout(contains("src/big.rs: 1005 lines exceeds limit 1000"));

        fs::create_dir_all(dir.join("rules")).unwrap();
        let baseline = dir.join("rules/file-size-baseline.json");
        fs::write(&baseline, "{\n  \"src/big.rs\": 1005\n}\n").unwrap();
        check(&dir)
            .code(0)
            .stdout(contains("1 grandfathered, breaks: 0"));

        fs::write(dir.join("src/big.rs"), "fn f() {}\n".repeat(1_006)).unwrap();
        check(&dir)
            .code(1)
            .stdout(contains("exceeds grandfathered ceiling 1005"));

        fs::write(dir.join("src/big.rs"), "fn f() {}\n".repeat(1_002)).unwrap();
        check(&dir)
            .code(1)
            .stdout(contains("shrank from 1005 to 1002"));

        fs::write(dir.join("src/big.rs"), "fn f() {}\n").unwrap();
        check(&dir)
            .code(1)
            .stdout(contains("stale entry src/big.rs"));
    }

    #[test]
    fn file_size_ratchet_refuses_raised_baseline_against_base() {
        let big = "fn f() {}\n".repeat(1_005);
        let dir = repository(
            "file-size-base",
            &[
                ("src/big.rs", &big),
                (
                    "rules/file-size-baseline.json",
                    "{\n  \"src/big.rs\": 1005\n}\n",
                ),
            ],
            &["src/big.rs", "rules/file-size-baseline.json"],
        );
        git(
            &dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "--quiet",
                "-m",
                "base",
            ],
        );

        let check_with_base = || {
            Command::cargo_bin("telar-source-check")
                .unwrap()
                .env("FILE_SIZE_BASE", "HEAD")
                .arg(&*dir)
                .assert()
        };
        let baseline = dir.join("rules/file-size-baseline.json");
        fs::write(dir.join("src/big.rs"), "fn f() {}\n".repeat(1_006)).unwrap();
        fs::write(&baseline, "{\n  \"src/big.rs\": 1006\n}\n").unwrap();
        check_with_base()
            .code(1)
            .stdout(contains("ceiling grew from 1005 to 1006"));

        fs::write(dir.join("src/big.rs"), "fn f() {}\n".repeat(1_002)).unwrap();
        fs::write(&baseline, "{\n  \"src/big.rs\": 1002\n}\n").unwrap();
        check_with_base().code(0);
    }
}
