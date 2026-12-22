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
  local i value prefix=${2:-}
  for ((i = 0; i < ${#args[@]} - 1; i++)); do
    if [ "${args[$i]}" = "$1" ]; then
      value="${args[$((i + 1))]}"
      if [[ "$value" == "$prefix"* ]]; then printf '%s\n' "${value#"$prefix"}"; fi
    fi
  done
}
read_value() {
  local value
  if [ "$#" -gt 1 ] && [ ! -e "$1" ]; then value=$2; else value=$(<"$1") || return 1; fi
  printf '%s\n' "$value"
}
hook() {
  if [ -e "$state/before.$1" ]; then
    mv "$state/before.$1" "$state/ran.$1"
    bash "$state/ran.$1"
  fi
}
position() { grep -nxF "$1" "$state/order" | cut -d: -f1; }
case "$1 $2" in
  "pr list")
    if [ ! -e "$state/open_prs_tsv" ] || [ "$(flag --state)" = merged ] || [ -n "$(flag --label)" ]; then
      echo "fake gh: unexpected Search-backed or disallowed pr list: $*" >&2
      exit 2
    fi
    cat "$state/open_prs_tsv"
    ;;
  "pr view")
    case "$(flag --json)" in
      headRefOid) read_value "$state/head" ;;
      headRefName,headRefOid)
        printf '%s\t%s\n' "$(read_value "$state/branch" release-please--branches--main--components--telar)" "$(<"$state/head")"
        hook after_initial_pr_view
        ;;
      headRefOid,title)
        jq -nc \
          --arg h "$(<"$state/head")" \
          --arg t "$(read_value "$state/title" "chore(main): release 3.1.0")" \
          '{headRefOid: $h, title: $t}'
        ;;
      mergeCommit) read_value "$state/merged" ;;
      *) exit 2 ;;
    esac
    ;;
  "pr merge")
    hook merge
    echo "merge $3 $(flag --match-head-commit)" >>"$state/calls"
    ;;
  "run list")
    case "$(flag --workflow)" in
      release.yml) branch="$(flag --branch)"; read_value "$state/active.${branch//\//_}" 0 ;;
      ci.yml)
        branch="$(flag --branch)"
        if [ "$branch" != main ]; then
          commit="$(flag --commit)"
          if [ -n "$commit" ] && [ -e "$state/runs.${branch//\//_}.$commit" ]; then
            runs="$(<"$state/runs.${branch//\//_}.$commit")"
          else
            runs="$(read_value "$state/runs.${branch//\//_}" '[]')"
          fi
          event="$(flag --event)"
          if [ -n "$event" ]; then
            runs="$(jq -c --arg ev "$event" '[.[] | select((.event // "workflow_dispatch") == $ev)]' <<<"$runs")"
          fi
          if [ -n "$(flag --jq)" ]; then jq -r "$(flag --jq)" <<<"$runs"; else printf '%s\n' "$runs"; fi
          exit 0
        fi
        [ -z "$(flag --event)" ] || exit 2
        read_value "$state/ci.$(flag --commit)" ""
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
    case "$3 $4" in
      DELETE\ */git/*)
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
      POST\ */statuses/*)
        sha="${4##*/}"
        status_state="$(flag -f state=)"
        status_context="$(flag -f context=)"
        status_url="$(flag -f target_url=)"
        echo "status $sha $status_context $status_state $status_url" >>"$state/calls"
        ;;
      *) echo "fake gh: unexpected api -X call: $*" >&2; exit 2 ;;
    esac
    ;;
  *)
    case "$1 $2" in
      api\ */pulls\?*)
        query="${2#*\?}"
        case "$query" in
          *state=closed*base=main*sort=updated*direction=desc*per_page=100*)
            if [ -e "$state/pulls.closed.json" ]; then
              payload="$(<"$state/pulls.closed.json")"
            elif [ -e "$state/pending" ]; then
              payload="$(jq -R -s 'split("\n") | map(select(length > 0) | {merged_at: "2026-12-09T00:00:00Z", merge_commit_sha: ., labels: [{name: "autorelease: pending"}]})' "$state/pending")"
            else
              payload='[]'
            fi
            ;;
          *state=open*base=main*sort=updated*direction=desc*per_page=100*)
            if [ -e "$state/pulls.open.json" ]; then
              payload="$(<"$state/pulls.open.json")"
            else
              payload='[]'
            fi
            ;;
          *) echo "fake gh: unexpected pulls query: $*" >&2; exit 2 ;;
        esac
        jq -r "$(flag --jq)" <<<"$payload"
        ;;
      api\ */git/ref/heads/*) grep -qxF "refs/heads/${2#*/git/ref/heads/}" "$state/refs" ;;
      api\ */git/matching-refs/heads/release-cut/)
        hook matching
        if [ -e "$state/fail.matching" ]; then exit 1; fi
        grep '^refs/heads/release-cut/' "$state/refs" || true
        ;;
      api\ */git/refs)
        hook create
        ref="$(flag -f ref=)"
        if grep -qxF "$ref" "$state/refs"; then
          echo "Reference already exists" >&2
          exit 1
        fi
        echo "create $ref $(flag -f sha=)" >>"$state/calls"
        echo "$ref" >>"$state/refs"
        ;;
      api\ */compare/*)
        range="${2##*/}"
        base_ref="${range%...*}"
        head_ref="${range#*...}"
        if [ "$head_ref" = main ] && [ -e "$state/main" ]; then head_ref="$(<"$state/main")"; fi
        base="$(position "$base_ref")"
        head="$(position "$head_ref")"
        if [ -z "$base" ] || [ -z "$head" ]; then exit 1; fi
        if [ "$head" -gt "$base" ]; then echo ahead; elif [ "$head" -lt "$base" ]; then echo behind; else echo identical; fi
        ;;
      api\ */commits/main) read_value "$state/main" ;;
      api\ */commits/*/status)
        sha="${2%/status}"
        sha="${sha##*/}"
        payload="$(read_value "$state/status.$sha" '{"state":"pending","statuses":[]}')"
        jq -r "$(flag --jq)" <<<"$payload"
        ;;
      api\ */commits/*) read_value "$state/parent.${2##*/}" ;;
      api\ */contents/.release-please-manifest.json\?ref=*)
        ref="${2##*?ref=}"
        if [ -e "$state/fail.manifest.$ref" ]; then exit 1; fi
        if [ -e "$state/raw_manifest.$ref" ]; then
          base64 <"$state/raw_manifest.$ref" | tr -d '\n'
          printf '\n'
          exit 0
        fi
        version="$(<"$state/manifest.$ref")"
        printf '{"." : "%s"}\n' "$version" | base64 | tr -d '\n'
        printf '\n'
        ;;
      *) echo "fake gh: unexpected call: $*" >&2; exit 2 ;;
    esac
    ;;
