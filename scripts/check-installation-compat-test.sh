#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failed=0

fail() {
  echo "check-installation-compat-test: $1" >&2
  failed=1
}

fixture="$work/missing-export.mjs"
cat >"$fixture" <<'EOF'
import { RemovedExport } from "@aitoroses/telar";
export default RemovedExport;
EOF

init_fail_bin="$work/telar-init-fail"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'echo "init error: missing export RemovedExport" >&2' \
  'exit 1' >"$init_fail_bin"
chmod +x "$init_fail_bin"

out=""
status=0
out="$("$repo/scripts/check-installation-compat.sh" "$init_fail_bin" "$fixture" 2>&1 >/dev/null)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "init failure: expected non-zero exit, got 0"
fi
if [[ "$out" != *"$fixture"* ]]; then
  fail "init failure: stderr must name installation source '$fixture', got: $out"
fi
if [[ "$out" != *"keep it deprecated until guild moves"* ]]; then
  fail "init failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"
fi

check_fail_bin="$work/telar-check-fail"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'if [ "${1:-}" = "init" ]; then exit 0; fi' \
  'echo "check error: missing export RemovedExport" >&2' \
  'exit 1' >"$check_fail_bin"
chmod +x "$check_fail_bin"

out=""
status=0
out="$("$repo/scripts/check-installation-compat.sh" "$check_fail_bin" "$fixture" 2>&1 >/dev/null)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "check failure: expected non-zero exit, got 0"
fi
if [[ "$out" != *"$fixture"* ]]; then
  fail "check failure: stderr must name installation source '$fixture', got: $out"
fi
if [[ "$out" != *"keep it deprecated until guild moves"* ]]; then
  fail "check failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"
fi

ok_bin="$work/telar-ok"
printf '%s\n' '#!/usr/bin/env bash' 'exit 0' >"$ok_bin"
chmod +x "$ok_bin"

out=""
status=0
out="$("$repo/scripts/check-installation-compat.sh" "$ok_bin" "$fixture" 2>&1)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "success case: expected exit 0, got $status: $out"
fi
if [ -n "$out" ]; then
  fail "success case: expected silent output, got: $out"
fi

repo_fixture="$work/repo-fixture"
mkdir -p "$repo_fixture/installation"
cat >"$repo_fixture/package.json" <<'EOF'
{
  "name": "fixture-installation",
  "private": true,
  "type": "module",
  "scripts": {
    "test": "node test.mjs"
  }
}
EOF
cat >"$repo_fixture/test.mjs" <<'EOF'
import { execFileSync } from "node:child_process";

if (process.env.CI) {
  console.error("UNTRUSTED_BINARY: TELAR_BIN is not accepted when CI is set");
  process.exit(1);
}
if (process.env.TELAR_SEAT || process.env.TELAR_INSTANCE) {
  console.error("LEAKED_ENV: TELAR_SEAT or TELAR_INSTANCE stayed set");
  process.exit(1);
}
for (const key of [
  "GH_TOKEN",
  "GITHUB_TOKEN",
  "GH_ENTERPRISE_TOKEN",
  "GITHUB_ENTERPRISE_TOKEN",
  "ACTIONS_RUNTIME_TOKEN",
  "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
]) {
  if (process.env[key]) {
    console.error("LEAKED_TOKEN: " + key + " stayed set in track-a");
    process.exit(1);
  }
}
const bin = process.env.TELAR_BIN;
if (!bin) {
  console.error("MISSING_BIN: TELAR_BIN not set");
  process.exit(1);
}
const raw = execFileSync(bin, ["status", "--json"], { encoding: "utf8" });
const parsed = JSON.parse(raw);
if (typeof parsed.legacyField !== "string") {
  console.error("BREAKING_JSON: missing legacyField in telar status --json");
  process.exit(1);
}
const attr = execFileSync("git", ["check-attr", "linguist-generated", "--", "generated.txt"], { encoding: "utf8" });
if (!attr.includes("linguist-generated: true")) {
  console.error("MISSING_GIT_WORKTREE: expected git check-attr to read .gitattributes, got: " + attr);
  process.exit(1);
}
EOF
printf '%s\n' 'generated.txt linguist-generated=true' >"$repo_fixture/.gitattributes"
printf '%s\n' 'export default {};' >"$repo_fixture/installation/telar.config.ts"

