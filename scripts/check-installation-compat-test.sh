#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
real_pnpm="$(command -v pnpm)"
real_date="$(command -v date)"

make_fixture() {
  local dir="$1"
  cat >"$dir/missing-export.mjs" <<'EOF'
import { RemovedExport } from "@aitoroses/telar";
export default RemovedExport;
EOF
}

make_json_bins() {
  local dir="$1"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'case "${1:-}" in' \
    '  init|check|test) exit 0 ;;' \
    '  status) echo '\''{"legacyField":"ok"}'\''; exit 0 ;;' \
    '  *) exit 1 ;;' \
    'esac' >"$dir/telar-json-ok"
  chmod +x "$dir/telar-json-ok"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'case "${1:-}" in' \
    '  init|check|test) exit 0 ;;' \
    '  status) echo '\''{}'\''; exit 0 ;;' \
    '  *) exit 1 ;;' \
    'esac' >"$dir/telar-json-break"
  chmod +x "$dir/telar-json-break"
}

make_vitest_fixture() {
  local dir="$1"
  local vitest_fixture="$dir/vitest-fixture"
  mkdir -p "$vitest_fixture/tests" "$vitest_fixture/installation" "$dir/fake-vitest-bin"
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
    "exec \"$real_pnpm\" \"\$@\"" >"$dir/fake-vitest-bin/pnpm"
  chmod +x "$dir/fake-vitest-bin/pnpm"
}

make_fake_clock() {
  local dir="$1"
  mkdir -p "$dir/fake-clock-bin"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'if [ "${1:-}" = "+%s" ]; then' \
    "  cat \"$dir/fake-clock\"" \
    '  exit 0' \
    'fi' \
    "exec \"$real_date\" \"\$@\"" >"$dir/fake-clock-bin/date"
  chmod +x "$dir/fake-clock-bin/date"
}

write_stub() {
  { echo '#!/usr/bin/env bash'; cat; } >"$1"
  chmod +x "$1"
}

group_publication() {
  local dir="$1" failed=0 out status mode
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fake_clock "$dir"
  echo 1000 >"$dir/fake-clock"
  export RECORD="$dir/record"
  write_stub "$dir/gh" <<'STUB'
echo "$*" >>"$RECORD"
[ "$(wc -l <"$RECORD")" -le 3 ] || exit 20
[[ "$*" == "release view --repo example/install --json tagName,publishedAt,assets"* ]] || exit 17
tag=v1
published=1000
state=new
case "$MODE" in
  old) published=880 ;;
  error) echo "cannot read release" >&2; exit 18 ;;
  ready|changed)
    if [[ "$*" == *" -- v1" ]]; then
      state=uploaded
      if [ "$MODE" = changed ]; then tag=v2; fi
    elif [ "$(wc -l <"$RECORD")" -gt 1 ]; then
      exit 19
    fi ;;
esac
jq -n --arg tag "$tag" --arg state "$state" --argjson published "$published" '
  {tagName:$tag, publishedAt:($published | todateiso8601), assets:[
    {name:"installation.mjs",state:"uploaded",size:5},
    {name:"installation.d.mts",state:$state,size:10}]}'
STUB
  write_stub "$dir/sleep" <<'STUB'
if [ "$1" = 5 ]; then echo waiting >>"$RECORD"; exit 0; fi
exec /bin/sleep "$@"
STUB
  write_stub "$dir/telar" <<'STUB'
echo "$*" >>"$RECORD"
exit 23
STUB
  for mode in ready changed old error deadline; do
    : >"$RECORD"
    status=0
    local deadline=1480
    if [ "$mode" = deadline ]; then deadline=1004; fi
    out="$(PATH="$dir/fake-clock-bin:$dir:$PATH" MODE="$mode" \
      "$repo/scripts/check-installation-compat.sh" "$dir/telar" --github example/install --deadline "$deadline" 2>&1)" || status=$?
    if [ "$mode" = ready ]; then
      [ "$status" -eq 23 ] && [ "$(wc -l <"$RECORD")" -eq 4 ] &&
        grep -qx 'init github:example/install@v1' "$RECORD" && [[ "$out" == *"keep it deprecated"* ]] ||
        fail "expected one pinned wait and one real init failure: $out"
    else
      [ "$status" -eq 1 ] && ! grep -q '^init ' "$RECORD" || fail "$mode: expected refusal before init: $out"
      if [ "$mode" != changed ]; then
        [ "$(wc -l <"$RECORD")" -eq 1 ] || fail "$mode: unexpected retry"
      fi
      case "$mode" in
        old|deadline) [[ "$out" == *"Verify publication"* ]] || fail "$mode: missing asset guidance" ;;
        error) [[ "$out" == *"cannot read release"* ]] || fail "lost gh diagnostic" ;;
        changed) [[ "$out" == *"invalid release tag"* ]] || fail "lost tag mismatch" ;;
      esac
    fi
  done
  return "$failed"
}