esac
GH
} >"$work/bin/gh"
chmod +x "$work/bin/gh"
cut="$work/release-cut.sh"
merge_step="$work/release-merge.sh"
report_status="$work/ci-check-guild-status.sh"
rerun="$work/release-rerun.sh"
head_step="$work/release-head.sh"
pending_step="$work/release-pending.sh"
report_step="$work/release-report.sh"
gate_step="$work/release-gate.sh"
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e' 'COMMIT="${1:-}"'
  yq -r '.jobs.release.steps[] | select(.id == "dispatch") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$cut" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e'
  yq -r '.jobs.release.steps[] | select(.id == "merge") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$merge_step" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -euo pipefail'
  yq -r '.jobs["check-guild"].steps[] | select(.name == "Report check-guild commit status on workflow_dispatch") | .run' "$repo/.github/workflows/ci.yml"
} >"$report_status" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -euo pipefail'
  yq -r '.jobs.release.steps[] | select(.id == "rerun") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$rerun" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e'
  yq -r '.jobs.release.steps[] | select(.id == "head") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$head_step" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e'
  yq -r '.jobs.release.steps[] | select(.id == "pending") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$pending_step" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e'
  yq -r '.jobs.release.steps[] | select(.name == "Report the release PR merge") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$report_step" &
{
  printf '%s\n' '#!/usr/bin/env bash' 'set -e'
  yq -r '.jobs.release.steps[] | select(.id == "gate") | .run' "$repo/.github/workflows/release-pr.yml"
} >"$gate_step" &
wait
chmod +x "$cut" "$merge_step" "$report_status" "$rerun" "$head_step" "$pending_step" "$report_step" "$gate_step"

run_url="https://github.com/aitoroses/telar/actions/runs/123"
export PATH="$work/bin:$PATH" GITHUB_REPOSITORY=aitoroses/telar RUN_URL="$run_url" GO=true

fail() { echo "release-cut test failed: $1" >&2; exit 1; }
old=0000000000000000000000000000000000000000
merge_sha=1111111111111111111111111111111111111111
parent=2222222222222222222222222222222222222222
next=3333333333333333333333333333333333333333
next_parent=4444444444444444444444444444444444444444
pr_head=5555555555555555555555555555555555555555
pr_merge=6666666666666666666666666666666666666666
merged_calls="status $pr_head pr-title success $run_url"$'\n'"merge 7 $pr_head"
release_branch="release-please--branches--main--components--telar"

calls() {
  local text
  text=$(<"$state/calls") || return 1
  if [ -n "$text" ]; then printf '%s\n' "$text"; fi
}
out() {
  local line
  while IFS= read -r line || [ -n "$line" ]; do
    if [[ "$line" == "$1="* ]]; then printf '%s\n' "${line#*=}"; fi
  done <"$sec/output"
}
outcome_is() {
  [ "$(out outcome)" = "$1" ] || return 1
  local count
  count=$(out outcome | wc -l) || return "$?"
  [ "$count" -eq 1 ] && [ "release: $(out reason)" = "$(<"$sec/summary")" ]
}
report_on() {
  EVENT="$1" RUN_HEAD="$2" OUTCOME="$(out outcome)" REASON="$(out reason)" PR_HEAD="$(out head)" "$report_step" >"$sec/report"
}
dispatches() { grep -c '^workflow run' "$state/calls" || true; }
has_ref() { grep -qxF "refs/heads/release-cut/$1" "$state/refs"; }

pr_state() {
  rm -rf "$state"
  mkdir "$state"
  echo "$1" >"$state/main"
  echo "$pr_head" >"$state/head"
  echo "$pr_merge" >"$state/merged"
  echo "$2" >"$state/manifest.$SHA"
  echo "$3" >"$state/manifest.$pr_head"
  echo "$4" >"$state/parent.$pr_head"
  local default_runs='[{"status":"completed","conclusion":"success"}]'
  local default_status='{"state":"success","statuses":[{"context":"check-guild","state":"success"}]}'
  printf '%s\n' "${5:-$default_runs}" >"$state/runs.${release_branch//\//_}.$pr_head"
  printf '%s\n' "${6:-$default_status}" >"$state/status.$pr_head"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
}

merge_now() {
  PENDING="" PR='{"number":7}' MAJOR_COMPAT="$1" MAJOR_COMPAT_SHA="$2" GITHUB_OUTPUT="$sec/output" "$merge_step" || fail "the merge step stopped with exit $?, after: $(calls)"
  outcome_is "$(out outcome)" && [[ "$(out outcome)" =~ ^(merged|waiting|refused)$ ]] ||
    fail "every merge path states one outcome and its reason as the summary, got: $(cat "$sec/output") / $(cat "$sec/summary")"
}

release_pr() {
  pr_state "$1" "$2" "$3" "$6" "${7:-}" "${8:-}"
  if [ "${9+x}" = x ]; then printf '%s\n' "$9" >"$state/title"; fi
  merge_now "$4" "$5"
}

section_dispatch() {
  local merge="$merge_sha"
  fresh() {
    rm -rf "$state"
    mkdir "$state"
    printf '%s\n' "$old" "$parent" "$merge" "$next_parent" "$next" >"$state/order"
    echo "$merge" >"$state/pending"
    echo "$parent" >"$state/parent.$merge"
    echo "$next_parent" >"$state/parent.$next"
    echo 3.0.0 >"$state/manifest.$parent"
    echo 3.1.0 >"$state/manifest.$merge"
    echo 3.0.0 >"$state/manifest.$next_parent"
    echo 3.1.0 >"$state/manifest.$next"
    echo "refs/heads/release-cut/$old" >"$state/refs"
  }
  tick() {
    : >"$state/calls"
    : >"$sec/summary"
    "$cut" || fail "the run stopped with exit $? before it finished, after: $(calls)"
  }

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
  [ "$(cat "$sec/summary")" = "release: no merged release is pending; nothing to cut" ] ||
    fail "E: summary: $(cat "$sec/summary")"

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
}

