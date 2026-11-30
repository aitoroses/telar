#!/bin/sh
set -eu
dir="$(cd "$(dirname "$0")" && pwd)"
log="$dir/bb.log"
state="$dir/bb.state"
sub="$2"
case "$sub" in
  list)
    if [ -f "$state" ]; then cat "$state"; else printf '[]\n'; fi
    ;;
  spawn)
    title=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --title) title="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    printf 'SPAWN seat=%s title=%s\n' "${TELAR_SEAT:-}" "$title" >>"$log"
    printf '[{"id":"thread-1","title":"%s","status":"idle","completedTurns":0}]\n' "$title" >"$state"
    printf '{"id":"thread-1","title":"%s","status":"idle","completedTurns":0}\n' "$title"
    ;;
  tell)
    cat >/dev/null
    printf 'TELL thread=%s seat=%s\n' "$3" "${TELAR_SEAT:-}" >>"$log"
    ;;
  archive)
    printf 'ARCHIVE thread=%s\n' "$3" >>"$log"
    ;;
esac
