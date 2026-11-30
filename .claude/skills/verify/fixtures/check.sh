#!/bin/sh
set -eu
dir="$(cd "$(dirname "$0")" && pwd)"
cat >>"$dir/checks.log"
echo >>"$dir/checks.log"
if [ -f "$dir/checks.green" ]; then printf '{"ok":true}\n'; else printf '{"ok":null}\n'; fi