section_merge_gates() {
  export SHA="$parent"
  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA"
  [ "$(calls)" = "$merged_calls" ] ||
    fail "J: a minor release PR when check-guild failed (MAJOR_COMPAT=false, empty SHA), want pr-title success then merge at its exact head, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "J: a merged minor release PR, want commit=$pr_merge, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: merged #7 at $pr_head as $pr_merge" ] && outcome_is merged ||
    fail "J: a merged minor release PR, want outcome merged and its summary, got: $(cat "$sec/output") / $(cat "$sec/summary")"
  release_pr "$next" 3.0.0 3.1.0 true "$SHA" "$SHA"
  [ -z "$(calls)" ] ||
    fail "K: main moved past $SHA, want no merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "K: main moved past $SHA, want no commit to cut, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: main moved past $SHA; the run for the newer head releases" ] && outcome_is waiting ||
    fail "K: summary: $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 false "" "$SHA"
  [ -z "$(calls)" ] ||
    fail "L: a major release PR with MAJOR_COMPAT=false, want no merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "L: a held major release PR, want no commit to cut, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 bumps major 3.0.0 -> 4.0.0 and waits for downstream installation compatibility check on $pr_head" ] ||
    fail "L: summary: $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 true "$SHA" "$SHA"
  [ "$(calls)" = "$merged_calls" ] ||
    fail "M: a major release PR matching assessed commit $SHA, want pr-title success then merge at its exact head, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "M: a merged major release PR, want commit=$pr_merge, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: merged #7 at $pr_head as $pr_merge" ] && outcome_is merged ||
    fail "M: a merged major release PR, want outcome merged and its summary, got: $(cat "$sec/output") / $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 true "$old" "$SHA"
  [ -z "$(calls)" ] ||
    fail "M2: a major release PR with stale assessed commit $old != $SHA, want no merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "M2: a major release PR with stale assessed commit, want no commit to cut, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 bumps major 3.0.0 -> 4.0.0 but compatibility check pinned $old (need main $SHA and PR parent $SHA); waits for re-check on $pr_head" ] ||
    fail "M2: summary: $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 true "" "$SHA"
  [ -z "$(calls)" ] ||
    fail "M3: a major release PR with missing assessed commit, want no merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "M3: a major release PR with missing assessed commit, want no commit to cut, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 bumps major 3.0.0 -> 4.0.0 but compatibility check pinned none (need main $SHA and PR parent $SHA); waits for re-check on $pr_head" ] ||
    fail "M3: summary: $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 true "$SHA" "$old"
  [ -z "$(calls)" ] ||
    fail "M4: a major release PR whose parent $old != assessed commit $SHA, want no merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "M4: a major release PR whose parent differs from assessed commit, want no commit to cut, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 bumps major 3.0.0 -> 4.0.0 but compatibility check pinned $SHA (need main $SHA and PR parent $old); waits for re-check on $pr_head" ] ||
    fail "M4: summary: $(cat "$sec/summary")"
  release_pr "$SHA" 3.0.0 4.0.0 true unchecked "$old" '[]' '{"state":"pending","statuses":[]}'
  [ "$(calls)" = "$merged_calls" ] ||
    fail "M5: caller omitting major_compat_sha (default unchecked), want pr-title success then direct merge with no ci.yml run or check-guild status, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "M5: unchecked caller major merge, want commit=$pr_merge, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: merged #7 at $pr_head as $pr_merge" ] && outcome_is merged ||
    fail "M5: unchecked caller major merge, want outcome merged and its summary, got: $(cat "$sec/output") / $(cat "$sec/summary")"
}

section_merge_runs() {
  export SHA="$parent"
  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[]'
  [ "$(calls)" = "workflow run ci.yml --ref $release_branch" ] ||
    fail "AL: release PR with no ci.yml run must dispatch ci.yml and not merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AL: unmerged release PR must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 waits for ci.yml on $pr_head; dispatched ci.yml on $release_branch" ] ||
    fail "AL: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"in_progress","conclusion":""}]'
  [ -z "$(calls)" ] ||
    fail "AM: release PR with in-progress ci.yml run must not dispatch again or merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AM: unmerged release PR must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 waits for green ci.yml on $pr_head (now: in_progress)" ] && outcome_is waiting ||
    fail "AM: summary: $(cat "$sec/summary")"
  report_on workflow_run "$pr_head" || fail "AM: a waiting head, want the report step to pass, got: $(cat "$sec/report")"
  [ "$(cat "$sec/report")" = "::notice title=release PR::#7 waits for green ci.yml on $pr_head (now: in_progress)" ] ||
    fail "AM: report: $(cat "$sec/report")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"completed","conclusion":"failure"}]'
  [ -z "$(calls)" ] ||
    fail "AN: release PR with failed ci.yml run must not merge or duplicate dispatch, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AN: unmerged release PR must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 ci.yml on $pr_head concluded failure; refusing to merge" ] && outcome_is refused && [ "$(out head)" = "$pr_head" ] ||
    fail "AN: a red head, want outcome refused naming $pr_head, got: $(cat "$sec/output") / $(cat "$sec/summary")"
  report_on workflow_run "$pr_head" && fail "AN: a red head refused on the run its own CI completion started, want the report step to fail, got exit 0: $(cat "$sec/report")"
  [ "$(cat "$sec/report")" = "::error title=release PR::#7 ci.yml on $pr_head concluded failure; refusing to merge" ] ||
    fail "AN: report on its own workflow_run: $(cat "$sec/report")"
  report_on workflow_run "$parent" || fail "AN: a red head refused on the run main's CI completion started, want the report step to pass, got: $(cat "$sec/report")"
  [ "$(cat "$sec/report")" = "::warning title=release PR::#7 ci.yml on $pr_head concluded failure; refusing to merge" ] ||
    fail "AN: report on main's workflow_run: $(cat "$sec/report")"
  report_on schedule "" || fail "AN: a red head refused on a tick, want the report step to pass, got: $(cat "$sec/report")"
  [ "$(cat "$sec/report")" = "::warning title=release PR::#7 ci.yml on $pr_head concluded failure; refusing to merge" ] ||
    fail "AN: report on a tick: $(cat "$sec/report")"

  pr_state "$SHA" 3.0.0 3.1.0 "$SHA" '[]'
  printf '%s\n' '[{"status":"completed","conclusion":"success"}]' >"$state/runs.${release_branch//\//_}.$old"
  merge_now false ""
  [ "$(calls)" = "workflow run ci.yml --ref $release_branch" ] ||
    fail "AO: green ci.yml on stale head $old must not satisfy $pr_head, want ci.yml dispatch, got: $(calls)"
  [ -z "$(out commit)" ] && outcome_is waiting ||
    fail "AO: stale-head run must emit no commit and wait, got: $(cat "$sec/output")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"completed","conclusion":"failure"},{"status":"completed","conclusion":"success"}]'
  [ -z "$(calls)" ] ||
    fail "AP: newest ci.yml run failed after an older success, want no merge and no dispatch, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AP: newest failing run must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 ci.yml on $pr_head concluded failure; refusing to merge" ] && outcome_is refused ||
    fail "AP: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"in_progress","conclusion":""},{"status":"completed","conclusion":"success"}]'
  [ -z "$(calls)" ] ||
    fail "AQ: newest ci.yml run in progress after an older success, want no merge and no dispatch, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AQ: newest pending run must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 waits for green ci.yml on $pr_head (now: in_progress)" ] ||
    fail "AQ: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"completed","conclusion":"success"},{"status":"completed","conclusion":"failure"}]'
  [ "$(calls)" = "$merged_calls" ] ||
    fail "AR: newest ci.yml run succeeded after an older failure, want pr-title success then merge at $pr_head, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "AR: newest green run must emit commit=$pr_merge, got: $(cat "$sec/output")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"event":"pull_request","status":"action_required","conclusion":""}]'
  [ "$(calls)" = "workflow run ci.yml --ref $release_branch" ] ||
    fail "AS: action_required pull_request run with no workflow_dispatch run must dispatch ci.yml immediately, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AS: unmerged release PR must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 waits for ci.yml on $pr_head; dispatched ci.yml on $release_branch" ] ||
    fail "AS: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"event":"pull_request","status":"completed","conclusion":"action_required"},{"event":"workflow_dispatch","status":"completed","conclusion":"success"}]'
  [ "$(calls)" = "$merged_calls" ] ||
    fail "AT: passing workflow_dispatch run behind an action_required pull_request run must post pr-title success then merge at $pr_head, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "AT: passing workflow_dispatch run must emit commit=$pr_merge, got: $(cat "$sec/output")"
}

