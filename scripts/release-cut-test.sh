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
  "pr view")
    case "$(flag --json)" in
      headRefOid) cat "$state/head" ;;
      mergeCommit) cat "$state/merged" ;;
      *) exit 2 ;;
    esac
    ;;
  "pr merge") echo "merge $3 $(flag --match-head-commit)" >>"$state/calls" ;;
  "run list")
    case "$(flag --workflow)" in
      release.yml) branch="$(flag --branch)"; read_or "$state/active.${branch//\//_}" 0 ;;
      ci.yml)
        branch="$(flag --branch)"
        if [ "$branch" != main ]; then
          runs="$(read_or "$state/runs.${branch//\//_}" '[]')"
          if [ -n "$(flag --jq)" ]; then jq -r "$(flag --jq)" <<<"$runs"; else printf '%s\n' "$runs"; fi
          exit 0
        fi
        [ -z "$(flag --event)" ] || exit 2
        read_or "$state/ci.$(flag --commit)" ""
        ;;
      *) exit 2 ;;
    esac
    ;;
  "run view") jq -r "$(flag --jq)" "$state/run.$3" ;;
  "run rerun")
    echo "rerun $3" >>"$state/calls"
    if [ -e "$state/fail.rerun.$3" ]; then exit 1; fi
    ;;
  "workflow run")
    ref="$(flag --ref)"
    if [ -e "$state/fail.dispatch.${ref//\//_}" ]; then exit 1; fi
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
      api\ */contents/.release-please-manifest.json\?ref=*) cat "$state/manifest.${2##*ref=}" ;;
      api\ */commits/*/status)
        if [ -e "$state/fail.status" ]; then echo "gh: HTTP 503" >&2; exit 1; fi
        jq -r "$(flag --jq)" "$state/combined"
        ;;
      api\ */statuses/*)
        echo "status ${2##*/} $(flag -f | tr '\n' ' ')" >>"$state/calls"
        jq --arg s "$(flag -f | sed -n 's/^state=//p')" --arg c "$(flag -f | sed -n 's/^context=//p')" --arg d "$(flag -f | sed -n 's/^description=//p')" \
          '.statuses = [(.statuses[] | select(.context != $c)), {context: $c, state: $s, description: $d}]' "$state/combined" >"$state/combined.next"
        mv "$state/combined.next" "$state/combined"
        ;;
      api\ */commits/main) cat "$state/main" ;;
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

merge="$work/release-merge.sh"
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -euo pipefail'
  yq -r '.jobs.release.steps[] | select(.id == "merge") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$merge"
chmod +x "$merge"
pr_head=5555555555555555555555555555555555555555
pr_merge=6666666666666666666666666666666666666666
release_pr() {
  rm -rf "$state"
  mkdir "$state"
  echo "$SHA" >"$state/main"
  echo "$pr_head" >"$state/head"
  echo "$pr_merge" >"$state/merged"
  printf '{".":"%s"}\n' "$1" >"$state/manifest.main"
  printf '{".":"%s"}\n' "$2" >"$state/manifest.$pr_head"
  echo '{"statuses":[{"context":"ci","state":"success","description":"ci"}]}' >"$state/combined"
  merge_again
}
merge_again() {
  : >"$state/calls"
  : >"$work/summary"
  : >"$work/output"
  PENDING="" PR='{"number":7}' GITHUB_OUTPUT="$work/output" "$merge" || fail "the merge step stopped with exit $?, after: $(calls)"
}
export SHA="$parent"
for bump in 1.2.0:2.0.0 0.25.0:1.0.0; do
  old_version="${bump%:*}" new_version="${bump#*:}"
  release_pr "$old_version" "$new_version"
  held="v$old_version -> v$new_version changes the major; it waits for the User's approval, then a person merges this PR"
  [ "$(calls)" = "status $pr_head state=failure context=release/major-needs-user description=$held " ] ||
    fail "J ($bump): a release PR that changes the major, want only a failing release/major-needs-user status naming the User's approval, got: $(calls)"
  [ -z "$(cat "$work/output")" ] ||
    fail "J ($bump): a held release PR, want no commit to cut, got: $(cat "$work/output")"
  [ "$(cat "$work/summary")" = "release: #7 $held" ] || fail "J ($bump): summary: $(cat "$work/summary")"
  merge_again
  [ -z "$(calls)" ] || fail "L ($bump): the next tick on the unchanged held head, want no new status and no merge, got: $(calls)"
  [ "$(cat "$work/summary")" = "release: #7 $held" ] || fail "L ($bump): summary: $(cat "$work/summary")"
  touch "$state/fail.status"
  merge_again
  [ -z "$(calls)" ] || fail "M ($bump): the status read failed on the next tick, want no new status and no merge, got: $(calls)"
  [ "$(cat "$work/summary")" = "release: the release/major-needs-user status on $pr_head could not be read; this run posts none"$'\n'"release: #7 $held" ] ||
    fail "M ($bump): summary: $(cat "$work/summary")"
