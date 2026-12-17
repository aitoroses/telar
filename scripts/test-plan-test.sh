#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

failed=0
expect() {
  local files="$1" want="$2" got
  got="$(TELAR_TEST_CHANGED="$files" scripts/test.sh --plan)"
  if [ "$got" != "$want" ]; then
    echo "test plan failed: changed [$files] planned '$got', want '$want'" >&2
    failed=1
  fi
}

expect "crates/telar-cli/src/main.rs" "affected telar-cli"
expect "crates/telar-source-check/src/main.rs" "affected telar-source-check"
expect "crates/telar-store/src/lib.rs" "affected telar-cli telar-scenario telar-store telar-view"
expect "crates/telar-core/src/lib.rs" "affected telar-cli telar-core telar-js telar-powers telar-scenario telar-std telar-store telar-view"
expect "crates/telar-scratch/src/lib.rs" "affected telar-cli telar-js telar-powers telar-scenario telar-scratch telar-source-check telar-std telar-store telar-view"
expect "scripts/ci-lint.sh" "scripts scripts/ci-lint-test.sh"
expect ".github/workflows/ci.yml" "scripts scripts/check-installation-compat-test.sh scripts/ci-lint-test.sh scripts/release-cut-test.sh"
expect ".github/workflows/release.yml" "scripts scripts/ci-lint-test.sh scripts/release-cut-test.sh"
expect "scripts/check-installation-compat.sh" "scripts scripts/check-installation-compat-test.sh"
expect "packages/telar/src/index.ts" "all"
expect "README.md" "all"
expect "docs/adr/example-decision.md" "docs"
expect "crates/telar-cli/tests/suite/fixture.md" "affected telar-cli"
expect "packages/telar/README.md" "all"
expect "docs/guides/diagnose-a-slow-check.md" "docs"
expect $'docs/guides/diagnose-a-slow-check.md\ndocs/reference/trail.md' "affected telar-cli"
expect "scripts/check.sh" "all"
expect "docs/reference/trail.md" "affected telar-cli"
expect "skills/telar/SKILL.md" "affected telar-cli"
expect "rules/file-size-baseline.json" "affected telar-source-check"
expect $'docs/adr/example-decision.md\ncrates/telar-store/src/lib.rs' "affected telar-cli telar-scenario telar-store telar-view"
expect $'docs/adr/example-decision.md\nscripts/ci-lint.sh' "scripts scripts/ci-lint-test.sh"
expect $'docs/adr/example-decision.md\nCargo.toml' "all"
expect $'crates/telar-view/src/render/status.rs\ndocs/reference/cli.md\nrules/file-size-baseline.json\nskills/telar/SKILL.md' "affected telar-cli telar-source-check telar-view"
expect "Cargo.lock" "all"
expect $'crates/telar-cli/src/main.rs\njustfile' "all"
expect "" "none"
if [ "$(TELAR_TEST_CHANGED=docs/adr/example-decision.md scripts/test.sh --plan --all)" != all ]; then
  echo "test plan failed: --all must include every suite even for unread Markdown" >&2
  failed=1
fi

(
  export XDG_STATE_HOME
  XDG_STATE_HOME="$(mktemp -d)"
  trap 'rm -rf "$XDG_STATE_HOME"' EXIT
  export TELAR_SEAT="sample/s-000001"
  cache="$XDG_STATE_HOME/telar/sample/roots/cache"
  export CARGO_TARGET_DIR="$cache/first target"
  unset CARGO_BUILD_BUILD_DIR
  mkdir -p "$CARGO_TARGET_DIR" "$cache/second" "$cache/build" "$cache-other"
  ln -s "$cache-other" "$cache/escape"
  check=scripts/check-cargo-output.sh
  test "$("$check" test)" = "$CARGO_TARGET_DIR"
  test "$("$check" test --target-dir "$cache/second" --config "build.build-dir=\"$cache/build\"")" = "$cache/second"
  refuses() {
    local message
    if message="$("$check" test "$@" 2>&1)" || [[ "$message" != *"Cannot run test."* ]]; then
      echo "expected an output allocation refusal, got: $message" >&2
      exit 1
    fi
  }
  refuses --target-dir="$cache-other"
  refuses --target-dir "$cache/missing"
  refuses --config "build.build-dir=\"$cache/escape\""
  CARGO_BUILD_BUILD_DIR="$cache-other" refuses
  CARGO_TARGET_DIR="$cache" refuses
  test ! -e "$cache/missing"
  export GITHUB_ACTIONS=true GITHUB_WORKSPACE="$XDG_STATE_HOME/checkout" TELAR_SEAT=ci/s-000000
  export CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target"
  mkdir -p "$CARGO_TARGET_DIR/darwin-check"
  test "$("$check" test)" = "$CARGO_TARGET_DIR"
  "$check" lint --target-dir "$CARGO_TARGET_DIR/darwin-check" >/dev/null
  refuses --target-dir "$cache-other"
  TELAR_SEAT=sample/s-000001 refuses
)

test_recipe="$(awk '/^test /{found=1; next} found && /^    /{sub(/^    /, ""); print; next} found{exit}' justfile)"
if [ "$test_recipe" != "scripts/test.sh {{args}}" ]; then
  echo "test plan failed: justfile test recipe must delegate solely to scripts/test.sh {{args}}, got: $test_recipe" >&2
  failed=1
fi

if grep -qE '(^|[[:space:]])cargo[[:space:]]+test[[:space:]]+--doc([[:space:]]|$)' scripts/test.sh; then
  echo "test plan failed: scripts/test.sh must not run cargo test --doc (telar-source-check forbids comments, so 0 doctests exist)" >&2
  failed=1
fi

[ "$failed" -eq 0 ] && echo "test plan: changed crates and dependents, documentation consumers, script self-tests and full-suite fallback verified"
exit "$failed"