init_marker="$work/init-ran"
track_b_marker="$work/track-b-ran"
check_marker="$work/check-ran"
json_ok_bin="$work/telar-json-ok"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'assert_no_tokens() {' \
  '  for key in GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN ACTIONS_RUNTIME_TOKEN ACTIONS_ID_TOKEN_REQUEST_TOKEN; do' \
  '    if [ -n "${!key:-}" ]; then' \
  '      echo "$1 leaked $key" >&2' \
  '      exit 1' \
  '    fi' \
  '  done' \
  '}' \
  'case "${1:-}" in' \
  '  init)' \
  '    assert_no_tokens init' \
  "    touch \"$init_marker\"" \
  '    exit 0' \
  '    ;;' \
  '  check)' \
  '    assert_no_tokens check' \
  "    touch \"$check_marker\"" \
  '    exit 0' \
  '    ;;' \
  '  test)' \
  '    if [ -n "${CI:-}" ] || [ -n "${TELAR_SEAT:-}" ] || [ -n "${TELAR_INSTANCE:-}" ]; then' \
  '      echo "track-b leaked env" >&2' \
  '      exit 1' \
  '    fi' \
  '    assert_no_tokens track-b' \
  "    touch \"$track_b_marker\"" \
  '    exit 0' \
  '    ;;' \
  '  status)' \
  '    echo '\''{"legacyField":"ok"}'\''' \
  '    exit 0' \
  '    ;;' \
  '  *) exit 1 ;;' \
  'esac' >"$json_ok_bin"
chmod +x "$json_ok_bin"

real_pnpm="$(command -v pnpm)"
install_marker="$work/install-ran"
fake_pnpm_dir="$work/fake-bin"
mkdir -p "$fake_pnpm_dir"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'if [ "${1:-}" = "install" ]; then' \
  '  for key in GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN ACTIONS_RUNTIME_TOKEN ACTIONS_ID_TOKEN_REQUEST_TOKEN; do' \
  '    if [ -n "${!key:-}" ]; then' \
  '      echo "pnpm install leaked $key" >&2' \
  '      exit 1' \
  '    fi' \
  '  done' \
  '  mkdir -p node_modules' \
  "  touch \"$install_marker\"" \
  '  exit 0' \
  'fi' \
  "exec \"$real_pnpm\" \"\$@\"" >"$fake_pnpm_dir/pnpm"
chmod +x "$fake_pnpm_dir/pnpm"
printf '%s\n' 'lockfileVersion: 9.0' >"$repo_fixture/pnpm-lock.yaml"

out=""
status=0
out="$(
  PATH="$fake_pnpm_dir:$PATH" \
  CI=true \
  TELAR_SEAT=telar/s-000001 \
  TELAR_INSTANCE=telar \
  GH_TOKEN=dummy-gh-token \
  GITHUB_TOKEN=dummy-github-token \
  GH_ENTERPRISE_TOKEN=dummy-ghe-token \
  GITHUB_ENTERPRISE_TOKEN=dummy-github-ghe-token \
  ACTIONS_RUNTIME_TOKEN=dummy-runtime-token \
  ACTIONS_ID_TOKEN_REQUEST_TOKEN=dummy-oidc-token \
  "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1
)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "repo-dir success: expected exit 0, got $status: $out"
fi
if [ -n "$out" ]; then
  fail "repo-dir success: expected silent output, got: $out"
fi
if [ ! -f "$init_marker" ]; then
  fail "repo-dir success: expected telar init to run without GitHub tokens"
fi
if [ ! -f "$check_marker" ]; then
  fail "repo-dir success: expected telar check to run"
fi
if [ ! -f "$install_marker" ]; then
  fail "repo-dir success: expected pnpm install to run without GitHub tokens"
fi
if [ ! -f "$track_b_marker" ]; then
  fail "repo-dir success: expected installation telar test track to run"
fi

release_tarball="$work/release.tar.gz"
tar -czf "$release_tarball" -C "$work" repo-fixture
gh_view_marker="$work/gh-view-ran"
gh_tarball_marker="$work/gh-tarball-ran"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'if [ "${GH_TOKEN:-}" != "dummy-gh-token" ]; then' \
  '  echo "gh missing expected GH_TOKEN" >&2' \
  '  exit 1' \
  'fi' \
  'if [ "${1:-}" = "release" ] && [ "${2:-}" = "view" ]; then' \
  "  touch \"$gh_view_marker\"" \
  '  echo "v1.0.0"' \
  '  exit 0' \
  'fi' \
  'if [ "${1:-}" = "api" ] && [ "${2:-}" = "repos/example/install/tarball/v1.0.0" ]; then' \
  "  touch \"$gh_tarball_marker\"" \
  "  cat \"$release_tarball\"" \
  '  exit 0' \
  'fi' \
  'echo "unexpected gh invocation: $*" >&2' \
  'exit 1' >"$fake_pnpm_dir/gh"
