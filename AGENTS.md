# Repository rules

This table pairs the rules it lists with what enforces each one. Run `just check` before every review.

| Rule | Enforced by |
|---|---|
| No comments in Rust or shell source (`*.rs`, `*.sh`) | `just source-check`: `telar-source-check` (`rust_comments`, `shell_comments`) |
| Tests take temporary directories from `telar_scratch::scratch`, never `temp_dir` or `TMPDIR`/`TMP`/`TEMP` | `just source-check`: `telar-source-check` (`temp_dirs`) |
| Workspace crate dependencies stay within `[workspace.metadata.dependencies]` | `just source-check`: `telar-source-check` (`dependency_breaks`) |
| Rust formatting matches `rustfmt.toml` | `just fmt-check`: `cargo fmt --all --check` |
| Rust and Clippy lints (`forbid(unsafe_code)`, `unreachable_pub`, no `unwrap`/`expect`/`panic`/indexing in production code — allowed in tests by `clippy.toml` — no `unreachable`/`as`/string slicing/unchecked arithmetic/wildcard enum arms/`allow_attributes`, no `std::env::var`, `Command::new`, `std::thread::sleep`, `println!`, `eprintln!`, 50-line function limit, `self_named_module_files`) | `just lint`: `cargo clippy --workspace --all-targets --locked -- -D warnings` (`Cargo.toml`, `clippy.toml`) |
| A1: `telar-core` speaks only core words from `GLOSSARY.md` (no `host`, `desk`, `factory`, `lane`, `turn`, `runtime`, `human`, `user` identifiers) | `just rules`: `rules/a1.yml`, `rule-tests/a1-core-words-test.yml`, `scripts/rules.sh check` |
| A2: `telar-core` is pure and synchronous (no `std::fs`, `std::net`, `std::process`, `std::env`, `std::thread`, `std::time`, `SystemTime`, `Instant`, `async`, `.await`, `tokio`) | `just rules` (`rules/a2.yml`, `rule-tests/a2-*.yml`), `just source-check` (`[workspace.metadata.dependencies.telar-core]`) |
| A3: The four powers (process, files, network, clock) live only in `telar-powers`, and plugins obtain each power only through a `Grant` | `just rules` (`rules/a3.yml`, `rule-tests/a3-powers-boundary-test.yml`), Type + `just test` (`crates/telar-powers/tests/grants.rs` via `trybuild`) |
| A4: Dependencies point one way (`telar-core` <- `telar-std` / `telar-powers` / `telar-js` <- distributions) and crates have no import cycles | `just source-check` (`[workspace.metadata.dependencies]`), `just rules` (`ast-bro cycles`, `scripts/rules.sh check`) |
| A5: One public surface per module (private `mod lib;` + `pub use` in `<module>/mod.rs`; `telar-core` modules are `case`, `protocol`, `seat`, `trail`, `world`) | `just lint` (`unreachable_pub`, `self_named_module_files`), `just rules` (`rules/a5.yml`, `rule-tests/a5-*.yml`), `just test` (`crates/telar-core/tests/compile_fail.rs` via `trybuild`) |
| A6: QuickJS lives in sibling crate `telar-js`; `telar-core` builds and tests without it | `just source-check` (`[workspace.metadata.dependencies.telar-core]`), `just rules` (`rules/a6.yml`, `rule-tests/a6-no-quickjs-in-core-test.yml`), `just test` (`cargo nextest run --locked -p telar-core`) |
| A7: Values from the trail are trusted only through checked constructors on `Stored*` types | Type (`StoredEntry::check` -> `Entry`), `just rules` (`rules/a7.yml`, `rule-tests/a7-trail-deserialize-test.yml`), `just test` (`crates/telar-core/tests/compile_fail.rs` via `trybuild`) |
| Spelling, TOML formatting, and GitHub Actions hygiene | `just hygiene`: `typos`, `taplo check`, `actionlint`, `zizmor .github/workflows` |
| No co-author or attribution line in commits or pull requests | nothing: a judgement |
| Never raise a test timeout or add a retry to hide a failure | nothing: a judgement |
| Keep changes within the requested scope | nothing: a judgement |
