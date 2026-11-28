check: fmt-check source-check rules lint test hygiene

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all --check

source-check:
    cargo run --quiet --locked -p telar-source-check -- .

rules:
    #!/usr/bin/env bash
    set -euo pipefail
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

lint:
    cargo clippy --workspace --all-targets --locked -- -D warnings

test: test-workspace test-core

test-workspace:
    cargo nextest run --workspace --locked
    cargo test --doc --workspace --locked

formal:
    cargo nextest run --locked --cargo-profile release -p telar-core --run-ignored all --test explore --test number_rule

test-core:
    cargo nextest run --locked -p telar-core

watch:
    bacon test

hygiene:
    typos
    taplo check
    actionlint
    zizmor .github/workflows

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
