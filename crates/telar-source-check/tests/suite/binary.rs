#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use predicates::str::contains;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    fn workspace_root() -> PathBuf {
        let manifest = env::var_os("CARGO_MANIFEST_DIR")
            .map_or_else(|| env::current_dir().unwrap(), PathBuf::from);
        manifest
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .to_path_buf()
    }

    fn repository(name: &str, files: &[(&str, &str)], tracked: &[&str]) -> Scratch {
        let dir = scratch(&format!("source-check-{name}")).unwrap();
        for (path, text) in files {
            let file = dir.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        git(&dir, &["init", "--quiet"]);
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
        let root = workspace_root();
        check(&root)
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

    fn sample(name: &str, source: &str) -> Scratch {
        let root = workspace_root();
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
        Command::new("sh")
            .arg("-c")
            .arg(line)
            .current_dir(dir)
            .env("CARGO_TARGET_DIR", dir.join("target"))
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
        let root = workspace_root();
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

    #[test]
    fn shared_cargo_target_across_two_checkouts_uses_runtime_manifest_dir() {
        let shared = scratch("shared-target-two-checkouts").unwrap();
        let target_dir = shared.join("target");
        let make_checkout = |name: &str, marker: &str| {
            let dir = shared.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::create_dir_all(dir.join("tests")).unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
            )
            .unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
            fs::write(dir.join("marker.txt"), marker).unwrap();
            fs::write(
                dir.join("tests/check.rs"),
                concat!(
                    "use std::{env, fs, path::PathBuf};\n",
                    "#[test]\n",
                    "fn reads_current_checkout_marker() {\n",
                    "    let dir = env::var_os(\"CARGO_MANIFEST_DIR\").map(PathBuf::from).unwrap();\n",
                    "    let marker = fs::read_to_string(dir.join(\"marker.txt\")).unwrap();\n",
                    "    let want = env::var_os(\"WANT_MARKER\").unwrap();\n",
                    "    assert_eq!(marker.trim(), want.to_str().unwrap());\n",
                    "}\n",
                ),
            )
            .unwrap();
            dir
        };
        let wt_a = make_checkout("wt-a", "alpha");
        let wt_b = make_checkout("wt-b", "beta");

        Command::new("cargo")
            .args(["test", "--offline", "--quiet"])
            .current_dir(&wt_a)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env("WANT_MARKER", "alpha")
            .assert()
            .success();
        fs::remove_dir_all(&wt_a).unwrap();
        Command::new("cargo")
            .args(["test", "--offline", "--quiet"])
            .current_dir(&wt_b)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env("WANT_MARKER", "beta")
            .assert()
            .success();
        assert!(!wt_b.join("target").exists());
    }
}