group_basic() {
  local dir="$1" failed=0
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fixture "$dir"
  local fixture="$dir/missing-export.mjs"

  local init_fail_bin="$dir/telar-init-fail"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'echo "init error: missing export RemovedExport" >&2' \
    'exit 1' >"$init_fail_bin"
  chmod +x "$init_fail_bin"

  local out="" status=0
  out="$("$repo/scripts/check-installation-compat.sh" "$init_fail_bin" "$fixture" 2>&1 >/dev/null)" || status=$?
  [ "$status" -ne 0 ] || fail "init failure: expected non-zero exit, got 0"
  [[ "$out" == *"$fixture"* ]] || fail "init failure: stderr must name installation source '$fixture', got: $out"
  [[ "$out" == *"keep it deprecated until guild moves"* ]] || fail "init failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"

  local check_fail_bin="$dir/telar-check-fail"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'if [ "${1:-}" = "init" ]; then exit 0; fi' \
    'echo "check error: missing export RemovedExport" >&2' \
    'exit 1' >"$check_fail_bin"
  chmod +x "$check_fail_bin"

  out="" status=0
  out="$("$repo/scripts/check-installation-compat.sh" "$check_fail_bin" "$fixture" 2>&1 >/dev/null)" || status=$?
  [ "$status" -ne 0 ] || fail "check failure: expected non-zero exit, got 0"
  [[ "$out" == *"$fixture"* ]] || fail "check failure: stderr must name installation source '$fixture', got: $out"
  [[ "$out" == *"keep it deprecated until guild moves"* ]] || fail "check failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"

  local ok_bin="$dir/telar-ok"
  printf '%s\n' '#!/usr/bin/env bash' 'exit 0' >"$ok_bin"
  chmod +x "$ok_bin"

  out="" status=0
  out="$("$repo/scripts/check-installation-compat.sh" "$ok_bin" "$fixture" 2>&1)" || status=$?
  [ "$status" -eq 0 ] || fail "success case: expected exit 0, got $status: $out"
  [ -z "$out" ] || fail "success case: expected silent output, got: $out"

  local repo_fixture="$dir/repo-fixture"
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

  local init_marker="$dir/init-ran" track_b_marker="$dir/track-b-ran" check_marker="$dir/check-ran"
  local json_ok_bin="$dir/telar-json-ok"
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

  local install_marker="$dir/install-ran" fake_pnpm_dir="$dir/fake-bin"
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

  out="" status=0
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
  [ "$status" -eq 0 ] || fail "repo-dir success: expected exit 0, got $status: $out"
  [ -z "$out" ] || fail "repo-dir success: expected silent output, got: $out"
  [ -f "$init_marker" ] || fail "repo-dir success: expected telar init to run without GitHub tokens"
  [ -f "$check_marker" ] || fail "repo-dir success: expected telar check to run"
  [ -f "$install_marker" ] || fail "repo-dir success: expected pnpm install to run without GitHub tokens"
  [ -f "$track_b_marker" ] || fail "repo-dir success: expected installation telar test track to run"

  local release_tarball="$dir/release.tar.gz"
  tar -czf "$release_tarball" -C "$dir" repo-fixture
  local gh_view_marker="$dir/gh-view-ran" gh_tarball_marker="$dir/gh-tarball-ran"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'if [ "${GH_TOKEN:-}" != "dummy-gh-token" ]; then' \
    '  echo "gh missing expected GH_TOKEN" >&2' \
    '  exit 1' \
    'fi' \
    'if [ "${1:-}" = "release" ] && [ "${2:-}" = "view" ]; then' \
    "  touch \"$gh_view_marker\"" \
    '  echo "{\"tagName\":\"v1.0.0\",\"publishedAt\":\"2026-01-01T00:00:00Z\",\"assets\":[{\"name\":\"installation.mjs\",\"size\":1,\"state\":\"uploaded\"},{\"name\":\"installation.d.mts\",\"size\":2,\"state\":\"uploaded\"}]}"' \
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
  out="" status=0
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
  [ "$status" -eq 0 ] || fail "github source success: expected exit 0, got $status: $out"
  [ -z "$out" ] || fail "github source success: expected silent output, got: $out"
  if [ ! -f "$gh_view_marker" ] || [ ! -f "$gh_tarball_marker" ]; then
    fail "github source success: expected gh release view and tarball api to receive GH_TOKEN"
  fi
  if [ ! -f "$init_marker" ] || [ ! -f "$check_marker" ] || [ ! -f "$install_marker" ] || [ ! -f "$track_b_marker" ]; then
    fail "github source success: expected init, check, pnpm install, and track-b to run without GitHub tokens"
  fi
  rm -f "$repo_fixture/pnpm-lock.yaml"

  local json_break_bin="$dir/telar-json-break"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'case "${1:-}" in' \
    '  init|check|test) exit 0 ;;' \
    '  status) echo '\''{}'\''; exit 0 ;;' \
    '  *) exit 1 ;;' \
    'esac' >"$json_break_bin"
  chmod +x "$json_break_bin"

  out="" status=0
  out="$(CI=true "$repo/scripts/check-installation-compat.sh" "$json_break_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1 >/dev/null)" || status=$?
  [ "$status" -ne 0 ] || fail "breaking JSON: expected non-zero exit, got 0"
  [[ "$out" == *"$fixture"* ]] || fail "breaking JSON: stderr must name installation source '$fixture', got: $out"
  [[ "$out" == *"keep it deprecated until guild moves"* ]] || fail "breaking JSON: stderr must name fix 'keep it deprecated until guild moves', got: $out"
  [[ "$out" == *"BREAKING_JSON"* ]] || fail "breaking JSON: stderr must include test output, got: $out"

  local track_b_fail_bin="$dir/telar-track-b-fail"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'case "${1:-}" in' \
    '  init|check) exit 0 ;;' \
    '  test) echo "scenario failure: unexpected output" >&2; exit 1 ;;' \
    '  status) echo '\''{"legacyField":"ok"}'\''; exit 0 ;;' \
    '  *) exit 1 ;;' \
    'esac' >"$track_b_fail_bin"
  chmod +x "$track_b_fail_bin"

  out="" status=0
  out="$(CI=true "$repo/scripts/check-installation-compat.sh" "$track_b_fail_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1 >/dev/null)" || status=$?
  [ "$status" -ne 0 ] || fail "track-b failure: expected non-zero exit, got 0"
  [[ "$out" == *"keep it deprecated until guild moves"* ]] || fail "track-b failure: stderr must name fix 'keep it deprecated until guild moves', got: $out"
  [[ "$out" == *"scenario failure: unexpected output"* ]] || fail "track-b failure: stderr must include track-b output, got: $out"

  return "$failed"
}

