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

track_b_marker="$work/track-b-ran"
json_ok_bin="$work/telar-json-ok"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  'case "${1:-}" in' \
  '  init|check) exit 0 ;;' \
  '  test)' \
  '    if [ -n "${CI:-}" ] || [ -n "${TELAR_SEAT:-}" ] || [ -n "${TELAR_INSTANCE:-}" ]; then' \
  '      echo "track-b leaked env" >&2' \
  '      exit 1' \
  '    fi' \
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

out=""
status=0
out="$(CI=true TELAR_SEAT=telar/s-000001 TELAR_INSTANCE=telar "$repo/scripts/check-installation-compat.sh" "$json_ok_bin" "$fixture" --repo-dir "$repo_fixture" 2>&1)" || status=$?
if [ "$status" -ne 0 ]; then
  fail "repo-dir success: expected exit 0, got $status: $out"
fi
if [ -n "$out" ]; then
  fail "repo-dir success: expected silent output, got: $out"
fi
if [ ! -f "$track_b_marker" ]; then
  fail "repo-dir success: expected installation telar test track to run"
fi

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

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "check-installation-compat-test: init failure, check failure, silent success, and repo-dir breaking-JSON tests pass"