section_workflow_run() {
  export SHA="$parent"
  completion() {
    pr_state "$SHA" 3.0.0 3.1.0 "$SHA" "[{\"status\":\"completed\",\"conclusion\":\"$1\"}]"
    if [ -n "$2" ]; then echo "$2" >"$state/ci.$SHA"; fi
  }
  runs_if() {
    local expr
    expr="$(yq -r ".jobs.release.steps[] | select(.id == \"$1\" or .name == \"$1\") | .if" "$repo/.github/workflows/release-pr.yml")"
    EXPR="$expr" node -e '
      const ctx = {
        "github.event_name": "workflow_run",
        "steps.gate.outputs.go": process.env.GATE_GO,
        "steps.pending.outputs.commit": "",
        "steps.merge.outcome": process.env.MERGE_OUTCOME,
      };
      const js = process.env.EXPR.replace(/^\$\{\{|\}\}$/g, "")
        .replace(/always\(\)/g, "true")
        .replace(/[a-z_]+(\.[a-z_]+)+/g, (m) => JSON.stringify(ctx[m] ?? ""))
        .replace(/(!=|==)/g, "$1=");
      process.exit(new Function(`return (${js});`)() ? 0 : 1);
    '
  }
  run_completion() {
    : >"$state/calls"
    : >"$sec/summary"
    : >"$sec/output"
    : >"$sec/gate"
    : >"$sec/report"
    EVENT=workflow_run GITHUB_OUTPUT="$sec/gate" "$gate_step" || fail "$1: the gate stopped with exit $?"
    export GATE_GO="$(sed -n 's/^go=//p' "$sec/gate")" MERGE_OUTCOME=skipped
    if runs_if merge; then
      MERGE_OUTCOME=success
      GO="$GATE_GO" PENDING="" PR='{"number":7}' MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$merge_step" ||
        fail "$1: the merge step stopped with exit $?, after: $(calls)"
    fi
    reported=0
    runs_if "Report the release PR merge" || return 0
    report_on workflow_run "$2" || reported=$?
  }
  for conclusion in failure cancelled; do
    completion "$conclusion" ""
    run_completion "CA ($conclusion)" "$pr_head"
    [ "$(cat "$sec/gate")" = "go=false" ] || fail "CA ($conclusion): main's CI is still running, want go=false, got: $(cat "$sec/gate")"
    [ -z "$(calls)" ] && [ -z "$(out commit)" ] && outcome_is refused &&
      [ "$(cat "$sec/summary")" = "release: #7 ci.yml on $pr_head concluded $conclusion; refusing to merge" ] ||
      fail "CA ($conclusion): a $conclusion head while main's CI runs, want no merge and outcome refused, got: $(calls) / $(cat "$sec/output")"
    [ "$reported" != 0 ] ||
      fail "CA ($conclusion): the run the $conclusion head's own CI completion started must fail, got exit 0: $(cat "$sec/report")"
    [ "$(cat "$sec/report")" = "::error title=release PR::#7 ci.yml on $pr_head concluded $conclusion; refusing to merge" ] ||
      fail "CA ($conclusion): report: $(cat "$sec/report")"
  done

  completion success ""
  run_completion "CB" "$pr_head"
  [ -z "$(calls)" ] && [ -z "$(out commit)" ] && outcome_is waiting &&
    [ "$(cat "$sec/summary")" = "release: #7 waits for green ci.yml on main's head $SHA" ] ||
    fail "CB: a green head while main's CI runs, want no status, no merge and outcome waiting, got: $(calls) / $(cat "$sec/output") / $(cat "$sec/summary")"
  [ "$reported" = 0 ] || fail "CB: a waiting head must not fail its own run, got: $(cat "$sec/report")"

  echo success >"$state/ci.$SHA"
  run_completion "CC" "$SHA"
  [ "$(cat "$sec/gate")" = "go=true" ] || fail "CC: main's CI completed green, want go=true, got: $(cat "$sec/gate")"
  [ "$(calls)" = "$merged_calls" ] && [ "$(out commit)" = "$pr_merge" ] && outcome_is merged ||
    fail "CC: main's completion after a green head, want pr-title success then merge at $pr_head, got: $(calls) / $(cat "$sec/output")"
  [ "$reported" = 0 ] || fail "CC: a merged head must not fail the run, got: $(cat "$sec/report")"

  completion success failure
  run_completion "CD" "$SHA"
  [ "$(cat "$sec/gate")" = "go=false" ] && [ -z "$(calls)" ] && outcome_is waiting ||
    fail "CD: a green head on a red main, want no merge and outcome waiting, got: $(cat "$sec/gate") / $(calls) / $(cat "$sec/output")"
}