group_vitest() {
  local dir="$1" failed=0
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fixture "$dir"
  make_json_bins "$dir"
  make_vitest_fixture "$dir"
  local fixture="$dir/missing-export.mjs" vitest_fixture="$dir/vitest-fixture"
  local out="" status=0

  out="$(
    PATH="$dir/fake-vitest-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$dir/telar-json-ok" "$fixture" \
      --repo-dir "$vitest_fixture" \
      --test-path tests/selected-compat.test.mjs 2>&1
  )" || status=$?
  [ "$status" -eq 0 ] || fail "test-path success: expected exit 0 skipping unselected failing test, got $status: $out"
  [ -z "$out" ] || fail "test-path success: expected silent output, got: $out"

  out="" status=0
  out="$(
    PATH="$dir/fake-vitest-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$dir/telar-json-break" "$fixture" \
      --repo-dir "$vitest_fixture" \
      --test-path tests/selected-compat.test.mjs 2>&1 >/dev/null
  )" || status=$?
  [ "$status" -ne 0 ] || fail "test-path breaking JSON: expected non-zero exit, got 0"
  [[ "$out" == *"BREAKING_JSON"* ]] || fail "test-path breaking JSON: stderr must include selected test failure, got: $out"
  [[ "$out" == *"keep it deprecated until guild moves"* ]] || fail "test-path breaking JSON: stderr must include deprecation guidance, got: $out"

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
  out="" status=0
  out="$(
    PATH="$dir/fake-vitest-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$dir/telar-json-ok" "$fixture" \
      --repo-dir "$vitest_fixture" 2>&1
  )" || status=$?
  [ "$status" -eq 0 ] || fail "test:compat fallback: expected exit 0, got $status: $out"

  return "$failed"
}