done
release_pr 1.2.0 1.3.0
[ "$(calls)" = "status $pr_head state=success context=release/major-needs-user description=v1.2.0 -> v1.3.0 keeps the major "$'\n'"merge 7 $pr_head" ] ||
  fail "K: a minor release PR, want a passing release/major-needs-user status, then a merge at its head, got: $(calls)"
[ "$(cat "$work/output")" = "commit=$pr_merge" ] || fail "K: a merged minor release PR, want commit=$pr_merge, got: $(cat "$work/output")"

rerun="$work/release-rerun.sh"
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -euo pipefail'
  yq -r '.jobs.release.steps[] | select(.id == "rerun") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$rerun"
chmod +x "$rerun"
auto=auto/pin-telar
release=release-please--branches--main--components--telar
zero_job() {
  rm -rf "$state"
  mkdir "$state"
  printf '%s\t%s\t%s\n' 9 "$1" "$pr_head" >"$state/pending"
  printf '[{"databaseId":%s,"attempt":%s,"status":"%s","conclusion":"%s"}%s]\n' 41 "$2" "$3" "$4" "$5" >"$state/runs.${1//\//_}"
  printf '{"jobs":%s}\n' "$6" >"$state/run.41"
}
rerun_again() {
  : >"$state/calls"
  : >"$work/summary"
  "$rerun" || fail "the rerun step stopped with exit $?, after: $(calls)"
}
rerun_line="release: #9 ci.yml run 41 on $pr_head failed with zero jobs; rerun once"
red_line="release: #9 ci.yml on $pr_head failed with zero jobs again; it stays red"
zero_job "$auto" 1 completed failure "" '[]'
rerun_again
[ "$(calls)" = "rerun 41" ] || fail "N: a workflow PR's only ci.yml run failed with zero jobs, want one rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "$rerun_line" ] || fail "N: summary: $(cat "$work/summary")"
zero_job "$release" 1 completed startup_failure "" '[]'
rerun_again
[ "$(calls)" = "rerun 41" ] || fail "O: the release PR's only ci.yml run hit a startup failure, want one rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "$rerun_line" ] || fail "O: summary: $(cat "$work/summary")"
zero_job "$release" 1 completed failure "" '[]'
touch "$state/fail.rerun.41"
rerun_again
[ "$(calls)" = "rerun 41"$'\n'"workflow run ci.yml --ref $release" ] ||
  fail "P: GitHub refused the rerun, want one ci.yml dispatch on $release, got: $(calls)"
[ "$(cat "$work/summary")" = "release: #9 ci.yml run 41 on $pr_head failed with zero jobs and GitHub refused its rerun; dispatched ci.yml on $release once" ] ||
  fail "P: summary: $(cat "$work/summary")"
zero_job "$auto" 2 completed failure "" '[]'
rerun_again
[ -z "$(calls)" ] || fail "Q: the rerun also failed with zero jobs, want no second retry, got: $(calls)"
[ "$(cat "$work/summary")" = "$red_line" ] || fail "Q: summary: $(cat "$work/summary")"
zero_job "$auto" 1 completed failure ',{"databaseId":40,"attempt":1,"status":"completed","conclusion":"failure"}' '[]'
rerun_again
[ -z "$(calls)" ] || fail "R: the dispatched run also failed with zero jobs, want no second retry, got: $(calls)"
[ "$(cat "$work/summary")" = "$red_line" ] || fail "R: summary: $(cat "$work/summary")"
zero_job "$auto" 1 completed failure "" '[{"name":"check"}]'
rerun_again
[ -z "$(calls)$(cat "$work/summary")" ] || fail "S: a red run with jobs, want no retry and no summary, got: $(calls) $(cat "$work/summary")"
zero_job "$auto" 1 in_progress "" "" '[]'
rerun_again
[ -z "$(calls)$(cat "$work/summary")" ] || fail "T: a running run, want no retry and no summary, got: $(calls) $(cat "$work/summary")"
zero_job "$auto" 1 completed success "" '[]'
rerun_again
[ -z "$(calls)$(cat "$work/summary")" ] || fail "U: a green run, want no retry and no summary, got: $(calls) $(cat "$work/summary")"
zero_job "$auto" 1 completed failure "" '[]'
printf '%s\t%s\t%s\n' 10 auto/other "$pr_head" >>"$state/pending"
echo '[{"databaseId":42,"attempt":1,"status":"completed","conclusion":"failure"}]' >"$state/runs.auto_other"
echo '{"jobs":[]}' >"$state/run.42"
touch "$state/fail.rerun.41" "$state/fail.dispatch.${auto//\//_}"
: >"$state/calls"
: >"$work/summary"
if "$rerun"; then fail "V: the rerun and the dispatch of #9 both failed, want the step to fail after the loop, got exit 0"; fi
[ "$(calls)" = "rerun 41"$'\n'"rerun 42" ] || fail "V: one PR's retry failed, want the next PR still rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "release: #9 ci.yml run 41 on $pr_head failed with zero jobs and GitHub refused its rerun and the ci.yml dispatch on $auto; the next run tries again"$'\n'"release: #10 ci.yml run 42 on $pr_head failed with zero jobs; rerun once" ] ||
  fail "V: summary: $(cat "$work/summary")"