section_merge_status() {
  export SHA="$parent"
  mkdir -p "$state"
  check_status_case() {
    local label="$1" affected="$2" compat="$3" want="$4"
    : >"$state/calls"
    SHA="$pr_head" AFFECTED="$affected" COMPAT="$compat" RUN_URL="$run_url" "$report_status" ||
      fail "AU ($label): status step stopped with exit $?"
    [ "$(calls)" = "status $pr_head check-guild $want $run_url" ] ||
      fail "AU ($label): want status $pr_head check-guild $want $run_url, got: $(calls)"
  }
  check_status_case "compat passed" true success success
  check_status_case "compat failed" true failure failure
  check_status_case "build failed" true skipped failure
  check_status_case "affected failed" "" skipped failure
  check_status_case "docs only" false skipped success

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"event":"workflow_dispatch","status":"completed","conclusion":"success"}]' '{"state":"pending","statuses":[]}'
  [ "$(calls)" = "workflow run ci.yml --ref $release_branch" ] ||
    fail "AV: green workflow_dispatch run without check-guild commit status must dispatch ci.yml and not merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AV: green run without check-guild status must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 waits for check-guild commit status on $pr_head; dispatched ci.yml on $release_branch" ] ||
    fail "AV: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"event":"workflow_dispatch","status":"completed","conclusion":"success"}]' '{"state":"failure","statuses":[{"context":"check-guild","state":"failure"}]}'
  [ -z "$(calls)" ] ||
    fail "AW: failing check-guild commit status must not merge or dispatch, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AW: failing check-guild status must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 check-guild commit status on $pr_head is failure; refusing to merge" ] && outcome_is refused ||
    fail "AW: summary: $(cat "$sec/summary")"

  release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"event":"workflow_dispatch","status":"completed","conclusion":"success"}]' '{"state":"success","statuses":[{"context":"other","state":"failure"},{"context":"check-guild","state":"success"}]}'
  [ "$(calls)" = "$merged_calls" ] ||
    fail "AX: green workflow_dispatch run with passing check-guild commit status must post pr-title success then merge at $pr_head, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] ||
    fail "AX: green run with check-guild status must emit commit=$pr_merge, got: $(cat "$sec/output")"

  pr_state "$SHA" 3.0.0 3.1.0 "$SHA"
  printf 'echo "chore(Main): edited after initial read" >"%s/title"\n' "$state" >"$state/before.after_initial_pr_view"
  merge_now false ""
  [ "$(calls)" = "status $pr_head pr-title failure $run_url" ] ||
    fail "BC: title edited to invalid after earlier read must re-read fresh title, post pr-title failure, and refuse merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "BC: invalid re-read title must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 title is not a Conventional Commit; refusing to merge" ] ||
    fail "BC: summary: $(cat "$sec/summary")"

  pr_state "$SHA" 3.0.0 3.1.0 "$SHA"
  printf 'echo "%s" >"%s/head"\n' "$next" "$state" >"$state/before.after_initial_pr_view"
  merge_now false ""
  [ -z "$(calls)" ] ||
    fail "BD: PR head moving after earlier gates must post no status and refuse merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "BD: moved PR head must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 head moved from $pr_head to $next; the next run re-checks" ] && outcome_is waiting ||
    fail "BD: summary: $(cat "$sec/summary")"
}

section_merge_titles_bad() {
  export SHA="$parent"
  for bad_title in "Release 3.1.0" "chore(Main): release 0.41.0" "chore(mAin): release 0.41.0" "chore(_main): release 0.41.0" "chore(.main): release 0.41.0" $'chore(main): \trelease 0.41.0' "chore(main):release 3.1.0" "chore(): release 3.1.0" "chore(main):   " ""; do
    release_pr "$SHA" 3.0.0 3.1.0 false "" "$SHA" '[{"status":"completed","conclusion":"success"}]' '{"state":"success","statuses":[{"context":"check-guild","state":"success"}]}' "$bad_title"
    [ "$(calls)" = "status $pr_head pr-title failure $run_url" ] ||
      fail "AY ($bad_title): invalid release PR title must post pr-title failure and refuse merge, got: $(calls)"
    [ -z "$(out commit)" ] ||
      fail "AY ($bad_title): invalid release PR title must emit no commit, got: $(cat "$sec/output")"
    [ "$(cat "$sec/summary")" = "release: #7 title is not a Conventional Commit; refusing to merge" ] && outcome_is refused ||
      fail "AY ($bad_title): summary: $(cat "$sec/summary")"
  done
}

section_merge_titles_good() {
  export SHA="$parent"
  release_pr "$SHA" 3.0.0 3.1.0 true unchecked "$old" '[]' '{"state":"pending","statuses":[]}' "Release 0.24.0"
  [ "$(calls)" = "status $pr_head pr-title failure $run_url" ] ||
    fail "AZ: downstream unchecked caller with invalid PR title must post pr-title failure and refuse merge, got: $(calls)"
  [ -z "$(out commit)" ] ||
    fail "AZ: downstream unchecked caller with invalid PR title must emit no commit, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: #7 title is not a Conventional Commit; refusing to merge" ] ||
    fail "AZ: summary: $(cat "$sec/summary")"

  for good_title in "chore(main):  release 0.41.0" "chore: release 0.24.0" "feat(ci/release)!: bump 4.0.0" "fix(a_b.c,d-e): patch"; do
    release_pr "$SHA" 3.0.0 3.1.0 true unchecked "$old" '[]' '{"state":"pending","statuses":[]}' "$good_title"
    [ "$(calls)" = "$merged_calls" ] ||
      fail "BB ($good_title): valid conventional title must post pr-title success then merge, got: $(calls)"
    [ "$(out commit)" = "$pr_merge" ] ||
      fail "BB ($good_title): valid conventional title must emit commit=$pr_merge, got: $(cat "$sec/output")"
  done
}

