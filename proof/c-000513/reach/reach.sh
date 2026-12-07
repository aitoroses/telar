#!/bin/sh
set -eu
OLD="$1"
NEW="$2"
SRC="$(cd "$(dirname "$0")" && pwd)"
R="$(mktemp -d /private/tmp/c513-reach.XXXXXX)"
mkdir -p "$R/team"
printf '#!/bin/sh\ncat >/dev/null\ncat %s/mode\n' "$R/team" > "$R/team/pulls.sh"
chmod 755 "$R/team/pulls.sh"
sed "s|__PULLS__|$R/team/pulls.sh|g" "$SRC/installation.ts" > "$R/team/installation.ts"
echo none > "$R/team/mode"
cd "$R/team"
export XDG_CONFIG_HOME="$R/cfg" XDG_DATA_HOME="$R/data" XDG_STATE_HOME="$R/state" PATH="/usr/bin:/bin"
"$OLD" init ./installation.ts >/dev/null 2>&1
cp "$SRC/telar.config.ts" "$R/team/"
"$OLD" check >/dev/null 2>&1
"$OLD" host --once >/dev/null 2>&1
"$OLD" replay | sed 's/ (.*)//'
"$NEW" host --once >/dev/null 2>&1
WHY="no pull request has head d4606e8e in acme/api"
"$NEW" check 2>/dev/null > "$R/check.txt"
grep '^STUCK ' "$R/check.txt" | awk -v why="$WHY" '{ print "STUCK " $2 (index($0, "github.merged") ? " github.merged" : " no-check") (index($0, why) ? " why" : " no-why") }'
grep -q '^STUCK ' "$R/check.txt" || echo "NO STUCK LINE"
"$NEW" status --json | jq -r '.awaitedChecks[] | "\(.check) \(.args.repo) \(.unobservable.why // "pending")"'
"$NEW" replay | sed 's/ (.*)//'
