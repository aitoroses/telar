#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
S=.claude/skills/verify/scripts/verify.sh
$S build >/dev/null
out="$($S new c-000771)"
RUN="$(sed -n 's/^run dir: //p' <<<"$out")"
SCRATCH="$(sed -n 's/^scratch: //p' <<<"$out")"
cp proof/c-000771/*.scenario.json "$SCRATCH/"
names="$(cd proof/c-000771 && ls *.scenario.json)"
$S installation "$RUN" h $names >/dev/null
$S in "$RUN" h init init ./installation.mjs >/dev/null
$S in "$RUN" h test test | grep -v '^telar test' | grep -v '^exit=' || true
exit "$(cat "$RUN/test.exit")"