chmod +x "$fake_pnpm_dir/gh"

rm -f "$init_marker" "$check_marker" "$install_marker" "$track_b_marker"
out=""
status=0
out="$(
  PATH="$fake_pnpm_dir:$PATH" \
  CI=true \
  TELAR_SEAT=telar/s-000001 \
  TELAR_INSTANCE=telar \
  GH_TOKEN=dummy-gh-token \
  GITHUB_TOKEN=dummy-github-token \
  GH_ENTERPRISE_TOKEN=dummy-ghe-token \
  GITHUB_ENTERPRISE_TOKEN=dummy-github-ghe-token \
  ACTIONS_RUNTIME_TOKEN=dummy-runtime-token \
  ACTIONS_ID_TOKEN_REQUEST_TOKEN=dummy-oidc-token \
  "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" --github example/install 2>&1
)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "github source success: expected exit 0, got $status: $out"
fi
if [ -n "$out" ]; then
  fail "github source success: expected silent output, got: $out"
fi
if [ ! -f "$gh_view_marker" ] || [ ! -f "$gh_tarball_marker" ]; then
  fail "github source success: expected gh release view and tarball api to receive GH_TOKEN"
fi
if [ ! -f "$init_marker" ] || [ ! -f "$check_marker" ] || [ ! -f "$install_marker" ] || [ ! -f "$track_b_marker" ]; then
  fail "github source success: expected init, check, pnpm install, and track-b to run without GitHub tokens"
fi
rm -f "$repo_fixture/pnpm-lock.yaml"

json_break_bin="$work/telar-json-break"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'case "${1:-}" in' \
  '  init|check|test) exit 0 ;;' \
  '  status)' \
  '    echo '\''{}'\''' \
  '    exit 0' \
  '    ;;' \
  '  *) exit 1 ;;' \
  'esac' >"$json_break_bin"
chmod +x "$json_break_bin"

out=""
status=0
out="$(CI=true "$repo/scripts/check-installation-compat.sh" "$json_break_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1 >/dev/null)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "breaking JSON: expected non-zero exit, got 0"
fi
if [[ "$out" != *"$fixture"* ]]; then
  fail "breaking JSON: stderr must name installation source '$fixture', got: $out"
fi
if [[ "$out" != *"keep it deprecated until guild moves"* ]]; then
  fail "breaking JSON: stderr must name fix 'keep it deprecated until guild moves', got: $out"
fi
if [[ "$out" != *"BREAKING_JSON"* ]]; then
  fail "breaking JSON: stderr must include test output, got: $out"
fi

track_b_fail_bin="$work/telar-track-b-fail"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'case "${1:-}" in' \
  '  init|check) exit 0 ;;' \
  '  test)' \
  '    echo "scenario failure: unexpected output" >&2' \
  '    exit 1' \
  '    ;;' \
  '  status)' \
  '    echo '\''{"legacyField":"ok"}'\''' \
  '    exit 0' \
  '    ;;' \
  '  *) exit 1 ;;' \
  'esac' >"$track_b_fail_bin"
chmod +x "$track_b_fail_bin"

out=""
status=0
out="$(CI=true "$repo/scripts/check-installation-compat.sh" "$track_b_fail_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1 >/dev/null)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "track-b failure: expected non-zero exit, got 0"
fi
if [[ "$out" != *"keep it deprecated until guild moves"* ]]; then
  fail "track-b failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"
fi
if [[ "$out" != *"scenario failure: unexpected output"* ]]; then
  fail "track-b failure: stderr must include track-b output, got: $out"
fi

vitest_fixture="$work/vitest-fixture"
mkdir -p "$vitest_fixture/tests" "$vitest_fixture/installation"
cat >"$vitest_fixture/package.json" <<'EOF'
{
  "name": "vitest-fixture-installation",
  "private": true,
  "type": "module",
  "devDependencies": {
    "vitest": "1.0.0"
  }
}
EOF
printf '%s\n' 'export default {};' >"$vitest_fixture/vitest.config.ts"
printf '%s\n' 'export default {};' >"$vitest_fixture/installation/telar.config.ts"
cat >"$vitest_fixture/tests/selected-compat.test.mjs" <<'EOF'
import { execFileSync } from "node:child_process";