section_rerun() {
  local auto=auto/pin-telar
  local release=release-please--branches--main--components--telar
  zero_job() {
    rm -rf "$state"
    mkdir "$state"
    printf '%s\t%s\t%s\n' 9 "$1" "$pr_head" >"$state/open_prs_tsv"
    printf '[{"databaseId":%s,"attempt":%s,"status":"%s","conclusion":"%s"}%s]\n' 41 "$2" "$3" "$4" "$5" >"$state/runs.${1//\//_}"
    printf '{"jobs":%s}\n' "$6" >"$state/run.41"
  }
  rerun_again() {
    : >"$state/calls"
    : >"$sec/summary"
    "$rerun" || fail "the rerun step stopped with exit $?, after: $(calls)"
  }
  local rerun_line="release: #9 ci.yml run 41 on $pr_head failed with zero jobs; rerun once"
  local red_line="release: #9 ci.yml on $pr_head failed with zero jobs again; it stays red"
  zero_job "$auto" 1 completed failure "" '[]'
  rerun_again
  [ "$(calls)" = "rerun 41" ] || fail "N: a workflow PR's only ci.yml run failed with zero jobs, want one rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$rerun_line" ] || fail "N: summary: $(cat "$sec/summary")"
  zero_job "$release" 1 completed startup_failure "" '[]'
  rerun_again
  [ "$(calls)" = "rerun 41" ] || fail "O: the release PR's only ci.yml run hit a startup failure, want one rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$rerun_line" ] || fail "O: summary: $(cat "$sec/summary")"
  zero_job "$release" 1 completed failure "" '[]'
  touch "$state/fail.rerun.41"
  rerun_again
  [ "$(calls)" = "rerun 41"$'\n'"workflow run ci.yml --ref $release" ] ||
    fail "P: GitHub refused the rerun, want one ci.yml dispatch on $release, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: #9 ci.yml run 41 on $pr_head failed with zero jobs and GitHub refused its rerun; dispatched ci.yml on $release once" ] ||
    fail "P: summary: $(cat "$sec/summary")"
  zero_job "$auto" 2 completed failure "" '[]'
  rerun_again
  [ -z "$(calls)" ] || fail "Q: the rerun also failed with zero jobs, want no second retry, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$red_line" ] || fail "Q: summary: $(cat "$sec/summary")"
  zero_job "$auto" 1 completed failure ',{"databaseId":40,"attempt":1,"status":"completed","conclusion":"failure"}' '[]'
  rerun_again
  [ -z "$(calls)" ] || fail "R: the dispatched run also failed with zero jobs, want no second retry, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$red_line" ] || fail "R: summary: $(cat "$sec/summary")"
  zero_job "$auto" 1 completed failure "" '[{"name":"check"}]'
  rerun_again
  [ -z "$(calls)$(cat "$sec/summary")" ] || fail "S: a red run with jobs, want no retry and no summary, got: $(calls) $(cat "$sec/summary")"
  zero_job "$auto" 1 in_progress "" "" '[]'
  rerun_again
  [ -z "$(calls)$(cat "$sec/summary")" ] || fail "T: a running run, want no retry and no summary, got: $(calls) $(cat "$sec/summary")"
  zero_job "$auto" 1 completed success "" '[]'
  rerun_again
  [ -z "$(calls)$(cat "$sec/summary")" ] || fail "U: a green run, want no retry and no summary, got: $(calls) $(cat "$sec/summary")"
  zero_job "$auto" 1 completed failure "" '[]'
  printf '%s\t%s\t%s\n' 10 auto/other "$pr_head" >>"$state/open_prs_tsv"
  echo '[{"databaseId":42,"attempt":1,"status":"completed","conclusion":"failure"}]' >"$state/runs.auto_other"
  echo '{"jobs":[]}' >"$state/run.42"
  touch "$state/fail.rerun.41" "$state/fail.dispatch.${auto//\//_}"
  : >"$state/calls"
  : >"$sec/summary"
  if "$rerun"; then fail "V: the rerun and the dispatch of #9 both failed, want the step to fail after the loop, got exit 0"; fi
  [ "$(calls)" = "rerun 41"$'\n'"rerun 42" ] || fail "V: one PR's retry failed, want the next PR still rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: #9 ci.yml run 41 on $pr_head failed with zero jobs and GitHub refused its rerun and the ci.yml dispatch on $auto; the next run tries again"$'\n'"release: #10 ci.yml run 42 on $pr_head failed with zero jobs; rerun once" ] ||
    fail "V: summary: $(cat "$sec/summary")"
  zero_job "$auto" 1 completed cancelled "" '[]'
  rerun_again
  [ "$(calls)" = "rerun 41" ] || fail "W: a workflow PR's only ci.yml run was cancelled with zero jobs, want one rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$rerun_line" ] || fail "W: summary: $(cat "$sec/summary")"
  local approval_line="release: #9 ci.yml run 41 on $pr_head needs approval and never started; dispatched ci.yml on $release once"
  zero_job "$release" 1 completed action_required "" '[]'
  rerun_again
  [ "$(calls)" = "workflow run ci.yml --ref $release" ] ||
    fail "X: the release PR's only ci.yml run concluded action_required with zero jobs, want one ci.yml dispatch on $release and no rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$approval_line" ] || fail "X: summary: $(cat "$sec/summary")"
  zero_job "$release" 1 action_required "" "" '[]'
  rerun_again
  [ "$(calls)" = "workflow run ci.yml --ref $release" ] ||
    fail "Y: the release PR's only ci.yml run waits in status action_required with zero jobs, want one ci.yml dispatch on $release and no rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$approval_line" ] || fail "Y: summary: $(cat "$sec/summary")"
  zero_job "$release" 1 completed action_required ',{"databaseId":40,"attempt":1,"status":"completed","conclusion":"action_required"}' '[]'
  rerun_again
  [ -z "$(calls)" ] || fail "Z: the dispatched run also never started, want no second retry, got: $(calls)"
  [ "$(cat "$sec/summary")" = "$red_line" ] || fail "Z: summary: $(cat "$sec/summary")"
  zero_job "$auto" 1 completed action_required "" '[]'
  touch "$state/fail.dispatch.${auto//\//_}"
  : >"$state/calls"
  : >"$sec/summary"
  if "$rerun"; then fail "AA: the ci.yml dispatch for an action_required run failed, want the step to fail, got exit 0"; fi
  [ -z "$(calls)" ] || fail "AA: the ci.yml dispatch failed, want no rerun, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: #9 ci.yml run 41 on $pr_head needs approval and never started and the ci.yml dispatch on $auto failed; the next run tries again" ] ||
    fail "AA: summary: $(cat "$sec/summary")"
  local order rel_if rel_compat rel_sha
  order="$(yq -r '.jobs.release.steps[] | .id // .name' "$repo/.github/workflows/release-pr.yml" | grep -xE 'rerun|Merge green workflow-opened PRs' | tr '\n' ,)"
  [ "$order" = "Merge green workflow-opened PRs,rerun," ] ||
    fail "AB: a failed retry must not skip the merge of green workflow PRs, want step rerun after Merge green workflow-opened PRs, got: $order"
  rel_if="$(yq -r '.jobs.release.if' "$repo/.github/workflows/release.yml")"
  rel_compat="$(yq -r '.jobs.release.with.major_compat' "$repo/.github/workflows/release.yml")"
  rel_sha="$(yq -r '.jobs.release.with.major_compat_sha' "$repo/.github/workflows/release.yml")"
  [[ "$rel_if" == *"always()"* && "$rel_if" == *"needs.check-guild.result != 'cancelled'"* && "$rel_if" != *"needs.check-guild.result == 'success'"* ]] ||
    fail "AC: jobs.release must keep running when check-guild fails, got if: $rel_if"
  [[ "$rel_compat" == *"needs.check-guild.result == 'success'"* && "$rel_sha" == *"needs.check-guild.result == 'success'"* && "$rel_sha" == *"needs.check-guild.outputs.sha"* ]] ||
    fail "AC: failed check-guild must map to major_compat=false and empty major_compat_sha, got: $rel_compat / $rel_sha"
}

