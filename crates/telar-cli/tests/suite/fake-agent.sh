#!/bin/sh
set -eu
root=${0%/*}/..
LOG=$root/runner.log
MODE=$root/poll-mode.txt
FAIL=$root/fail.txt
EVENTS=$root/events.json

if [ -s "$FAIL" ]; then
  if grep -qx "$1-gone:$2" "$FAIL" 2>/dev/null; then
    if [ "$1" = "end" ]; then
      printf 'END_GONE ref=%s seat=%s\n' "$2" "$3" >> "$LOG"
      rm -rf "$LOG.ws/$3"
    fi
    exit 44
  fi
  if grep -qx "$1-err:$2" "$FAIL" 2>/dev/null; then exit 42; fi
  if grep -qx "$1:$2" "$FAIL" 2>/dev/null; then exit 1; fi
fi

case "$1" in
  wake-new)
    cat > "$LOG.prompt.$2"
    mkdir -p "$LOG.ws/$2"
    printf 'WAKE_NEW seat=%s env=%s binding=%s\n' "$2" "${TELAR_SEAT:-}" "$3" >> "$LOG"
    printf '{"ref":"thread-%s","state":"working"}\n' "${2#s-00000}"
    ;;
  wake-resume)
    cat >/dev/null
    printf 'WAKE_RESUME ref=%s env=%s binding=%s\n' "$2" "${TELAR_SEAT:-}" "$3" >> "$LOG"
    printf '{"ref":"%s","state":"working"}\n' "$2"
    ;;
  poll)
    if [ -f "$MODE.$2" ]; then cat "$MODE.$2"; exit 0; fi
    m="$(cat "$MODE")"
    printf 'POLL ref=%s mode=%s\n' "$2" "$m" >> "$LOG"
    case "$m" in
      working) printf '{"ref":"%s","state":"working"}\n' "$2" ;;
      acct-*) printf '{"ref":"%s","state":"working","holder":{"account":"%s","runtime":"fake-rt"}}\n' "$2" "$m" ;;
      work) printf '{"ref":"%s","state":"idle","work":[{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","evidence":{"readings":{"usd":0.42}}}]}\n' "$2" ;;
      ended) printf '{"ref":"%s","state":"ended"}\n' "$2" ;;
      ident) printf '{"ref":"%s","state":"working","identity":{"env":"FAKE_THREAD","value":"%s"}}\n' "$2" "$2" ;;
      ident-shared) printf '{"ref":"%s","state":"working","identity":{"env":"FAKE_THREAD","value":"thread-1"}}\n' "$2" ;;
      steal) printf '{"ref":"%s","state":"working","holder":{"ref":"other"}}\n' "$2" ;;
    esac
    ;;
  end)
    printf 'END ref=%s seat=%s\n' "$2" "$3" >> "$LOG"
    rm -rf "$LOG.ws/$3"
    ;;
  events) if [ -f "$EVENTS" ]; then cat "$EVENTS"; else printf '[]\n'; fi ;;
esac
