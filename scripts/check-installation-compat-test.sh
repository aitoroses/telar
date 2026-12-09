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
cat >"$init_fail_bin" <<'EOF'
#!/usr/bin/env bash
echo "init error: missing export RemovedExport" >&2
exit 1
EOF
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
cat >"$check_fail_bin" <<'EOF'
#!/usr/bin/env bash
if [ "${1:-}" = "init" ]; then
  exit 0
fi
echo "check error: SyntaxError: The requested module '@aitoroses/telar' does not provide an export named 'RemovedExport'" >&2
exit 1
EOF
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
cat >"$ok_bin" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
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

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "check-installation-compat-test: init failure, check failure, and silent success pass"