section_head() {
  rm -rf "$state"
  mkdir "$state"
  printf '%s\n' "$old" "$parent" "$next" "$pr_merge" >"$state/order"
  echo "$parent" >"$state/main"
  echo "$pr_head" >"$state/head"
  echo "$pr_merge" >"$state/merged"
  echo 3.0.0 >"$state/manifest.$parent"
  echo 4.0.0 >"$state/manifest.$pr_head"
  echo 3.0.0 >"$state/manifest.$next"
  echo 4.0.0 >"$state/manifest.$pr_merge"
  echo "$parent" >"$state/parent.$pr_head"
  echo "$next" >"$state/parent.$pr_merge"
  echo success >"$state/ci.$next"
  printf '%s\n' '[{"status":"completed","conclusion":"success"}]' >"$state/runs.${release_branch//\//_}.$pr_head"
  printf '%s\n' '{"state":"success","statuses":[{"context":"check-guild","state":"success"}]}' >"$state/status.$pr_head"
  echo "$pr_merge" >"$state/pending"
  echo "refs/heads/release-cut/$old" >"$state/refs"
  printf 'echo %s >"%s/main"\n' "$next" "$state" >"$state/before.merge"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$parent" PENDING="" PR='{"number":7}' MAJOR_COMPAT=true MAJOR_COMPAT_SHA="$parent" GITHUB_OUTPUT="$sec/output" "$merge_step" ||
    fail "AD: merge step stopped with exit $?"
  [ "$(calls)" = "$merged_calls" ] || fail "AD: expected pr-title success then merge after race, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] || fail "AD: expected commit=$pr_merge, got: $(cat "$sec/output")"
  [ "$(<"$state/main")" = "$next" ] || fail "AD: expected main to advance during merge"
  : >"$state/calls"
  : >"$sec/summary"
  MAJOR_COMPAT=true MAJOR_COMPAT_SHA="$parent" "$cut" "$pr_merge" || fail "AD: dispatch step stopped with exit $?"
  [ "$(dispatches)" = 0 ] || fail "AD: main advanced before merge so assessed commit $parent != cut commit $pr_merge; want no dispatch, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: major 4.0.0 at $pr_merge waits for a guild compatibility check on that commit" ] ||
    fail "AD: dispatch summary: $(cat "$sec/summary")"
  : >"$sec/summary"
  : >"$sec/output"
  echo "$pr_merge" >"$state/main"
  SHA="$pr_merge" MAJOR_COMPAT=true MAJOR_COMPAT_SHA="$parent" GITHUB_OUTPUT="$sec/output" "$head_step" ||
    fail "AD: head step stopped with exit $?"
  [ "$(cat "$sec/output")" = "cut=false" ] || fail "AD: stale assessed commit in head step, want cut=false, got: $(cat "$sec/output")"
  [ "$(cat "$sec/summary")" = "release: major 4.0.0 at $pr_merge waits for a guild compatibility check on that commit" ] ||
    fail "AD: head summary: $(cat "$sec/summary")"

  : >"$state/calls"
  : >"$sec/summary"
  MAJOR_COMPAT=true MAJOR_COMPAT_SHA="$pr_merge" "$cut" "$pr_merge" || fail "AE: dispatch step stopped with exit $?"
  [ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$pr_merge" ] ||
    fail "AE: assessed commit equals cut commit $pr_merge, want dispatch, got: $(calls)"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$pr_merge" MAJOR_COMPAT=true MAJOR_COMPAT_SHA="$pr_merge" GITHUB_OUTPUT="$sec/output" "$head_step" ||
    fail "AE: head step stopped with exit $?"
  [ "$(cat "$sec/output")" = "cut=true" ] || fail "AE: assessed commit equals cut commit in head step, want cut=true, got: $(cat "$sec/output")"

  echo 3.1.0 >"$state/manifest.$pr_merge"
  echo 0 >"$state/active.release-cut_$pr_merge"
  : >"$state/calls"
  : >"$sec/summary"
  MAJOR_COMPAT="" MAJOR_COMPAT_SHA="" "$cut" "$pr_merge" || fail "AF: minor dispatch stopped with exit $?"
  [ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$pr_merge" ] ||
    fail "AF: minor cut with no assessment, want dispatch, got: $(calls)"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$pr_merge" MAJOR_COMPAT="" MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$head_step" ||
    fail "AF: minor head step stopped with exit $?"
  [ "$(cat "$sec/output")" = "cut=true" ] || fail "AF: minor head step with no assessment, want cut=true, got: $(cat "$sec/output")"

  for bad in "$pr_merge" "$next"; do
    rm -f "$state/fail.manifest.$pr_merge" "$state/fail.manifest.$next" "$state/raw_manifest.$pr_merge" "$state/raw_manifest.$next"
    touch "$state/fail.manifest.$bad"
    echo 0 >"$state/active.release-cut_$pr_merge"
    : >"$state/calls"
    : >"$sec/summary"
    MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" "$cut" "$pr_merge" || fail "AG ($bad): dispatch stopped with exit $?"
    [ "$(dispatches)" = 0 ] || fail "AG ($bad): failed manifest lookup under bash -e must refuse dispatch, got: $(calls)"
    [ "$(cat "$sec/summary")" = "release: could not read manifest versions for $next -> $pr_merge; refusing to dispatch cut" ] ||
      fail "AG ($bad): dispatch summary: $(cat "$sec/summary")"
    : >"$sec/summary"
    : >"$sec/output"
    SHA="$pr_merge" MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$head_step" ||
      fail "AG ($bad): head step stopped with exit $?"
    [ "$(cat "$sec/output")" = "cut=false" ] || fail "AG ($bad): failed manifest lookup under bash -e must refuse cut, got: $(cat "$sec/output")"
    [ "$(cat "$sec/summary")" = "release: could not read manifest versions for $next -> $pr_merge; refusing to cut" ] ||
      fail "AG ($bad): head summary: $(cat "$sec/summary")"
  done

  rm -f "$state/fail.manifest.$pr_merge" "$state/fail.manifest.$next"
  for payload in '{}' '{"." : "not-a-version"}' '{"." : "3.1.0junk"}' '{"." : "999999999999999999999999.0.0"}' '{"." : "03.1.0"}'; do
    printf '%s\n' "$payload" >"$state/raw_manifest.$pr_merge"
    echo 0 >"$state/active.release-cut_$pr_merge"
    : >"$state/calls"
    : >"$sec/summary"
    MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" "$cut" "$pr_merge" || fail "AH ($payload): dispatch stopped with exit $?"
    [ "$(dispatches)" = 0 ] || fail "AH ($payload): invalid manifest under bash -e must refuse dispatch, got: $(calls)"
    : >"$sec/summary"
    : >"$sec/output"
    SHA="$pr_merge" MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$head_step" ||
      fail "AH ($payload): head step stopped with exit $?"
    [ "$(cat "$sec/output")" = "cut=false" ] || fail "AH ($payload): invalid manifest under bash -e must refuse cut, got: $(cat "$sec/output")"
  done

  rm -f "$state/raw_manifest.$pr_merge"
  echo "$parent" >"$state/main"
  touch "$state/fail.manifest.$pr_head"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$parent" PENDING="" PR='{"number":7}' MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$merge_step" ||
    fail "AG (merge): merge step stopped with exit $?"
  [ -z "$(calls)" ] || fail "AG (merge): failed manifest lookup under bash -e must refuse merge, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: #7 could not read manifest versions for $parent -> $pr_head; refusing to merge" ] ||
    fail "AG (merge): merge summary: $(cat "$sec/summary")"

  rm -f "$state/fail.manifest.$pr_head"
  printf '%s\n' '{"." : "03.1.0"}' >"$state/raw_manifest.$pr_head"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$parent" PENDING="" PR='{"number":7}' MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$merge_step" ||
    fail "AH (merge 03.1.0): merge step stopped with exit $?"
  [ -z "$(calls)" ] || fail "AH (merge 03.1.0): leading-zero manifest version must refuse merge, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: #7 could not read manifest versions for $parent -> $pr_head; refusing to merge" ] ||
    fail "AH (merge 03.1.0): merge summary: $(cat "$sec/summary")"
  rm -f "$state/raw_manifest.$pr_head"
}