group_timeout_vitest() {
  local dir="$1" failed=0
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fixture "$dir"
  make_json_bins "$dir"
  make_vitest_fixture "$dir"
  make_fake_clock "$dir"
  local fixture="$dir/missing-export.mjs" vitest_fixture="$dir/vitest-fixture"
  local clock_file="$dir/fake-clock" summary_file="$dir/step-summary.md"

  echo 1000 >"$clock_file"
  : >"$summary_file"
  local t0=$SECONDS out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$dir/fake-vitest-bin:$PATH" \
    GITHUB_STEP_SUMMARY="$summary_file" \
    "$repo/scripts/check-installation-compat.sh" "$dir/telar-json-ok" "$fixture" \
      --repo-dir "$vitest_fixture" \
      --test-path tests/slow.test.mjs \
      --timeout 1 2>&1 >/dev/null
  )" || status=$?
  local elapsed=$((SECONDS - t0))
  [ "$status" -ne 0 ] || fail "vitest timeout: expected non-zero exit, got 0"
  [ "$elapsed" -le 8 ] || fail "vitest timeout: expected timeout around 1s, took ${elapsed}s"
  [[ "$out" == *'timed out after 1s during slow step "vitest"'* ]] || fail "vitest timeout: stderr must name slow step vitest at 1s, got: $out"
  [[ "$out" == *"SLOW_VITEST_PARTIAL"* ]] || fail "vitest timeout: stderr must include partial log, got: $out"
  local summary_text
  summary_text="$(cat "$summary_file")"
  [[ "$summary_text" == *'timed out after 1s during slow step "vitest"'* ]] || fail "vitest timeout: GITHUB_STEP_SUMMARY must name slow step vitest at 1s, got: $summary_text"

  return "$failed"
}

group_timeout_scenarios() {
  local dir="$1" failed=0
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fixture "$dir"
  make_vitest_fixture "$dir"
  make_fake_clock "$dir"
  local fixture="$dir/missing-export.mjs" vitest_fixture="$dir/vitest-fixture"
  local clock_file="$dir/fake-clock"

  local slow_scenarios_bin="$dir/telar-slow-scenarios"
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
  local t0=$SECONDS out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$dir/fake-vitest-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$slow_scenarios_bin" "$fixture" \
      --repo-dir "$vitest_fixture" \
      --test-path tests/selected-compat.test.mjs \
      --deadline 1010 2>&1 >/dev/null
  )" || status=$?
  local elapsed=$((SECONDS - t0))
  [ "$status" -ne 0 ] || fail "scenarios timeout: expected non-zero exit, got 0"
  [ "$elapsed" -le 8 ] || fail "scenarios timeout: expected timeout around 1s, took ${elapsed}s"
  [[ "$out" == *'timed out after 1s during slow step "scenarios"'* ]] || fail "scenarios timeout: stderr must name slow step scenarios at 1s, got: $out"
  [[ "$out" == *"SLOW_SCENARIO_PARTIAL"* ]] || fail "scenarios timeout: stderr must include partial log, got: $out"

  local shared_check_marker="$dir/shared-check-ran" shared_deadline_bin="$dir/telar-shared-deadline"
  printf '%s\n' \
    '#!/usr/bin/env bash' \
    'case "${1:-}" in' \
    "  init) echo 1010 >\"$clock_file\"; exit 0 ;;" \
    "  check) touch \"$shared_check_marker\"; exit 0 ;;" \
    '  *) exit 1 ;;' \
    'esac' >"$shared_deadline_bin"
  chmod +x "$shared_deadline_bin"

  echo 1000 >"$clock_file"
  out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$shared_deadline_bin" "$fixture" \
      --deadline 1010 2>&1 >/dev/null
  )" || status=$?
  [ "$status" -ne 0 ] || fail "shared deadline exhausted: expected non-zero exit, got 0"
  [ ! -f "$shared_check_marker" ] || fail "shared deadline exhausted: must not invoke check after init consumed the shared deadline"
  [[ "$out" == *'timed out after 0s during slow step "check"'* ]] || fail "shared deadline exhausted: stderr must name active phase check at 0s, got: $out"

  local expired_marker="$dir/expired-init-ran" expired_bin="$dir/telar-expired"
  printf '%s\n' '#!/usr/bin/env bash' "touch \"$expired_marker\"" 'exit 0' >"$expired_bin"
  chmod +x "$expired_bin"

  echo 1000 >"$clock_file"
  out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$PATH" \
    "$repo/scripts/check-installation-compat.sh" "$expired_bin" "$fixture" \
      --deadline 999 2>&1 >/dev/null
  )" || status=$?
  [ "$status" -ne 0 ] || fail "expired deadline: expected non-zero exit, got 0"
  [ ! -f "$expired_marker" ] || fail "expired deadline: must not invoke init after deadline passed"
  [[ "$out" == *'timed out after 0s during slow step "init"'* ]] || fail "expired deadline: stderr must name init at 0s, got: $out"

  return "$failed"
}

