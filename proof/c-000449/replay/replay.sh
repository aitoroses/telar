#!/bin/sh
set -eu
OLD="$1"
NEW="$2"
SRC="$(cd "$(dirname "$0")" && pwd)"
R="$(mktemp -d /private/tmp/c449-replay.XXXXXX)"
mkdir -p "$R/team" "$R/bin"
cp "$SRC/installation.ts" "$R/team/"
printf '#!/bin/sh\ncase "$1" in\n  wake-new) cat >/dev/null; printf %s\\\\n %s ;;\n  wake-resume) cat >/dev/null; printf %s\\\\n %s ;;\n  poll) printf %s\\\\n %s ;;\nesac\n' "'%s'" "'{\"ref\":\"thread-1\",\"state\":\"working\"}'" "'%s'" "'{\"ref\":\"thread-1\",\"state\":\"working\"}'" "'%s'" "'{\"ref\":\"thread-1\",\"state\":\"idle\"}'" > "$R/bin/fake-agent"
chmod 755 "$R/bin/fake-agent"
printf '{}' > "$R/team/empty.json"
cd "$R/team"
export XDG_CONFIG_HOME="$R/cfg" XDG_DATA_HOME="$R/data" XDG_STATE_HOME="$R/state" PATH="$R/bin:/usr/bin:/bin"
"$OLD" init ./installation.ts >/dev/null
cp "$SRC/telar.config.ts" "$R/team/"
"$OLD" check >/dev/null
"$OLD" host --once >/dev/null 2>&1
TELAR_SEAT=acme/s-000001 "$OLD" answer c-000001 empty.json >/dev/null
"$OLD" host --once >/dev/null 2>&1
"$OLD" replay
"$NEW" replay