section_pending() {
  rm -rf "$state"
  mkdir "$state"
  printf '%s\n' "$old" "$parent" "$pr_merge" >"$state/order"
  echo "$pr_merge" >"$state/main"
  echo "$parent" >"$state/parent.$pr_merge"
  echo success >"$state/ci.$parent"
  echo 3.0.0 >"$state/manifest.$parent"
  echo 3.1.0 >"$state/manifest.$pr_merge"
  echo "refs/heads/release-cut/$old" >"$state/refs"
  printf '[{"merged_at":null,"merge_commit_sha":"%s","labels":[{"name":"autorelease: pending"}]},{"merged_at":"2026-12-09T00:00:00Z","merge_commit_sha":"","labels":[{"name":"autorelease: pending"}]},{"merged_at":"2026-12-09T00:00:00Z","merge_commit_sha":"%s","labels":[{"name":"autorelease: tagged"}]}]\n' "$pr_merge" "$pr_merge" >"$state/pulls.closed.json"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
  GITHUB_OUTPUT="$sec/output" "$pending_step" || fail "AI: pending step stopped with exit $?"
  [ "$(cat "$sec/output")" = "commit=" ] || fail "AI: closed-unmerged, empty-sha, and tagged PRs must be ignored by pending step, got: $(cat "$sec/output")"
  MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" "$cut" "$pr_merge" || fail "AI: dispatch step stopped with exit $?"
  [ "$(dispatches)" = 0 ] || fail "AI: closed-unmerged and tagged PRs must not dispatch, got: $(calls)"
  [ "$(cat "$sec/summary")" = "release: $pr_merge is no longer the merge of a pending release PR; nothing is dispatched" ] ||
    fail "AI: dispatch summary: $(cat "$sec/summary")"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$pr_merge" MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$head_step" ||
    fail "AI: head step stopped with exit $?"
  [ "$(cat "$sec/output")" = "cut=false" ] || fail "AI: closed-unmerged and tagged PRs must not cut, got: $(cat "$sec/output")"

  printf '[{"merged_at":null,"merge_commit_sha":"%s","labels":[{"name":"autorelease: pending"}]},{"merged_at":"2026-12-09T00:00:00Z","merge_commit_sha":"%s","labels":[{"name":"autorelease: tagged"}]},{"merged_at":"2026-12-09T00:00:00Z","merge_commit_sha":"%s","labels":[{"name":"autorelease: pending"}]}]\n' "$old" "$old" "$pr_merge" >"$state/pulls.closed.json"
  : >"$state/calls"
  : >"$sec/summary"
  : >"$sec/output"
  GITHUB_OUTPUT="$sec/output" "$pending_step" || fail "AJ: pending step stopped with exit $?"
  [ "$(out commit)" = "$pr_merge" ] || fail "AJ: freshly merged pending PR must be returned by pending step, got: $(cat "$sec/output")"
  MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" "$cut" "$pr_merge" || fail "AJ: dispatch step stopped with exit $?"
  [ "$(calls | grep '^workflow run')" = "workflow run release.yml --ref release-cut/$pr_merge" ] ||
    fail "AJ: freshly merged pending PR must dispatch immediately via REST pulls, got: $(calls)"
  : >"$sec/summary"
  : >"$sec/output"
  SHA="$pr_merge" MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$head_step" ||
    fail "AJ: head step stopped with exit $?"
  [ "$(cat "$sec/output")" = "cut=true" ] || fail "AJ: freshly merged pending PR must cut via REST pulls, got: $(cat "$sec/output")"

  SHA="$parent" pr_state "$parent" 3.0.0 3.1.0 "$parent"
  printf '[{"number":5,"labels":[{"name":"other"}]},{"number":7,"labels":[{"name":"autorelease: pending"}]}]\n' >"$state/pulls.open.json"
  SHA="$parent" PENDING="" PR="" MAJOR_COMPAT=false MAJOR_COMPAT_SHA="" GITHUB_OUTPUT="$sec/output" "$merge_step" ||
    fail "AK: merge fallback via REST pulls stopped with exit $?"
  [ "$(calls)" = "$merged_calls" ] || fail "AK: merge fallback must find open pending PR #7 via REST pulls, post pr-title success, and merge, got: $(calls)"
  [ "$(out commit)" = "$pr_merge" ] || fail "AK: merge fallback output: $(cat "$sec/output")"
}

pids=()
for fn in section_dispatch section_merge_gates section_merge_runs section_workflow_run section_merge_status section_merge_titles_bad section_merge_titles_good section_rerun section_head section_pending; do
  (
    sec="$work/$fn"
    state="$sec/state"
    mkdir -p "$sec"
    export FAKE_GH_STATE="$state" GITHUB_STEP_SUMMARY="$sec/summary"
    "$fn"
  ) >"$work/$fn.log" 2>&1 &
  pids+=("$!:$fn")
done

failed=0
for entry in "${pids[@]}"; do
  pid="${entry%%:*}"
  fn="${entry#*:}"
  if ! wait "$pid"; then
    cat "$work/$fn.log" >&2
    failed=1
  fi
done
[ "$failed" -eq 0 ] || exit 1

echo "release cut: a tick dispatches a pending release once its parent's ci.yml is green, never on a pending or red parent, a running cut or a cut release, never deletes the cut ref of an overlapping or newer release, and a failed cleanup never blocks the dispatch; pending, merge, dispatch, and head read release PRs from strongly-consistent REST pulls (never Search-backed pr list) ignoring closed-unmerged, empty-sha, and tagged PRs while immediately dispatching and cutting a freshly merged pending release PR; steps.merge verifies Conventional Commit PR titles and posts commit status pr-title (success before merging, failure without merging on invalid titles) for both telar and unchecked callers; minor cuts dispatch and cut with no assessment, major cuts wait in both dispatch and head unless MAJOR_COMPAT=true pins the exact cut commit (even when main advances after the merge-step read), failed or invalid manifest lookups refuse merge, dispatch, and cut under bash -e without pipefail, merge-time holds remain as an early signal, jobs.release still runs on check-guild failure mapping missing evidence to false, and any merge skips when main moved past the verified commit; a release or workflow PR whose newest ci.yml run never started, whatever its conclusion, gets one rerun, or one ci.yml dispatch when GitHub refuses it or the run waits for approval (action_required), and stays red after that, and a retry that fails keeps the other PRs' retries and the merge of green workflow PRs and fails the step after them; steps.merge states merged, waiting or refused with its reason on every path, and the report step fails only the workflow_run run of a refused head's own CI completion and warns on main's completion and on a tick, also when main's CI is still running, and merges a green head only once main's head is green"