group_timeout_build() {
  local dir="$1" failed=0
  fail() { echo "check-installation-compat-test: $1" >&2; failed=1; }
  make_fake_clock "$dir"
  local clock_file="$dir/fake-clock" build_step="$dir/build-telar.sh"
  yq -r '.jobs["check-guild"].steps[] | select(.name == "Build telar") | .run' "$repo/.github/workflows/ci.yml" >"$build_step"
  [ -s "$build_step" ] || fail "slow build: could not extract Build telar step from ci.yml"

  local fake_build_dir="$dir/fake-build-bin" cargo_ran_marker="$dir/cargo-ran"
  mkdir -p "$fake_build_dir"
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

  local build_summary="$dir/build-summary.md"
  echo 1000 >"$clock_file"
  rm -f "$cargo_ran_marker"
  : >"$build_summary"
  local t0=$SECONDS out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$fake_build_dir:$PATH" \
    DEADLINE=1001 \
    GITHUB_STEP_SUMMARY="$build_summary" \
    bash -e "$build_step" 2>&1 >/dev/null
  )" || status=$?
  local elapsed=$((SECONDS - t0))
  [ "$status" -eq 1 ] || fail "slow build: expected exit 1, got $status: $out"
  [ "$elapsed" -le 8 ] || fail "slow build: expected timeout around 1s, took ${elapsed}s"
  [ -f "$cargo_ran_marker" ] || fail "slow build: expected cargo to be invoked before timing out"
  [[ "$out" == *"SLOW_CARGO_BUILD"* ]] || fail "slow build: stderr must include cargo output, got: $out"
  [[ "$out" == *'timed out after 1s during slow step "build telar"'* ]] || fail "slow build: stderr must name slow step build telar at 1s, got: $out"
  [[ "$(cat "$build_summary")" == *'timed out after 1s during slow step "build telar"'* ]] || fail "slow build: GITHUB_STEP_SUMMARY must name slow step build telar at 1s, got: $(cat "$build_summary")"

  echo 1000 >"$clock_file"
  rm -f "$cargo_ran_marker"
  : >"$build_summary"
  out="" status=0
  out="$(
    PATH="$dir/fake-clock-bin:$fake_build_dir:$PATH" \
    DEADLINE=999 \
    GITHUB_STEP_SUMMARY="$build_summary" \
    bash -e "$build_step" 2>&1 >/dev/null
  )" || status=$?
  [ "$status" -eq 1 ] || fail "expired build deadline: expected exit 1, got $status: $out"
  [ ! -f "$cargo_ran_marker" ] || fail "expired build deadline: must not invoke cargo when deadline already passed"
  [[ "$out" == *'timed out after 0s during slow step "build telar"'* ]] || fail "expired build deadline: stderr must name build telar at 0s, got: $out"

  return "$failed"
}

pids=()
for fn in group_basic group_publication group_vitest group_timeout_vitest group_timeout_scenarios group_timeout_build; do
  mkdir -p "$work/$fn"
  "$fn" "$work/$fn" >"$work/$fn.log" 2>&1 &
  pids+=("$!:$fn")
done

failed=0
for entry in "${pids[@]}"; do
  pid="${entry%%:*}"
  fn="${entry#*:}"
  if ! wait "$pid"; then
    cat "$work/$fn.log" >&2
    failed=1
  fi
done
[ "$failed" -eq 0 ] || exit 1

echo "check-installation-compat-test: init failure, check failure, silent success, release publication, repo-dir breaking-JSON, --test-path subset, test:compat, shared-deadline, and slow-build tests pass"
