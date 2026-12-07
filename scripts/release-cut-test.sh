#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
state="$work/state"
mkdir -p "$work/bin"
{
  printf '%s\n' '#!/usr/bin/env bash'
  cat <<'GH'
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
hook() {
  if [ -e "$state/before.$1" ]; then
    mv "$state/before.$1" "$state/ran.$1"
    bash "$state/ran.$1"
  fi
}
position() { grep -nxF "$1" "$state/order" | cut -d: -f1; }
case "$1 $2" in
  "pr list") read_or "$state/pending" "" ;;
  "run list")
    case "$(flag --workflow)" in
      release.yml) branch="$(flag --branch)"; read_or "$state/active.${branch//\//_}" 0 ;;
      ci.yml) [ "$(flag --branch)" = main ] && [ -z "$(flag --event)" ] || exit 2; read_or "$state/ci.$(flag --commit)" "" ;;
      *) exit 2 ;;
    esac
    ;;
  "workflow run")
    ref="$(flag --ref)"
    echo "workflow run $3 --ref $ref" >>"$state/calls"
    echo 1 >"$state/active.${ref//\//_}"
    ;;
  "api -X")
    hook delete
    ref="${4#*/git/}"
    if ! grep -qxF "$ref" "$state/refs"; then
      echo "Reference does not exist" >&2
      exit 1
    fi
    echo "delete $ref" >>"$state/calls"
    grep -vxF "$ref" "$state/refs" >"$state/refs.next" || true
    mv "$state/refs.next" "$state/refs"
    ;;
  *)
    case "$1 $2" in
      api\ */git/ref/heads/*) grep -qxF "refs/heads/${2#*/git/ref/heads/}" "$state/refs" ;;
      api\ */git/matching-refs/heads/release-cut/)
        hook matching
        if [ -e "$state/fail.matching" ]; then exit 1; fi
        grep '^refs/heads/release-cut/' "$state/refs" || true
        ;;
      api\ */git/refs)
        hook create
        ref="$(flag -f | sed -n 's/^ref=//p')"
        if grep -qxF "$ref" "$state/refs"; then
          echo "Reference already exists" >&2
          exit 1
        fi
        echo "create $ref $(flag -f | sed -n 's/^sha=//p')" >>"$state/calls"
        echo "$ref" >>"$state/refs"
        ;;
      api\ */compare/*)
        range="${2##*/}"
        base="$(position "${range%...*}")"
        head="$(position "${range#*...}")"
        if [ -z "$base" ] || [ -z "$head" ]; then exit 1; fi
        if [ "$head" -gt "$base" ]; then echo ahead; elif [ "$head" -lt "$base" ]; then echo behind; else echo identical; fi
        ;;
      api\ */commits/*) cat "$state/parent.${2##*/}" ;;
      *) echo "fake gh: unexpected call: $*" >&2; exit 2 ;;
    esac
    ;;
esac
GH
} >"$work/bin/gh"
chmod +x "$work/bin/gh"
cut="$work/release-cut.sh"
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -euo pipefail' 'COMMIT="${1:-}"'
  yq -r '.jobs.release.steps[] | select(.id == "dispatch") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$cut"
chmod +x "$cut"
export PATH="$work/bin:$PATH" FAKE_GH_STATE="$state" GITHUB_REPOSITORY=aitoroses/telar GITHUB_STEP_SUMMARY="$work/summary"

fail() { echo "release-cut test failed: $1" >&2; exit 1; }
old=0000000000000000000000000000000000000000
merge=1111111111111111111111111111111111111111
parent=2222222222222222222222222222222222222222
next=3333333333333333333333333333333333333333
next_parent=4444444444444444444444444444444444444444
fresh() {
  rm -rf "$state"
  mkdir "$state"
  printf '%s\n' "$old" "$parent" "$merge" "$next_parent" "$next" >"$state/order"
  echo "$merge" >"$state/pending"
  echo "$parent" >"$state/parent.$merge"
  echo "$next_parent" >"$state/parent.$next"
  echo "refs/heads/release-cut/$old" >"$state/refs"
}
tick() {
  : >"$state/calls"
  : >"$work/summary"
  "$cut" || fail "the run stopped with exit $? before it finished, after: $(calls)"
}
calls() { cat "$state/calls"; }
dispatches() { grep -c '^workflow run' "$state/calls" || true; }
has_ref() { grep -qxF "refs/heads/release-cut/$1" "$state/refs"; }

fresh
tick
[ "$(dispatches)" = 0 ] || fail "A: parent ci pending, but the tick dispatched: $(calls)"
[ "$(calls)" = "create refs/heads/release-cut/$merge $merge"$'\n'"delete refs/heads/release-cut/$old" ] ||
  fail "A: want release-cut/$merge created and the older cut ref deleted, got: $(calls)"

echo success >"$state/ci.$parent"
tick
[ "$(calls)" = "workflow run release.yml --ref release-cut/$merge" ] ||
  fail "B: parent ci green after the push run was replaced, want exactly one dispatch, got: $(calls)"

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

for at in create matching; do
  fresh
  echo success >"$state/ci.$parent"
  echo "\"$cut\" $merge" >"$state/before.$at"
  tick
  [ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$merge" ] ||
    fail "F ($at): a push run overlapping the tick, want one dispatch on release-cut/$merge, got: $(calls)"
  has_ref "$merge" || fail "F ($at): the tick deleted release-cut/$merge that the push run dispatched on"
done

for at in create matching; do
  fresh
  echo success >"$state/ci.$parent"
  echo success >"$state/ci.$next_parent"
  printf 'echo %s >"%s/pending"\n"%s" %s\n' "$next" "$state" "$cut" "$next" >"$state/before.$at"
  tick
  [ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$next" ] ||
    fail "G ($at): a stale tick for $merge while $next is pending, want one dispatch on release-cut/$next, got: $(calls)"
  has_ref "$next" || fail "G ($at): the stale tick deleted release-cut/$next, the newer pending release"
done

fresh
echo success >"$state/ci.$parent"
echo "gh api -X DELETE repos/$GITHUB_REPOSITORY/git/refs/heads/release-cut/$old" >"$state/before.delete"
tick
[ "$(calls)" = "create refs/heads/release-cut/$merge $merge"$'\n'"delete refs/heads/release-cut/$old"$'\n'"workflow run release.yml --ref release-cut/$merge" ] ||
  fail "H: another run deleted release-cut/$old first, want the tick to go on and dispatch once, got: $(calls)"

fresh
echo success >"$state/ci.$parent"
touch "$state/fail.matching"
tick
[ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$merge" ] ||
  fail "I: listing the cut refs failed, want the tick to go on and dispatch once, got: $(calls)"

echo "release cut: a tick dispatches a pending release once its parent's ci.yml is green, never on a pending or red parent, a running cut or a cut release, never deletes the cut ref of an overlapping or newer release, and a failed cleanup never blocks the dispatch"
