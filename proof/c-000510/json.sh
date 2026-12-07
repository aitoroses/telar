#!/bin/sh
set -eu
R="$1"
BASE="$2"
. "$R/env.sh"
cd "$R/team"
sums() { find "$R/cfg" "$R/data" "$R/state" "$R/team" -type f ! -name "*-shm" ! -name "*-wal" | sort | xargs shasum -a 256 | shasum -a 256; }
before="$(sums)"
"$T" status >/dev/null 2>&1
"$T" status --all >/dev/null 2>&1
(cd "$R" && "$T" status >/dev/null 2>&1)
"$T" status --json >/dev/null 2>&1
[ "$before" = "$(sums)" ] && echo "read-only: yes" || echo "read-only: no"
"$BASE" status --json > "$R/base-single.json"
"$T" status --json > "$R/head-single.json"
cmp -s "$R/base-single.json" "$R/head-single.json" && echo "status --json: same as base" || echo "status --json: differs from base"
"$BASE" status --all --json > "$R/base-all.json"
"$T" status --all --json > "$R/head-all.json"
cmp -s "$R/base-all.json" "$R/head-all.json" && echo "status --all --json: same as base" || echo "status --all --json: differs from base"
"$T" status > "$R/head-default.txt"
cmp -s "$R/head-single.json" "$R/head-default.txt" && echo "status default: json" || echo "status default: text"