const bin = process.env.TELAR_BIN;
if (!bin) {
  console.error("MISSING_BIN: TELAR_BIN not set");
  process.exit(1);
}
const parsed = JSON.parse(execFileSync(bin, ["status", "--json"], { encoding: "utf8" }));
if (typeof parsed.legacyField !== "string") {
  console.error("BREAKING_JSON: missing legacyField in selected test");
  process.exit(1);
}
EOF
cat >"$vitest_fixture/tests/unselected-fail.test.mjs" <<'EOF'
console.error("UNSELECTED_TEST_RAN");
process.exit(1);
EOF
cat >"$vitest_fixture/tests/slow.test.mjs" <<'EOF'
console.error("SLOW_VITEST_PARTIAL");
setTimeout(() => {}, 30000);
EOF

fake_vitest_dir="$work/fake-vitest-bin"
mkdir -p "$fake_vitest_dir"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'set -euo pipefail' \
  'if [ "${1:-}" = "exec" ] && [ "${2:-}" = "vitest" ] && [ "${3:-}" = "run" ]; then' \
  '  shift 3' \
  '  if [ "$#" -gt 0 ]; then' \
  '    for p in "$@"; do' \
  '      node "$p"' \
  '    done' \
  '    exit 0' \
  '  fi' \
  '  for p in tests/*.test.mjs; do' \
  '    node "$p"' \
  '  done' \
  '  exit 0' \
  'fi' \
  'if [ "${1:-}" = "run" ] && [ "${2:-}" = "test:compat" ]; then' \
  '  node tests/selected-compat.test.mjs' \
  '  exit 0' \
  'fi' \
  "exec \"$real_pnpm\" \"\$@\"" >"$fake_vitest_dir/pnpm"
chmod +x "$fake_vitest_dir/pnpm"

out=""
status=0
out="$(
  PATH="$fake_vitest_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" "$fixture" \
    --repo-dir "$vitest_fixture" \
    --test-path tests/selected-compat.test.mjs 2>&1
)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "test-path success: expected exit 0 skipping unselected failing test, got $status: $out"
fi
if [ -n "$out" ]; then
  fail "test-path success: expected silent output, got: $out"
fi

out=""
status=0
out="$(
  PATH="$fake_vitest_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$json_break_bin" "$fixture" \
    --repo-dir "$vitest_fixture" \
    --test-path tests/selected-compat.test.mjs 2>&1 >/dev/null
)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "test-path breaking JSON: expected non-zero exit, got 0"
fi
if [[ "$out" != *"BREAKING_JSON"* ]]; then
  fail "test-path breaking JSON: stderr must include selected test failure, got: $out"
fi
if [[ "$out" != *"keep it deprecated until guild moves"* ]]; then
  fail "test-path breaking JSON: stderr must include deprecation guidance, got: $out"
fi

cat >"$vitest_fixture/package.json" <<'EOF'
{
  "name": "vitest-fixture-installation",
  "private": true,
  "type": "module",
  "scripts": {
    "test:compat": "node tests/selected-compat.test.mjs"
  },
  "devDependencies": {
    "vitest": "1.0.0"
  }
}
EOF
out=""
status=0
out="$(
  PATH="$fake_vitest_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" "$fixture" \
    --repo-dir "$vitest_fixture" 2>&1
)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "test:compat fallback: expected exit 0, got $status: $out"
fi

real_date="$(command -v date)"
clock_file="$work/fake-clock"
fake_clock_dir="$work/fake-clock-bin"
mkdir -p "$fake_clock_dir"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'if [ "${1:-}" = "+%s" ]; then' \
  "  cat \"$clock_file\"" \
  '  exit 0' \
  'fi' \
  "exec \"$real_date\" \"\$@\"" >"$fake_clock_dir/date"
chmod +x "$fake_clock_dir/date"

echo 1000 >"$clock_file"
summary_file="$work/step-summary.md"
: >"$summary_file"
t0=$SECONDS
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$fake_vitest_dir:$PATH" \
  GITHUB_STEP_SUMMARY="$summary_file" \
  "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" "$fixture" \
    --repo-dir "$vitest_fixture" \
    --test-path tests/slow.test.mjs \
    --timeout 1 2>&1 >/dev/null
)" || status=$?
elapsed=$((SECONDS - t0))
if [ "$status" -eq 0 ]; then
  fail "vitest timeout: expected non-zero exit, got 0"
