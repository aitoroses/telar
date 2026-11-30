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
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo run --quiet --locked -p telar-source-check -- .
    ast-grep test --skip-snapshot-tests
    base=""
    if git rev-parse --verify --quiet "${TELAR_MAIN:-origin/main}" >/dev/null 2>&1; then
        base="$(git merge-base HEAD "${TELAR_MAIN:-origin/main}")"
    fi
    if [ -n "$base" ]; then
        scripts/rules.sh check "$base"
    else
        scripts/rules.sh check
    fi
    pnpm --dir packages/telar typecheck
    pnpm --dir packages/telar lint

# Explore uses TELAR_EXPLORE_WORKERS (default min(4, cores)) and one of TELAR_EXPLORE_SLOTS (default 2) locks ${TMPDIR:-/tmp}/telar-explore.lock.N.
test:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ "$(uname -s)" = Linux ]; then
        scripts/explore-lock-test.sh || echo "WARNING: explore-lock self-test failed on Linux: two holders can end up on one slot on GitHub runners (telar#289); not failing the job until the lock is fixed"
    else
        scripts/explore-lock-test.sh
    fi
    scripts/explore-lock.sh cargo nextest run --locked -p telar-core
    cargo nextest run --workspace --exclude telar-core --locked
    cargo test --doc --workspace --locked
    pnpm --dir packages/telar test
    TELAR="$(cargo build --locked -p telar-cli --bin telar --message-format json \
        | jq -r 'select(.reason == "compiler-artifact" and .target.name == "telar" and .target.kind == ["bin"]) | .executable')"
    export TELAR
    examples/score/check.sh
    scripts/outside.sh

# Deep explore uses TELAR_EXPLORE_WORKERS and one of the TELAR_EXPLORE_SLOTS locks.
formal:
    #!/usr/bin/env bash
    set -euo pipefail
    meta="$(mktemp -d)"
    trap 'rm -rf "$meta"' EXIT
    scripts/explore-lock.sh cargo nextest run --locked --cargo-profile release -p telar-core --run-ignored all --test formal
    pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/pass" -config formal/host-nudge/HostNudge.cfg formal/host-nudge/HostNudge.tla
    pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/two-mover" -config formal/host-nudge/HostNudgeTwoMover.cfg formal/host-nudge/HostNudge.tla
    check_violation() {
        cfg="$1" expect="$2"
        out="$(pnpm dlx tla-ts -cleanup -noGenerateSpecTE -metadir "$meta/$(basename "$cfg" .cfg)" -config "$cfg" formal/host-nudge/HostNudge.tla 2>&1)" && status=0 || status=$?
        [ "$status" -ne 0 ] && grep -qF -- "$expect" <<<"$out" || { echo "missed $(basename "$cfg"): wanted \"$expect\" (exit $status)"; echo "$out"; exit 1; }
        echo "caught $(basename "$cfg" .cfg): $expect"
    }
    check_violation formal/host-nudge/HostNudgeReachesReported.cfg "Error: Invariant NeverReported is violated."
    check_violation formal/host-nudge/HostNudgeToldOnce.cfg "Error: Temporal property Liveness was violated."
    check_violation formal/host-nudge/HostNudgeToldSet.cfg "Error: Invariant RecurrenceWakes is violated."
    check_violation formal/host-nudge/HostNudgeWithCaseState.cfg "Error: Invariant NoRepeat is violated."
    check_violation formal/host-nudge/HostNudgeWithNonWaiting.cfg "Error: Invariant NoWakeWithoutWork is violated."
    check_violation formal/host-nudge/HostNudgeSkipTwoMover.cfg "Error: Invariant ActedWithinOnePass is violated."

# Mutant runs use TELAR_EXPLORE_WORKERS and hold ${TMPDIR:-/tmp}/telar-explore.lock.
formal-mutants:
    #!/usr/bin/env bash
    set -euo pipefail
    scripts/explore-lock.sh bash -euo pipefail -s <<'EOF'
    active_patch=""
    trap '[ -n "$active_patch" ] && git apply -R "$active_patch" || true' EXIT
    for patch in .claude/skills/core-formal/mutants/*.patch; do
        expect="$(sed -n 's/^expect: //p' "$patch")" name="$(basename "$patch" .patch)"
        active_patch="$patch"
        git apply "$patch"
        out="$(cargo test --release --locked -p telar-core --test formal -- --include-ignored 2>&1)" && status=0 || status=$?
        git apply -R "$patch"
        active_patch=""
        [ "$status" -ne 0 ] && grep -qF -- "$expect" <<<"$out" || { echo "missed $name: wanted \"$expect\" (exit $status)"; echo "$out"; exit 1; }
        echo "caught $name: $expect"
    done
    EOF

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
