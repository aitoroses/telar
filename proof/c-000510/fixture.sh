#!/bin/sh
set -eu
BIN="$1"
R="$2"
SRC="$(cd "$(dirname "$0")" && pwd)"
rm -rf "$R"
mkdir -p "$R/team" "$R/bin" "$R/cfg" "$R/data" "$R/state"
cp "$SRC/installation.ts" "$R/team/"
cat > "$R/bin/fake-agent" <<'AGENT'
#!/bin/sh
case "$1" in
  wake-new|wake-resume) cat >/dev/null; printf '%s\n' '{"ref":"thread-w1","state":"working"}' ;;
  poll) printf '%s\n' '{"ref":"thread-w1","state":"working"}' ;;
esac
AGENT
chmod 755 "$R/bin/fake-agent"
cat > "$R/env.sh" <<ENV
export XDG_CONFIG_HOME="$R/cfg" XDG_DATA_HOME="$R/data" XDG_STATE_HOME="$R/state" PATH="$R/bin:/usr/bin:/bin"
ENV
. "$R/env.sh"
cd "$R/team"
"$BIN" init ./installation.ts >/dev/null 2>&1
cp "$SRC/telar.config.ts" "$R/team/"
"$BIN" check >/dev/null
"$BIN" resume acme >/dev/null 2>&1 || true
"$BIN" host --once >/dev/null 2>&1
sed 's/"woken-once"/"stuck"/' "$R/state/telar/acme/told/s-000002.json" > "$R/told.json"
mv "$R/told.json" "$R/state/telar/acme/told/s-000002.json"
jq '.imports += [{"source":"github:acme/team-kit@v0.24.0","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]' telar.lock > "$R/lock.json"
mv "$R/lock.json" telar.lock
printf 'T=%s\n' "$BIN" >> "$R/env.sh"