fi
if [ "$elapsed" -gt 8 ]; then
  fail "vitest timeout: expected timeout around 1s, took ${elapsed}s"
fi
if [[ "$out" != *'timed out after 1s during slow step "vitest"'* ]]; then
  fail "vitest timeout: stderr must name slow step vitest at 1s, got: $out"
fi
if [[ "$out" != *"SLOW_VITEST_PARTIAL"* ]]; then
  fail "vitest timeout: stderr must include partial log, got: $out"
fi
summary_text="$(cat "$summary_file")"
if [[ "$summary_text" != *'timed out after 1s during slow step "vitest"'* ]]; then
  fail "vitest timeout: GITHUB_STEP_SUMMARY must name slow step vitest at 1s, got: $summary_text"
fi

slow_scenarios_bin="$work/telar-slow-scenarios"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'case "${1:-}" in' \
  '  init|check) exit 0 ;;' \
  '  status)' \
  "    echo 1009 >\"$clock_file\"" \
  '    echo '\''{"legacyField":"ok"}'\''' \
  '    exit 0' \
  '    ;;' \
  '  test)' \
  '    echo "SLOW_SCENARIO_PARTIAL" >&2' \
  '    sleep 30' \
  '    ;;' \
  '  *) exit 1 ;;' \
  'esac' >"$slow_scenarios_bin"
chmod +x "$slow_scenarios_bin"

echo 1000 >"$clock_file"
t0=$SECONDS
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$fake_vitest_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$slow_scenarios_bin" "$fixture" \
    --repo-dir "$vitest_fixture" \
    --test-path tests/selected-compat.test.mjs \
    --deadline 1010 2>&1 >/dev/null
)" || status=$?
elapsed=$((SECONDS - t0))
if [ "$status" -eq 0 ]; then
  fail "scenarios timeout: expected non-zero exit, got 0"
fi
if [ "$elapsed" -gt 8 ]; then
  fail "scenarios timeout: expected timeout around 1s, took ${elapsed}s"
fi
if [[ "$out" != *'timed out after 1s during slow step "scenarios"'* ]]; then
  fail "scenarios timeout: stderr must name slow step scenarios at 1s, got: $out"
fi
if [[ "$out" != *"SLOW_SCENARIO_PARTIAL"* ]]; then
  fail "scenarios timeout: stderr must include partial log, got: $out"
fi

shared_check_marker="$work/shared-check-ran"
shared_deadline_bin="$work/telar-shared-deadline"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'case "${1:-}" in' \
  '  init)' \
  "    echo 1010 >\"$clock_file\"" \
  '    exit 0' \
  '    ;;' \
  '  check)' \
  "    touch \"$shared_check_marker\"" \
  '    exit 0' \
  '    ;;' \
  '  *) exit 1 ;;' \
  'esac' >"$shared_deadline_bin"
chmod +x "$shared_deadline_bin"

echo 1000 >"$clock_file"
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$shared_deadline_bin" "$fixture" \
    --deadline 1010 2>&1 >/dev/null
)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "shared deadline exhausted: expected non-zero exit, got 0"
fi
if [ -f "$shared_check_marker" ]; then
  fail "shared deadline exhausted: must not invoke check after init consumed the shared deadline"
fi
if [[ "$out" != *'timed out after 0s during slow step "check"'* ]]; then
  fail "shared deadline exhausted: stderr must name active phase check at 0s, got: $out"
fi

expired_marker="$work/expired-init-ran"
expired_bin="$work/telar-expired"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  "touch \"$expired_marker\"" \
  'exit 0' >"$expired_bin"
chmod +x "$expired_bin"

echo 1000 >"$clock_file"
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$PATH" \
  "$repo/scripts/check-installation-compat.sh" "$expired_bin" "$fixture" \
    --deadline 999 2>&1 >/dev/null
)" || status=$?
if [ "$status" -eq 0 ]; then
  fail "expired deadline: expected non-zero exit, got 0"
fi
if [ -f "$expired_marker" ]; then
  fail "expired deadline: must not invoke init after deadline passed"
fi
if [[ "$out" != *'timed out after 0s during slow step "init"'* ]]; then
  fail "expired deadline: stderr must name init at 0s, got: $out"
fi

