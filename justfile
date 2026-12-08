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
    scripts/worker-budget.sh cargo clippy --workspace --all-targets --locked -- -D warnings
    scripts/worker-budget.sh cargo check -p telar-core --all-targets --locked
    scripts/worker-budget.sh cargo run --quiet --locked -p telar-source-check -- .
    ast-grep test --skip-snapshot-tests
    base=""
    if git rev-parse --verify --quiet "${TELAR_MAIN:-origin/main}" >/dev/null 2>&1; then
        base="$(git merge-base HEAD "${TELAR_MAIN:-origin/main}")"
    fi
    if [ -n "$base" ]; then
        scripts/worker-budget.sh scripts/rules.sh check "$base"
    else
        scripts/worker-budget.sh scripts/rules.sh check
    fi
    pnpm --dir packages/telar typecheck
    scripts/worker-budget.sh sh -c 'pnpm --dir packages/telar lint --threads="$TELAR_EXPLORE_WORKERS"'

# Heavy recipes honour the worker budget via scripts/worker-budget.sh (TELAR_WORKERS / TELAR_EXPLORE_WORKERS, default min(4, max(1, cores / TELAR_EXPLORE_SLOTS)) locally or detected cores when CI=true) and one of TELAR_EXPLORE_SLOTS (default 2) locks ${TMPDIR:-/tmp}/telar-explore.lock.N.
# Runs the crates changed against origin/main and their dependents; a change outside crates/ runs everything, and so does --all.
test *args:
    #!/usr/bin/env bash
    set -euo pipefail
    scripts/worker-budget-test.sh
    scripts/explore-lock-test.sh
    scripts/test-plan-test.sh
    scripts/release-cut-test.sh
    scripts/ci-lint-test.sh
    scripts/worker-budget.sh scripts/test.sh {{args}}

# Deep explore honours scripts/worker-budget.sh and holds one of the TELAR_EXPLORE_SLOTS locks.
formal:
    #!/usr/bin/env bash
    set -euo pipefail
    meta="$(mktemp -d)"
    trap 'rm -rf "$meta"' EXIT
    scripts/worker-budget.sh scripts/explore-lock.sh cargo nextest run --locked --profile formal --cargo-profile release -p telar-core --run-ignored all --test formal
    pnpm dlx tla-ts -workers 1 -cleanup -noGenerateSpecTE -metadir "$meta/pass" -config formal/host-nudge/HostNudge.cfg formal/host-nudge/HostNudge.tla
    pnpm dlx tla-ts -workers 1 -cleanup -noGenerateSpecTE -metadir "$meta/two-mover" -config formal/host-nudge/HostNudgeTwoMover.cfg formal/host-nudge/HostNudge.tla
    check_violation() {
        cfg="$1" expect="$2"
        out="$(pnpm dlx tla-ts -workers 1 -cleanup -noGenerateSpecTE -metadir "$meta/$(basename "$cfg" .cfg)" -config "$cfg" formal/host-nudge/HostNudge.tla 2>&1)" && status=0 || status=$?
        [ "$status" -ne 0 ] && grep -qF -- "$expect" <<<"$out" || { echo "missed $(basename "$cfg"): wanted \"$expect\" (exit $status)"; echo "$out"; exit 1; }
        echo "caught $(basename "$cfg" .cfg): $expect"
    }
    check_violation formal/host-nudge/HostNudgeReachesReported.cfg "Error: Invariant NeverReported is violated."
    check_violation formal/host-nudge/HostNudgeToldOnce.cfg "Error: Temporal property Liveness was violated."
    check_violation formal/host-nudge/HostNudgeToldSet.cfg "Error: Invariant RecurrenceWakes is violated."
    check_violation formal/host-nudge/HostNudgeWithCaseState.cfg "Error: Invariant NoRepeat is violated."
    check_violation formal/host-nudge/HostNudgeWithNonWaiting.cfg "Error: Invariant NoWakeWithoutWork is violated."
    check_violation formal/host-nudge/HostNudgeSkipTwoMover.cfg "Error: Invariant ActedWithinOnePass is violated."

# Mutant runs honour scripts/worker-budget.sh, serialize cargo test threads, and hold one of the TELAR_EXPLORE_SLOTS locks.
formal-mutants *patches:
    scripts/worker-budget.sh scripts/explore-lock.sh scripts/formal-mutants.sh {{patches}}

watch:
    bacon test

hygiene:
    typos
    taplo check
    actionlint
    zizmor .github/workflows
    scripts/ci-lint.sh
    awk -f scripts/adr-status.awk docs/adr/*.md
    scripts/just-recipes.sh "{{justfile()}}"
    pnpm --dir packages/telar docs:check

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
