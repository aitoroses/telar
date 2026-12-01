#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

failed=0
expect() {
  local files="$1" want="$2" got
  shift 2
  got="$(TELAR_TEST_CHANGED="$files" scripts/test.sh --plan "$@")"
  if [ "$got" != "$want" ]; then
    echo "test plan failed: changed [$files] $* planned '$got', want '$want'" >&2
    failed=1
  fi
}

expect "crates/telar-cli/src/main.rs" "affected telar-cli"
expect "crates/telar-source-check/src/main.rs" "affected telar-source-check"
expect "crates/telar-store/src/lib.rs" "affected telar-cli telar-scenario telar-store"
expect "crates/telar-core/src/lib.rs" "affected telar-cli telar-core telar-js telar-powers telar-scenario telar-std telar-store"
expect "crates/telar-scratch/src/lib.rs" "affected telar-cli telar-js telar-powers telar-scenario telar-scratch telar-source-check telar-std telar-store"
expect "packages/telar/src/index.ts" "all"
expect "README.md" "all"
expect "Cargo.lock" "all"
expect $'crates/telar-cli/src/main.rs\njustfile' "all"
expect "" "none"
expect "crates/telar-cli/src/main.rs" "skip: telar-core is not in the plan" --part formal
expect "crates/telar-core/src/lib.rs" "affected telar-cli telar-core telar-js telar-powers telar-scenario telar-std telar-store" --part formal
expect "crates/telar-cli/src/main.rs" "affected telar-cli" --part rest:1/3

[ "$failed" -eq 0 ] && echo "test plan: a change under crates/<x>/ runs x and its dependents; any other change runs everything; formal runs only with telar-core"
exit "$failed"
