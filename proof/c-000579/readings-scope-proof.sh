#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(git -C "$here" rev-parse --show-toplevel)"
mode="${1:?mode: run|tamper}"
arg="${2:?evidence json for run, scope value for tamper}"
cargo build --quiet --locked -p telar-cli --manifest-path "$repo/Cargo.toml"
tdir="$(cargo metadata --format-version 1 --no-deps --manifest-path "$repo/Cargo.toml" | jq -r .target_directory)"
bin="$tdir/debug/telar"
root="$(mktemp -d "${TMPDIR:-/tmp}/c579.XXXXXX")"
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/team" "$root/bin"
cp "$here/installation.ts" "$root/team/installation.ts"
cat >"$root/bin/fake-agent" <<AGENT
#!/bin/sh
set -eu
case "\$1" in
  wake-new) cat >/dev/null; printf '{"ref":"thread-1","state":"working"}\n' ;;
  wake-resume) cat >/dev/null; printf '{"ref":"%s","state":"working"}\n' "\$2" ;;
  poll) if [ -f "$root/work-mode" ]; then printf '{"ref":"%s","state":"idle","work":[{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","evidence":%s}]}\n' "\$2" "\$(cat "$root/evidence.json")"; else printf '{"ref":"%s","state":"working"}\n' "\$2"; fi ;;
  end) : ;;
  events) printf '[]\n' ;;
esac
AGENT
chmod +x "$root/bin/fake-agent"
t() { (cd "$root/team" && env -i PATH="$root/bin:/usr/bin:/bin" XDG_CONFIG_HOME="$root/cfg" XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state" "$bin" "$@"); }
evidence="$arg"
[ "$mode" = run ] || evidence='{"readings":{"usd":0.42}}'
printf '%s' "$evidence" >"$root/evidence.json"
t init ./installation.ts >/dev/null 2>&1
cat >"$root/team/telar.config.ts" <<CFG
import { acme as installation } from "./installation.ts";
export default installation.config({name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Scope"}}],seating:{runner:"acme/runner/fake/1",options:{model:"opus"},roles:{worker:{manual:false}}}} as never);
CFG
t check >/dev/null 2>&1
t host --once >/dev/null 2>&1
touch "$root/work-mode"
t host --once >"$root/h2.out" 2>"$root/h2.err" || true
t host --once >"$root/h3.out" 2>"$root/h3.err" || true
trail="$root/data/telar/acme/trail.sqlite"
echo "work-recorded: $(sqlite3 "$trail" "select count(*) from facts where kind='work-recorded'")"
echo "evidence: $(sqlite3 "$trail" "select json_extract(payload,'\$.evidence') from facts where kind='work-recorded'" | paste -sd, -)"
echo "replay: $(t replay 2>&1 | grep -o 'REPLAY_OK\|REPLAY_FAILED' | head -1)"
if [ "$mode" = tamper ]; then
    sqlite3 "$trail" "select name from sqlite_master where type='trigger'" | while read -r tr; do sqlite3 "$trail" "drop trigger \"$tr\""; done
    if [ "$arg" = none ]; then
        sqlite3 "$trail" "update facts set payload=json_set(json_remove(payload,'\$.evidence.readings'),'\$.evidence.readingsScope','turn') where kind='work-recorded'"
    else
        sqlite3 "$trail" "update facts set payload=json_set(payload,'\$.evidence.readingsScope','$arg') where kind='work-recorded'"
    fi
    echo "tampered evidence: $(sqlite3 "$trail" "select json_extract(payload,'\$.evidence') from facts where kind='work-recorded'" | paste -sd, -)"
    echo "tampered replay: $(t replay 2>&1 | grep -o 'REPLAY_OK\|REPLAY_FAILED' | head -1)"
fi
