# telar

telar is the engine, the only CLI and the only runtime for installations. An installation, such as guild, is a specification that telar loads. A team writes only its `telar.config.ts` and needs no source ([ADR 0042](docs/adr/0042-a-team-writes-telar-config-ts-and-telar-locks-and-homes-the-installation.md), [ADR 0043](docs/adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)).

Never patch around missing engine ergonomics with ad-hoc external CLIs or wrapper scripts. Redesign `telar`'s generic core and single CLI for clean human and agent UX while keeping all installation concepts out of `telar`.

## Start here

Use the tools in [mise.toml](mise.toml) and the pinned Rust toolchain. Install the TypeScript dependencies with `pnpm --dir packages/telar install --frozen-lockfile`. Start with [the glossary](GLOSSARY.md) and the rules below. Build the CLI with `.claude/skills/verify/scripts/verify.sh build`. Run `just test --plan` to see the affected suite and `just check` before review. Include the command, revision and result with the change; see [Verification example](#verification-example).

### Verification example

Tie each required numeric bound to an observation or checked invariant at the same revision. `just formal exited 0` alone does not show a bound. If the `just formal` recipe (`justfile` lines 111-120) ran at that revision, with the fixed Layout configuration and `Safe` checked, then `Safe` in `formal/conversation-bridge/Layout.tla` (lines 22-26) enforces `Work <= 1400000`, so cite that with no rerun. The claim stays open for a tighter requirement than the checked ceiling, an exact peak or runtime measurement, a skipped check, or evidence from another revision.

### Cargo output

In a seat, run [the output check](scripts/check-cargo-output.sh) before compiling. The lint, test, formal and verification build paths do this for you. For a direct command, first resolve the actual working directory, variables, flags and any script overrides. Run `scripts/check-cargo-output.sh 'cargo build --locked'` there, naming your actual step and passing its `--config` and `--target-dir` options separately. It uses `cargo metadata --offline --no-deps --format-version 1` and prints the target where you should find binaries.

Both target and intermediate build directories must be writable and provisioned under the installation's measured cache. Keep them across subprocesses, fixtures and changes of directory. Wait on a busy target. Never redirect output to scratch or put a seat's path in a shared recipe. Use a reserved location for isolated proofs and other target triples. If either path is missing, conflicting or unverifiable, stop before compiling and report the command, effective paths and required allocation through your role. Keep all required checks and flags. See [ADR 0090](docs/adr/0090-the-repository-checks-its-own-build-outputs.md).

## The truth

Decisions decide, and everything else derives from them: designs, issues, PR text and briefs. Before you design, write a ticket, or call a question open, search these, newest first:
- [docs/adr/](docs/adr/) here and [guild's docs/adr/](https://github.com/aitoroses/telar-guild/tree/main/docs/adr).
- The open spec issues in this repo and in telar-guild: what is being built and its done-when.

A User decision that lives anywhere else is written into an ADR before work relies on it ([ADR 0039](docs/adr/0039-decisions-live-in-adrs-and-work-lives-in-issues.md)).

## How work arrives

A spec issue, written with `to-spec` and approved by the User, is the input. Its tickets are outcomes in the installation's trail, not issues; PRs write `Refs #N`, and the chief of staff closes the spec when its last outcome closes. GitHub text names no machine (guild ADR 0115, linked from ADR 0039). Where the skills publish: [docs/agents/](docs/agents/).

## When to read what

- **Core words, spec or scenario format, powers, trail store:** read [GLOSSARY.md](GLOSSARY.md) and [docs/adr/](docs/adr/). Rules A1–A7 are in the table below.
- **A verb, a flag or a published format** (`telar.show/1`, `telar.trail/1`, `telar.scenario/1`, `telar.lock/1`, `telar.bundle/1`): read [ADR 0043](docs/adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md). A change that adds a verb, a flag or a step for a team starts with an ADR.
- **Holding a trail and a seat:** follow [skills/telar/SKILL.md](skills/telar/SKILL.md).
- **Writing, restructuring, or auditing docs:** follow the `perfect-docs` skill (`/perfect-docs`) — Quick starts, Learn, Guides, Reference, one home per fact, checked examples, export coverage, and cross-links.
- **Proving a change on the real binary:** follow [.claude/skills/verify/SKILL.md](.claude/skills/verify/SKILL.md). Run `just check` before every review.
- **After a change to a core case, the trail or JCS:** follow [.claude/skills/core-formal/SKILL.md](.claude/skills/core-formal/SKILL.md). Whenever a change touches `crates/telar-core/src/case/` (including pure code-motion refactors or file splits), verify every `.claude/skills/core-formal/mutants/*.patch` still applies cleanly with `git apply --check` before opening a PR, and update patch paths or context if moved code shifts a hunk.

| Rule | Enforced by | Decision |
|---|---|---|
| No comments in Rust or shell source (`*.rs`, `*.sh`) | `just lint`: `telar-source-check` (`rust_comments`, `shell_comments`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| Tests take temporary directories from `telar_scratch::scratch`, never `temp_dir` or `TMPDIR`/`TMP`/`TEMP` | `just lint`: `telar-source-check` (`temp_dirs`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| No wall-clock waits or elapsed-time assertions in Rust or TypeScript tests; drive time with `ManualClock`, `WatchSource`, work counts, or fixed timestamps (existing offenders stay in `rules/no-wall-clock-tests.failures` until touched) | `just lint`: `rules/no-wall-clock-tests.yml`, `rules/no-wall-clock-tests.failures`, `rule-tests/no-wall-clock-tests-test.yml`, `scripts/rules.sh check` | telar#529 |
| Workspace crate dependencies stay within `[workspace.metadata.dependencies]` | `just lint`: `telar-source-check` (`dependency_breaks`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| Rust formatting matches `rustfmt.toml` | `just fmt-check`: `cargo fmt --all --check` | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| Rust and Clippy lints (`forbid(unsafe_code)`, `unreachable_pub`, no `unwrap`/`expect`/`panic`/indexing in production code — allowed in tests by `clippy.toml` — no `unreachable`/`as`/string slicing/unchecked arithmetic/wildcard enum arms/`allow_attributes`, no `std::env::var`, `Command::new`, `std::thread::sleep`, `println!`, `eprintln!`, 50-line function limit, `self_named_module_files`) | `just lint`: `cargo clippy --workspace --all-targets --locked -- -D warnings` (`Cargo.toml`, `clippy.toml`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A1: `telar-core` speaks only core words from `GLOSSARY.md` (no `host`, `desk`, `factory`, `lane`, `turn`, `runtime`, `human`, `user` identifiers) | `just lint`: `rules/a1.yml`, `rule-tests/a1-core-words-test.yml`, `scripts/rules.sh check` | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A2: `telar-core` is pure and synchronous (no `std::fs`, `std::net`, `std::process`, `std::env`, `std::thread`, `std::time`, `SystemTime`, `Instant`, `async`, `.await`, `tokio`) | `just lint` (`rules/a2.yml`, `rule-tests/a2-*.yml`, `[workspace.metadata.dependencies.telar-core]`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A3: The four powers (process, files, network, clock) live only in `telar-powers`, and plugins obtain each power only through a `Grant` | `just lint` (`rules/a3.yml`, `rule-tests/a3-powers-boundary-test.yml`), Type + `just test` (`crates/telar-powers/tests/suite/grants.rs` via `trybuild`) | [ADR 0013](docs/adr/0013-plugins-get-the-four-powers-only-through-grants.md) |
| A4: Dependencies point one way (`telar-core` <- `telar-std` / `telar-powers` / `telar-js` <- distributions) and crates have no import cycles | `just lint` (`[workspace.metadata.dependencies]`, `ast-bro cycles`, `scripts/rules.sh check`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A5: One public surface per module (private `mod lib;` + `pub use` in `<module>/mod.rs`; `telar-core` modules are `case`, `protocol`, `seat`, `trail`, `world`) | `just lint` (`unreachable_pub`, `self_named_module_files`, `rules/a5.yml`, `rule-tests/a5-*.yml`), `just test` (`crates/telar-core/tests/suite/compile_fail.rs` via `trybuild`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A6: QuickJS lives in sibling crate `telar-js`; `telar-core` builds and tests without it | `just lint`: `telar-source-check` (`dependency_breaks`, `[workspace.metadata.dependencies.telar-core]`) and `rules/a6.yml` (`rule-tests/a6-no-quickjs-in-core-test.yml`) refuse a QuickJS dependency or reference; `cargo check -p telar-core --all-targets` proves core and its tests compile with core's own features. `just test` runs core's tests in the workspace build: their binaries link only core's dependencies, with the workspace's unified features | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| A7: Values from the trail are trusted only through checked constructors on `Stored*` types | Type (`StoredEntry::check` -> `Entry`), `just lint` (`rules/a7.yml`, `rule-tests/a7-trail-deserialize-test.yml`), `just test` (`crates/telar-core/tests/suite/compile_fail.rs` via `trybuild`) | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| Spelling, TOML formatting, and GitHub Actions hygiene | `just hygiene`: `typos`, `taplo check`, `actionlint`, `zizmor .github/workflows` | [ADR 0002](docs/adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) |
| ADR status and successor links | `just hygiene`: `scripts/adr-status.awk docs/adr/*.md` | [ADR 0039](docs/adr/0039-decisions-live-in-adrs-and-work-lives-in-issues.md) |
| CI workflow shape: `push` only on main, main runs keyed by commit, `timeout-minutes` on every job (at most 10 in the workflow that runs on every PR), per-job mise tools, a docs-only skip in every job of that workflow that builds Rust, one release-please step in PR mode in a group not keyed by event and never while a release is pending, one release-please package with no component or forced version, refactor releases under a visible Refactoring section, `workflow_run` only on the guarded release caller | `just hygiene`: `scripts/ci-lint.sh` | [ADR 0052](docs/adr/0052-ci-workflows-hold-a-fast-shape.md), [ADR 0063](docs/adr/0063-release-pr-mode-runs-on-one-serialized-path.md), [ADR 0082](docs/adr/0082-feat-fix-perf-revert-and-refactor-commits-release-telar.md), [ADR 0084](docs/adr/0084-release-prs-merge-when-their-ci-completes.md) |
| Workflows use only GITHUB_TOKEN; a PR a workflow opens gets CI by workflow_dispatch; releases go through the shared release workflow (`.github/workflows/release-pr.yml`) | `just hygiene`: `scripts/ci-lint.sh` (guild's `just lint` runs the pinned telar's copy) | User 2026-12-07, [ADR 0064](docs/adr/0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) |
| Every change deletes what it replaces in the same PR; a second way to do one thing is a defect, also in tooling: a new check is a step inside an existing just recipe, never a new recipe | `just hygiene`: `scripts/just-recipes.sh` (`scripts/just-recipes.txt`); review for code deletions | [ADR 0040](docs/adr/0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md) |
| A Rust test fails at 30 s, half its 60 s limit; `just formal`'s deep runs keep SLOW at 60 s with no termination | `just test`: `.config/nextest.toml` (`slow-timeout`, `[profile.formal]`) | [ADR 0052](docs/adr/0052-ci-workflows-hold-a-fast-shape.md) |
| Reach a seat by role: `telar send <case>` as your seat or manual role, never a stored thread id or a provider call | The verb (T1); `telar case <id>` shows seat and thread ids for diagnosis only | [ADR 0058](docs/adr/0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) |
| One install path: `telar upgrade <version>`, which verifies, checks and replays before the swap; the host re-executes on its own | The verb and the host (T2) | [ADR 0058](docs/adr/0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) |
| A claim carries its evidence: the command and what it showed ([example](#verification-example)) | Judgment: the reviewer | none (existing practice) |

## Speed

- At the 60 s notice, [diagnose the slow check](docs/guides/diagnose-a-slow-check.md) and show a same-scope improvement without dropping checks ([ADR 0052](docs/adr/0052-ci-workflows-hold-a-fast-shape.md#feedback-on-slow-checks)).
- `just check` runs only what the change affects and is fast when warm. `just test --all` runs everything, and CI runs it on main.
- `just test --plan` traces Markdown in the repository root, `docs/` and `skills/` to code that names the path. Keep file references explicit and cover new consumers in `scripts/test-plan-test.sh`. A `docs` plan leaves the documentation checks to `just hygiene`.
- If a recipe warns that it is slow, follow its diagnosis before anything else.
- One integration-test binary per crate.
- Tests do not sleep, use the network or share state.
- A Rust test fails at 30 s, half its 60 s limit (`.config/nextest.toml`); shorten the test, never raise the limit.
- Never raise a time limit (a test's slow-timeout or testTimeout, a job's timeout-minutes) without a reason in the PR.

Keep changes within the requested scope. Do not add attribution or co-author lines to commits
or pull requests. Never raise a test timeout or add a retry to hide a failure.
