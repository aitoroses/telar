#!/usr/bin/env bash
set -uo pipefail
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
RUN="$($S new cancel-scenario | sed -n 's/^run dir: //p')"
trap '$S cleanup "$RUN" >/dev/null' EXIT
$S installation "$RUN" h cancel-children.scenario.json >/dev/null
$S in "$RUN" h init init ./installation.mjs >/dev/null
$S in "$RUN" h test test 2>&1 | grep -v '^telar test'
