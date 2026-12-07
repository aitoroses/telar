#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failed=0

fixture() {
  rm -rf "$work/workflows"
  cp -R "$repo/.github/workflows" "$work/workflows"
  [ -z "$1" ] || yq -i "$1" "$work/workflows/release.yml"
}

expect() {
  local want="$1" label="$2" edit="$3" message="${4:-}" out status=0
  fixture "$edit"
  out="$("$repo/scripts/ci-lint.sh" "$work/workflows" 2>&1)" || status=$?
  if [ "$want" = pass ] && [ "$status" -ne 0 ]; then
    echo "ci-lint-test: $label: want pass, got exit $status: $out" >&2
    failed=1
  elif [ "$want" = fail ] && { [ "$status" -eq 0 ] || [[ "$out" != *"$message"* ]]; }; then
    echo "ci-lint-test: $label: want a failure naming '$message', got exit $status: $out" >&2
    failed=1
  fi
}

group="concurrency.group: release-\${{ github.ref }} exactly"
guard="its if is exactly"
release='(.jobs["release-please"].steps[] | select(.id == "release")).if'

expect pass "the workflows as they are" ""
expect fail "a group keyed by event" ".concurrency.group = \"release-\${{ github.event_name == 'schedule' && 'schedule' || github.ref }}\"" "$group"
expect fail "a group keyed by run" ".concurrency.group = \"release-\${{ github.run_id }}\"" "$group"
expect fail "a pending check a tick bypasses" "$release = \"\${{ !steps.pending.outputs.commit || github.event_name == 'schedule' }}\"" "$guard"
expect fail "no pending check" "$release = \"\${{ steps.gate.outputs.go == 'true' || github.event_name == 'schedule' }}\"" "$guard"
expect fail "a pending check only inside a string" "$release = \"\${{ github.event_name != 'x && !steps.pending.outputs.commit && y' }}\"" "$guard"

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "ci-lint-test: the release lint passes main's workflows and refuses 5 release-race mutants"
