#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
for arg in "$@"; do
  if [ "$arg" = "--plan" ]; then
    echo all
    exit 0
  fi
done
print_bins() {
  local label="$1"
  echo "=== BINS_${label} ==="
  date -u +"%Y-%m-%dT%H:%M:%SZ"
  cat /proc/loadavg
  cargo test --locked -p telar-cli --no-run --message-format=json 2>/dev/null | python3 -c '
import hashlib, json, os, sys
seen = set()
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    exe = msg.get("executable")
    if exe and exe not in seen and os.path.isfile(exe):
        seen.add(exe)
        st = os.stat(exe)
        h = hashlib.sha256(open(exe, "rb").read()).hexdigest()
        print(f"BIN {exe} ino={st.st_ino} size={st.st_size} sha256={h}")
'
  if [ -f target/debug/telar ]; then
    ls -li target/debug/telar
    sha256sum target/debug/telar
  fi
}
echo "=== DIAG_META ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
git rev-parse HEAD HEAD^{tree}
rustc -Vv
cargo -V
cargo nextest -V
nproc
echo "CARGO_INCREMENTAL=${CARGO_INCREMENTAL:-unset}"
echo "TMPDIR=${TMPDIR:-unset}"
cat .config/nextest.toml
cargo metadata --offline --no-deps --format-version 1 | python3 -c 'import json,sys; m=json.load(sys.stdin); print("target_directory=", m.get("target_directory"), "build_directory=", m.get("build_directory"))'
cat /proc/loadavg
test_cache="$(mktemp -d)"
trap 'rm -rf "$test_cache"' EXIT
export TELAR_TEST_CACHE_DIR="$test_cache"
echo "=== CTRL_A_COMPILE_CLI_START ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
cat /proc/loadavg
cargo nextest run --locked -p telar-cli --no-run
print_bins "AFTER_A"
echo "=== CTRL_B_COMMON_FILTER_START ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
cat /proc/loadavg
cargo nextest run --locked -p telar-cli -p telar-scratch -p telar-powers --no-tests=fail --no-fail-fast -E 'test(/conversation_requests_host::/) | test(/conversation_requests_reconcile::tests::conversation_requests_(missing_seat_state|unreadable_seat_state|launch_first_and_pass_first|once_host_exposes|multi_once_host_exposes|single_host_loop_exposes|multi_host_loop_exposes|restart_preserves_ended_seat_root|single_profile_missing_state|failed_stderr_and_readonly_host_log|readonly_refusal_reports_dir)/)'
print_bins "AFTER_B"
echo "=== CTRL_C_CLI_FILTER_START ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
cat /proc/loadavg
cargo nextest run --locked -p telar-cli --no-tests=fail --no-fail-fast -E 'test(/conversation_requests_host::/) | test(/conversation_requests_reconcile::/) | test(/conversation_admit::admit_seam::/)'
print_bins "AFTER_C"
echo "=== CTRL_D_COMBINED_START ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
cat /proc/loadavg
cargo nextest run --locked -p telar-cli -p telar-scratch -p telar-powers --no-fail-fast
print_bins "AFTER_D"
echo "=== DIAG_DONE ==="
date -u +"%Y-%m-%dT%H:%M:%SZ"
cat /proc/loadavg