zero_job "$auto" 1 completed cancelled "" '[]'
rerun_again
[ "$(calls)" = "rerun 41" ] || fail "W: a workflow PR's only ci.yml run was cancelled with zero jobs, want one rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "$rerun_line" ] || fail "W: summary: $(cat "$work/summary")"
approval_line="release: #9 ci.yml run 41 on $pr_head needs approval and never started; dispatched ci.yml on $release once"
zero_job "$release" 1 completed action_required "" '[]'
rerun_again
[ "$(calls)" = "workflow run ci.yml --ref $release" ] ||
  fail "X: the release PR's only ci.yml run concluded action_required with zero jobs, want one ci.yml dispatch on $release and no rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "$approval_line" ] || fail "X: summary: $(cat "$work/summary")"
zero_job "$release" 1 action_required "" "" '[]'
rerun_again
[ "$(calls)" = "workflow run ci.yml --ref $release" ] ||
  fail "Y: the release PR's only ci.yml run waits in status action_required with zero jobs, want one ci.yml dispatch on $release and no rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "$approval_line" ] || fail "Y: summary: $(cat "$work/summary")"
zero_job "$release" 1 completed action_required ',{"databaseId":40,"attempt":1,"status":"completed","conclusion":"action_required"}' '[]'
rerun_again
[ -z "$(calls)" ] || fail "Z: the dispatched run also never started, want no second retry, got: $(calls)"
[ "$(cat "$work/summary")" = "$red_line" ] || fail "Z: summary: $(cat "$work/summary")"
zero_job "$auto" 1 completed action_required "" '[]'
touch "$state/fail.dispatch.${auto//\//_}"
: >"$state/calls"
: >"$work/summary"
if "$rerun"; then fail "AA: the ci.yml dispatch for an action_required run failed, want the step to fail, got exit 0"; fi
[ -z "$(calls)" ] || fail "AA: the ci.yml dispatch failed, want no rerun, got: $(calls)"
[ "$(cat "$work/summary")" = "release: #9 ci.yml run 41 on $pr_head needs approval and never started and the ci.yml dispatch on $auto failed; the next run tries again" ] ||
  fail "AA: summary: $(cat "$work/summary")"
order="$(yq -r '.jobs.release.steps[] | .id // .name' "$repo/.github/workflows/release-pr.yml" | grep -xE 'rerun|Merge green workflow-opened PRs' | tr '\n' ,)"
[ "$order" = "Merge green workflow-opened PRs,rerun," ] ||
  fail "AB: a failed retry must not skip the merge of green workflow PRs, want step rerun after Merge green workflow-opened PRs, got: $order"

echo "release cut: a tick dispatches a pending release once its parent's ci.yml is green, never on a pending or red parent, a running cut or a cut release, never deletes the cut ref of an overlapping or newer release, and a failed cleanup never blocks the dispatch; a release PR that changes the major is held with one failing release/major-needs-user status however many ticks see it, none on a tick whose status read fails, and a minor one merges; a release or workflow PR whose newest ci.yml run never started, whatever its conclusion, gets one rerun, or one ci.yml dispatch when GitHub refuses it or the run waits for approval (action_required), and stays red after that, and a retry that fails keeps the other PRs' retries and the merge of green workflow PRs and fails the step after them"
