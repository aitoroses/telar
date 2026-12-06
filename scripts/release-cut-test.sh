#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
state="$work/state"
mkdir -p "$work/bin" "$state"
cat >"$work/bin/gh" <<'GH'
#!/usr/bin/env bash
set -euo pipefail
state="$FAKE_GH_STATE"
args=("$@")
flag() {
  local i
  for ((i = 0; i < ${#args[@]} - 1; i++)); do
    if [ "${args[$i]}" = "$1" ]; then
      printf '%s\n' "${args[$((i + 1))]}"
    fi
  done
}
read_or() { if [ -e "$1" ]; then cat "$1"; else printf '%s\n' "$2"; fi; }
case "$1 $2" in
  "pr list") read_or "$state/pending" "" ;;
  "run list")
    case "$(flag --workflow)" in
      release.yml) branch="$(flag --branch)"; read_or "$state/active.${branch//\//_}" 0 ;;
      ci.yml) read_or "$state/ci.$(flag --commit)" "" ;;
      *) exit 2 ;;
    esac
    ;;
  "workflow run") echo "workflow run $3 --ref $(flag --ref)" >>"$state/calls" ;;
  "api -X")
    ref="${4#*/git/}"
    echo "delete $ref" >>"$state/calls"
    grep -vxF "$ref" "$state/refs" >"$state/refs.next" || true
    mv "$state/refs.next" "$state/refs"
    ;;
  *)
    case "$1 $2" in
      api\ */git/ref/heads/*) grep -qxF "refs/heads/${2#*/git/ref/heads/}" "$state/refs" ;;
      api\ */git/matching-refs/heads/release-cut/) grep '^refs/heads/release-cut/' "$state/refs" || true ;;
      api\ */git/refs)
        ref="$(flag -f | sed -n 's/^ref=//p')"
        echo "create $ref $(flag -f | sed -n 's/^sha=//p')" >>"$state/calls"
        echo "$ref" >>"$state/refs"
        ;;
      api\ */commits/*) cat "$state/parent.${2##*/}" ;;
      *) echo "fake gh: unexpected call: $*" >&2; exit 2 ;;
    esac
    ;;
esac
GH
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH" FAKE_GH_STATE="$state" GITHUB_REPOSITORY=aitoroses/telar GITHUB_STEP_SUMMARY="$work/summary"

fail() { echo "release-cut test failed: $1" >&2; exit 1; }
tick() {
  : >"$state/calls"
  : >"$work/summary"
  "$repo/scripts/release-cut.sh"
}
calls() { cat "$state/calls"; }
dispatches() { grep -c '^workflow run' "$state/calls" || true; }

merge=1111111111111111111111111111111111111111
parent=2222222222222222222222222222222222222222
echo "$merge" >"$state/pending"
echo "$parent" >"$state/parent.$merge"
echo refs/heads/release-cut/0000000000000000000000000000000000000000 >"$state/refs"

tick
[ "$(dispatches)" = 0 ] || fail "A: parent ci pending, but the tick dispatched: $(calls)"
[ "$(calls)" = $'delete refs/heads/release-cut/0000000000000000000000000000000000000000\ncreate refs/heads/release-cut/'"$merge $merge" ] ||
  fail "A: want the old cut ref deleted and release-cut/$merge created, got: $(calls)"

echo success >"$state/ci.$parent"
tick
[ "$(calls)" = "workflow run release.yml --ref release-cut/$merge" ] ||
  fail "B: parent ci green after the push run was replaced, want exactly one dispatch, got: $(calls)"

echo 1 >"$state/active.release-cut_$merge"
tick
[ -z "$(calls)" ] || fail "C: a cut is running on release-cut/$merge, but the tick called: $(calls)"

echo 0 >"$state/active.release-cut_$merge"
echo failure >"$state/ci.$parent"
tick
[ "$(dispatches)" = 0 ] || fail "D: parent ci red, but the tick dispatched: $(calls)"

rm "$state/pending"
tick
[ -z "$(calls)" ] || fail "E: no release is pending, but the tick called: $(calls)"
[ "$(cat "$work/summary")" = "release: no merged release is pending; nothing to cut" ] ||
  fail "E: summary: $(cat "$work/summary")"

echo "release cut: a tick dispatches a pending release once its parent's ci.yml is green, and never on a pending or red parent, a running cut or a cut release"