build_step="$work/build-telar.sh"
yq -r '.jobs["check-guild"].steps[] | select(.name == "Build telar") | .run' "$repo/.github/workflows/ci.yml" >"$build_step"
if [ ! -s "$build_step" ]; then
  fail "slow build: could not extract Build telar step from ci.yml"
fi

fake_build_dir="$work/fake-build-bin"
mkdir -p "$fake_build_dir"
cargo_ran_marker="$work/cargo-ran"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  "touch \"$cargo_ran_marker\"" \
  'echo "SLOW_CARGO_BUILD" >&2' \
  'sleep 30' >"$fake_build_dir/cargo"
chmod +x "$fake_build_dir/cargo"

if ! command -v timeout >/dev/null 2>&1 || ! timeout --kill-after=1s 1 true >/dev/null 2>&1; then
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'set -euo pipefail' \
    'while [[ "${1:-}" == --* ]]; do shift; done' \
    'secs="${1%s}"; shift' \
    'perl -e '\''setpgrp(0, 0); exec { $ARGV[0] } @ARGV or exit 127'\'' -- "$@" &' \
    'cmd_pid=$!' \
    'marker="$(mktemp)"' \
    'rm -f "$marker"' \
    '( sleep "$secs" & sp=$!; trap '\''kill "$sp" 2>/dev/null || true; exit 0'\'' TERM INT; wait "$sp" 2>/dev/null || exit 0; : >"$marker"; kill -TERM -"$cmd_pid" 2>/dev/null || kill -TERM "$cmd_pid" 2>/dev/null || true ) </dev/null >/dev/null 2>&1 &' \
    'wd_pid=$!' \
    'rc=0; wait "$cmd_pid" 2>/dev/null || rc=$?' \
    'kill "$wd_pid" 2>/dev/null || true; wait "$wd_pid" 2>/dev/null || true' \
    'if [ -f "$marker" ]; then rm -f "$marker"; exit 124; fi' \
    'exit "$rc"' >"$fake_build_dir/timeout"
  chmod +x "$fake_build_dir/timeout"
fi

echo 1000 >"$clock_file"
rm -f "$cargo_ran_marker"
build_summary="$work/build-summary.md"
: >"$build_summary"
t0=$SECONDS
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$fake_build_dir:$PATH" \
  DEADLINE=1001 \
  GITHUB_STEP_SUMMARY="$build_summary" \
  bash -e "$build_step" 2>&1 >/dev/null
)" || status=$?
elapsed=$((SECONDS - t0))
if [ "$status" -ne 1 ]; then
  fail "slow build: expected exit 1, got $status: $out"
fi
if [ "$elapsed" -gt 8 ]; then
  fail "slow build: expected timeout around 1s, took ${elapsed}s"
fi
if [ ! -f "$cargo_ran_marker" ]; then
  fail "slow build: expected cargo to be invoked before timing out"
fi
if [[ "$out" != *"SLOW_CARGO_BUILD"* ]]; then
  fail "slow build: stderr must include cargo output, got: $out"
fi
if [[ "$out" != *'timed out after 1s during slow step "build telar"'* ]]; then
  fail "slow build: stderr must name slow step build telar at 1s, got: $out"
fi
if [[ "$(cat "$build_summary")" != *'timed out after 1s during slow step "build telar"'* ]]; then
  fail "slow build: GITHUB_STEP_SUMMARY must name slow step build telar at 1s, got: $(cat "$build_summary")"
fi

echo 1000 >"$clock_file"
rm -f "$cargo_ran_marker"
: >"$build_summary"
out=""
status=0
out="$(
  PATH="$fake_clock_dir:$fake_build_dir:$PATH" \
  DEADLINE=999 \
  GITHUB_STEP_SUMMARY="$build_summary" \
  bash -e "$build_step" 2>&1 >/dev/null
)" || status=$?
if [ "$status" -ne 1 ]; then
  fail "expired build deadline: expected exit 1, got $status: $out"
fi
if [ -f "$cargo_ran_marker" ]; then
  fail "expired build deadline: must not invoke cargo when deadline already passed"
fi
if [[ "$out" != *'timed out after 0s during slow step "build telar"'* ]]; then
  fail "expired build deadline: stderr must name build telar at 0s, got: $out"
fi

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "check-installation-compat-test: init failure, check failure, silent success, repo-dir breaking-JSON, --test-path subset, test:compat, shared-deadline, and slow-build tests pass"
