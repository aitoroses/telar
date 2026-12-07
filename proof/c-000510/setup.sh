#!/bin/sh
set -eu
R="${1:-/tmp/c510}"
DIR="$(cd "$(dirname "$0")" && pwd)"
TARGET="$(cargo metadata --format-version 1 --no-deps | jq -r .target_directory)"
cargo build --locked -q -p telar-cli
"$DIR/fixture.sh" "$TARGET/debug/telar" "$R"
if [ "${2:-}" = base ]; then
  BASE="$(git merge-base HEAD origin/main)"
  git worktree remove --force "$R-base" >/dev/null 2>&1 || true
  rm -rf "$R-base"
  git worktree add --detach "$R-base" "$BASE" >/dev/null 2>&1
  CARGO_TARGET_DIR="$R-base-target" cargo build --locked -q -p telar-cli --manifest-path "$R-base/Cargo.toml"
fi
