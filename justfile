check: fmt-check lint test hygiene

fmt:
    cargo fmt --all
    pnpm --dir packages/telar fmt

fmt-check:
    cargo fmt --all --check
    pnpm --dir packages/telar fmt:check

lint:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    base=""
    if git rev-parse --verify --quiet "${TELAR_MAIN:-origin/main}" >/dev/null 2>&1; then
        base="$(git merge-base HEAD "${TELAR_MAIN:-origin/main}")"
    fi
    pids=()
    labels=()
    run_bg() {
        local idx="$(( ${#pids[@]} + 1 ))"
        labels+=("$1")
        shift
        "$@" >"$tmp/$idx.out" 2>"$tmp/$idx.err" &
        pids+=("$!")
    }
    darwin_env=(CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/darwin-check")
    if [ -n "${TELAR_SEAT:-}" ]; then
        target="$(scripts/check-cargo-output.sh 'just lint')"
        if [ "${TELAR_CHECK_DARWIN:-}" = 1 ]; then
            darwin_env=("CARGO_TARGET_DIR=$target/darwin-check" "CARGO_BUILD_BUILD_DIR=$target/darwin-check")
            env "${darwin_env[@]}" scripts/check-cargo-output.sh 'just lint (aarch64-apple-darwin)' >/dev/null
        fi
    fi
    run_bg "cargo" bash -euo pipefail -c 'cargo clippy --workspace --all-targets --locked -- -D warnings && cargo check -p telar-core --all-targets --locked && cargo run --quiet --locked -p telar-source-check -- .'
    if [ "${TELAR_CHECK_DARWIN:-}" = 1 ]; then
        run_bg "aarch64-apple-darwin" env CC_aarch64_apple_darwin="$PWD/scripts/darwin-cc.sh" "${darwin_env[@]}" bash -euo pipefail -c 'cargo clippy --workspace --all-targets --locked --target aarch64-apple-darwin -- -D warnings && echo "lint: cargo clippy --workspace --all-targets --target aarch64-apple-darwin passed in ${SECONDS}s"'
    fi
    run_bg "ast-grep" ast-grep test --skip-snapshot-tests
    if [ -n "$base" ]; then
        run_bg "rules" scripts/rules.sh check "$base"
    else
        run_bg "rules" scripts/rules.sh check
    fi
    run_bg "ts-typecheck" pnpm --dir packages/telar typecheck
    run_bg "ts-lint" pnpm --dir packages/telar lint
    failed=0
    for idx in "${!pids[@]}"; do
        n=$((idx + 1))
        if ! wait "${pids[$idx]}"; then
            echo "lint: ${labels[$idx]} failed:" >&2
            cat "$tmp/$n.out" >&2
            cat "$tmp/$n.err" >&2
            failed=1
        else
            cat "$tmp/$n.out"
            cat "$tmp/$n.err" >&2
        fi
    done
    exit "$failed"

# Explore uses TELAR_EXPLORE_WORKERS (default min(4, cores)) and one of TELAR_EXPLORE_SLOTS (default 2) locks ${TMPDIR:-/tmp}/telar-explore.lock.N.
# Runs the crates changed against origin/main and their dependents; a change outside crates/ runs everything, and so does --all.
test *args:
    scripts/test.sh {{args}}

# Deep explore uses TELAR_EXPLORE_WORKERS and one of the TELAR_EXPLORE_SLOTS locks.
formal:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -n "${TELAR_SEAT:-}" ]; then scripts/check-cargo-output.sh 'just formal' >/dev/null; fi
    meta="$(mktemp -d)"
    trap 'rm -rf "$meta"' EXIT
    scripts/explore-lock.sh cargo nextest run --locked --profile formal --cargo-profile release -p telar-core --run-ignored all --test formal
    pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/pass" -config formal/host-nudge/HostNudge.cfg formal/host-nudge/HostNudge.tla
    pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/two-mover" -config formal/host-nudge/HostNudgeTwoMover.cfg formal/host-nudge/HostNudge.tla
    check_violation() {
        cfg="$1" expect="$2"
        out="$(pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/$(basename "$cfg" .cfg)" -config "$cfg" formal/host-nudge/HostNudge.tla 2>&1)" && status=0 || status=$?
        [ "$status" -ne 0 ] && grep -qF -- "$expect" <<<"$out" || { echo "missed $(basename "$cfg"): wanted \"$expect\" (exit $status)"; echo "$out"; exit 1; }
        echo "caught $(basename "$cfg" .cfg): $expect"
    }
    check_violation formal/host-nudge/HostNudgeReachesReported.cfg "Error: Invariant NeverStuck is violated."
    check_violation formal/host-nudge/HostNudgeToldOnce.cfg "Error: Temporal property Liveness was violated."
    check_violation formal/host-nudge/HostNudgeToldSet.cfg "Error: Invariant RecurrenceWakes is violated."
    check_violation formal/host-nudge/HostNudgeWithCaseState.cfg "Error: Invariant NoRepeat is violated."
    check_violation formal/host-nudge/HostNudgeWithNonWaiting.cfg "Error: Invariant NoWakeWithoutWork is violated."
    check_violation formal/host-nudge/HostNudgeSkipTwoMover.cfg "Error: Invariant ActedWithinOnePass is violated."

# Mutant runs use TELAR_EXPLORE_WORKERS and hold ${TMPDIR:-/tmp}/telar-explore.lock.
formal-mutants *patches:
    scripts/explore-lock.sh scripts/formal-mutants.sh {{patches}}

watch:
    bacon test

hygiene:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    pids=()
    labels=()
    run_bg() {
        local idx="$(( ${#pids[@]} + 1 ))"
        labels+=("$1")
        shift
        "$@" >"$tmp/$idx.out" 2>"$tmp/$idx.err" &
        pids+=("$!")
    }
    run_bg "typos" typos
    run_bg "taplo" taplo check
    run_bg "actionlint" actionlint
    run_bg "zizmor" zizmor .github/workflows
    run_bg "ci-lint" scripts/ci-lint.sh
    run_bg "adr-status" awk -f scripts/adr-status.awk docs/adr/*.md
    run_bg "just-recipes" scripts/just-recipes.sh "{{justfile()}}"
    run_bg "docs-check" pnpm --dir packages/telar docs:check
    failed=0
    for idx in "${!pids[@]}"; do
        n=$((idx + 1))
        if ! wait "${pids[$idx]}"; then
            echo "hygiene: ${labels[$idx]} failed:" >&2
            cat "$tmp/$n.out" >&2
            cat "$tmp/$n.err" >&2
            failed=1
        else
            cat "$tmp/$n.out"
            cat "$tmp/$n.err" >&2
        fi
    done
    exit "$failed"

map:
    #!/usr/bin/env bash
    set -euo pipefail
    for crate in crates/*/; do ast-bro digest "$crate"; done
    ast-bro graph --hide-external crates
    ast-bro cycles crates || [ $? -eq 3 ]

map-diff ref:
    #!/usr/bin/env bash
    set -euo pipefail
    base=$(mktemp -d)
    trap 'rm -rf "$base" "$base.before" "$base.after"' EXIT
    git archive "{{ref}}" crates | tar -x -C "$base"
    edges() { (cd "$1" && ast-bro graph --json --hide-external crates) | jq -r '.edges[] | "\(.from) → \(.to)"' | LC_ALL=C sort -u; }
    edges "$base" >"$base.before"
    edges . >"$base.after"
    comm -13 "$base.before" "$base.after" | sed 's/^/+ /'
    comm -23 "$base.before" "$base.after" | sed 's/^/- /'
