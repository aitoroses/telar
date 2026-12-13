#!/usr/bin/env bash
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failed=0
case_idx=0
max_jobs="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)"
pids=()

run_case() {
  local id="$1" want="$2" label="$3" edit="$4" message="${5:-}"
  local cdir="$work/c$id" out status=0
  mkdir -p "$cdir"
  cp -R "$repo/.github/workflows" "$cdir/workflows"
  cp "$repo/release-please-config.json" "$cdir/release-please-config.json"
  local file="${edit%%:*}" expr="${edit#*:}"
  if [ "$file" = release-please-config.json ]; then
    yq -i -o=json "$expr" "$cdir/$file"
  elif [ -n "$edit" ]; then
    yq -i "$expr" "$cdir/workflows/$file"
  fi
  out="$("$repo/scripts/ci-lint.sh" "$cdir/workflows" "$cdir/release-please-config.json" 2>&1)" || status=$?
  if [ "$want" = pass ] && [ "$status" -ne 0 ]; then
    echo "ci-lint-test: $label: want pass, got exit $status: $out" >&2
    return 1
  elif [ "$want" = fail ] && { [ "$status" -eq 0 ] || [[ "$out" != *"$message"* ]]; }; then
    echo "ci-lint-test: $label: want a failure naming '$message', got exit $status: $out" >&2
    return 1
  fi
  return 0
}

expect() {
  case_idx=$((case_idx + 1))
  run_case "$case_idx" "$@" &
  pids+=("$!")
  if [ "${#pids[@]}" -ge "$max_jobs" ]; then
    for pid in "${pids[@]}"; do
      wait "$pid" || failed=1
    done
    pids=()
  fi
}

group="concurrency.group: release-\${{ github.ref }} exactly"
guard="its if is exactly"
shared="the shared release workflow aitoroses/telar/.github/workflows/release-pr.yml"
release='(.jobs.release.steps[] | select(.id == "release")).if'
step='.jobs.release.steps += [{"name": "mutant", "uses": "%s", "with": {"skip-github-pull-request": true}}]'
pr_step='.jobs.release.steps += [{"name": "open a PR", "run": "%s"}]'

expect pass "the workflows as they are" ""
expect fail "a group keyed by event" "release.yml:.concurrency.group = \"release-\${{ github.event_name == 'schedule' && 'schedule' || github.ref }}\"" "$group"
expect fail "a group keyed by run" "release.yml:.concurrency.group = \"release-\${{ github.run_id }}\"" "$group"
expect fail "a pending check a tick bypasses" "release-pr.yml:$release = \"\${{ !steps.pending.outputs.commit || github.event_name == 'schedule' }}\"" "$guard"
expect fail "no pending check" "release-pr.yml:$release = \"\${{ steps.gate.outputs.go == 'true' || github.event_name == 'schedule' }}\"" "$guard"
expect fail "a pending check only inside a string" "release-pr.yml:$release = \"\${{ github.event_name != 'x && !steps.pending.outputs.commit && y' }}\"" "$guard"
expect fail "a caller with no release group" "release.yml:del(.concurrency)" "$group"
expect fail "release-please outside the shared workflow" "release.yml:$(printf "$step" googleapis/release-please-action@45996ed1f6d02564a971a2fa1b5860e934307cf7 | sed 's/jobs.release/jobs.build/g')" "$shared"
expect fail "a GitHub App token" "release-pr.yml:$(printf "$step" actions/create-github-app-token@v2)" "$shared"
expect fail "a secret other than GITHUB_TOKEN" "release-pr.yml:.jobs.release.env.TOKEN = \"\${{ secrets.RELEASE_APP_PRIVATE_KEY }}\"" "$shared"
expect fail "a PR with no ci.yml dispatch" "release-pr.yml:$(printf "$pr_step" 'gh pr create --head auto/x')" "$shared"
expect fail "a PR on a branch nothing merges" "release-pr.yml:$(printf "$pr_step" 'gh pr create --head x; gh workflow run ci.yml --ref x')" "$shared"
expect fail "a ci.yml that cannot be dispatched" "ci.yml:del(.on.workflow_dispatch)" "add on.workflow_dispatch"
expect fail "an auto/ PR with its dispatch but no merge step" "release-pr.yml:$(printf "$pr_step" 'gh pr create --head auto/x; gh workflow run ci.yml --ref auto/x') | del(.jobs.release.steps[] | select(.name == \"Merge green workflow-opened PRs\"))" "keep one step 'Merge green workflow-opened PRs'"
merge_step='(.jobs.release.steps[] | select(.name == "Merge green workflow-opened PRs"))'
expect fail "a merge step disabled by its if" "release-pr.yml:$merge_step.if = \"\${{ false }}\"" "keep one step 'Merge green workflow-opened PRs'"
expect fail "a merge step that runs on a tick only" "release-pr.yml:$merge_step.if = \"github.event_name == 'schedule'\"" "keep one step 'Merge green workflow-opened PRs'"
expect fail "a merge step in a disabled job" "release-pr.yml:.jobs.release.if = \"\${{ false }}\"" "keep one step 'Merge green workflow-opened PRs'"
expect fail "an auto/ PR with its dispatch and no release caller" "release.yml:$(printf "$pr_step" 'gh pr create --head auto/x; gh workflow run ci.yml --ref auto/x' | sed 's/jobs.release/jobs.build/') | del(.jobs.release)" "no workflow calls"
expect fail "no bump-minor-pre-major" 'release-please-config.json:del(.["bump-minor-pre-major"])' '"bump-minor-pre-major": true'
expect fail "bump-minor-pre-major off" 'release-please-config.json:.["bump-minor-pre-major"] = false' '"bump-minor-pre-major": true'
sections='(.["changelog-sections"][] | select(.type == "%s"))'
expect fail "no changelog-sections, so refactor is hidden" 'release-please-config.json:del(.["changelog-sections"])' 'releasable types: refactor'
expect fail "refactor hidden" "release-please-config.json:$(printf "$sections" refactor).hidden = true" 'releasable types: refactor'
expect fail "refactor under another section" "release-please-config.json:$(printf "$sections" refactor).section = \"Code Refactoring\"" 'releasable types: refactor'
expect fail "refactor dropped" 'release-please-config.json:del(.["changelog-sections"][] | select(.type == "refactor"))' 'releasable types: refactor'
expect fail "docs visible" "release-please-config.json:$(printf "$sections" docs) |= del(.hidden)" 'releasable types: refactor'
expect fail "fix dropped" 'release-please-config.json:del(.["changelog-sections"][] | select(.type == "fix"))' 'releasable types: refactor'
expect fail "no major_compat input on release-pr.yml" 'release-pr.yml:del(.on.workflow_call.inputs.major_compat)' 'guard major release PRs and cuts'
expect fail "no major_compat_sha input on release-pr.yml" 'release-pr.yml:del(.on.workflow_call.inputs.major_compat_sha)' 'guard major release PRs and cuts'
expect fail "no MAJOR_COMPAT guard in steps.merge" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run = "gh pr merge"' 'guard major release PRs and cuts'
expect fail "no MAJOR_COMPAT guard in steps.dispatch" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "dispatch")).run = "gh workflow run release.yml"' 'guard major release PRs and cuts'
expect fail "no MAJOR_COMPAT guard in steps.head" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "head")).run = "echo cut=true"' 'guard major release PRs and cuts'
expect fail "release.yml omits major_compat" 'release.yml:del(.jobs.release.with.major_compat)' 'pass major_compat'
expect fail "release.yml omits major_compat_sha" 'release.yml:del(.jobs.release.with.major_compat_sha)' 'pass major_compat'
expect fail "release.yml skips on check-guild failure" 'release.yml:.jobs.release.if = "${{ always() && !cancelled() && (needs.check-guild.result == '\''success'\'' || needs.check-guild.result == '\''skipped'\'') }}"' 'keep jobs.release running when check-guild fails'
expect fail "release.yml omits result check in major_compat" 'release.yml:.jobs.release.with.major_compat = "${{ needs.check-guild.outputs.ok == '\''true'\'' }}"' 'pass major_compat'
expect fail "release-pr.yml uses Search-backed gh pr list --state merged" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "pending")).run = "gh pr list --repo \"$GITHUB_REPOSITORY\" --state merged --base main"' 'repos/$GITHUB_REPOSITORY/pulls'
expect fail "release.yml uses Search-backed gh pr list --label" 'release.yml:(.jobs["check-guild"].steps[] | select(.id == "detect")).run = "gh pr list --repo \"$GITHUB_REPOSITORY\" --state open --base main --label '\''autorelease: pending'\''"' 'repos/$GITHUB_REPOSITORY/pulls'
expect fail "ci.yml omits check-guild" 'ci.yml:del(.jobs["check-guild"])' 'keep job check-guild in ci.yml'
expect fail "ci.yml check-guild renames check" 'ci.yml:.jobs["check-guild"].name = "other-check"' 'keep job check-guild in ci.yml'
expect fail "ci.yml check-guild step sets continue-on-error" 'ci.yml:(.jobs["check-guild"].steps[] | select((.run // "") | test("check-installation-compat")))."continue-on-error" = true' 'keep job check-guild in ci.yml'
expect fail "ci.yml check-guild step disabled by if false" 'ci.yml:(.jobs["check-guild"].steps[] | select((.run // "") | test("check-installation-compat"))).if = "false"' 'keep job check-guild in ci.yml'
expect fail "ci.yml check-guild job sets continue-on-error" 'ci.yml:.jobs["check-guild"]."continue-on-error" = true' 'keep job check-guild in ci.yml'
expect fail "ci.yml check-guild job disabled by if" 'ci.yml:.jobs["check-guild"].if = "${{ false }}"' 'keep job check-guild in ci.yml'
expect fail "release.yml check-guild omits distinct name" 'release.yml:del(.jobs["check-guild"].name)' 'only ci.yml may publish check name check-guild'
expect fail "release.yml check-guild duplicates check-guild name" 'release.yml:.jobs["check-guild"].name = "check-guild"' 'only ci.yml may publish check name check-guild'
expect fail "ci.yml check-guild omits statuses write" 'ci.yml:del(.jobs["check-guild"].permissions.statuses)' 'give only job check-guild permissions.statuses: write'
expect fail "ci.yml grants workflow-level statuses write" 'ci.yml:.permissions.statuses = "write"' 'give only job check-guild permissions.statuses: write'
expect fail "ci.yml check job grants statuses write" 'ci.yml:.jobs.check.permissions.statuses = "write"' 'give only job check-guild permissions.statuses: write'
expect fail "ci.yml check-guild omits workflow_dispatch status step" 'ci.yml:del(.jobs["check-guild"].steps[] | select((.run // "") | test("/statuses/")))' 'give only job check-guild permissions.statuses: write'
expect fail "ci.yml check-guild status step omits always()" 'ci.yml:(.jobs["check-guild"].steps[] | select((.run // "") | test("/statuses/"))).if = "${{ github.event_name == '\''workflow_dispatch'\'' && !cancelled() }}"' 'give only job check-guild permissions.statuses: write'
expect fail "release-pr.yml steps.merge omits --event workflow_dispatch" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run |= sub("--event workflow_dispatch "; "")' 'filter ci.yml runs in steps.merge with --event workflow_dispatch'
expect fail "release-pr.yml steps.merge omits check-guild status check" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run |= sub("commits/\\$head/status"; "commits/$head/ignored")' 'require check-guild commit status on head before merging'
expect fail "release.yml omits statuses: write on release caller" 'release.yml:del(.jobs.release.permissions.statuses)' 'reusable workflows cannot elevate caller permissions'
expect fail "release.yml downgrades statuses to read on release caller" 'release.yml:.jobs.release.permissions.statuses = "read"' 'statuses: write'
expect fail "release.yml downgrades contents on release caller" 'release.yml:.jobs.release.permissions.contents = "read"' 'reusable workflows cannot elevate caller permissions'
expect fail "release-pr.yml steps.merge omits pr-title status posting" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run |= sub("context=pr-title"; "context=other")' 'post fail-closed pr-title commit status'
expect fail "release-pr.yml steps.merge omits pr-title failure status" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run |= sub("state=failure"; "state=skipped")' 'post fail-closed pr-title commit status'
expect fail "release-pr.yml steps.merge omits fresh title re-read" 'release-pr.yml:(.jobs.release.steps[] | select(.id == "merge")).run |= sub("--json headRefOid,title"; "--json headRefOid")' 're-read headRefOid and title'
expect fail "release-pr.yml downgrades statuses to read" 'release-pr.yml:.jobs.release.permissions.statuses = "read"' 'post fail-closed pr-title commit status'
expect fail "ci.yml check-guild compat step omits timeout-minutes" 'ci.yml:del((.jobs["check-guild"].steps[] | select(.id == "compat"))["timeout-minutes"])' 'set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml check-guild compat step timeout equals job timeout" 'ci.yml:(.jobs["check-guild"].steps[] | select(.id == "compat"))["timeout-minutes"] = 10' 'set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml check-guild compat step timeout exceeds job timeout" 'ci.yml:(.jobs["check-guild"].steps[] | select(.id == "compat"))["timeout-minutes"] = 11' 'set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml integration job with untimed step fails" 'ci.yml:.jobs.integration = {"name":"Integration suite","runs-on":"ubuntu-latest","timeout-minutes":10,"steps":[{"name":"Run suite","run":"just test --all"}]}' 'job integration: step '\''Run suite'\'' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml integration job with timed setup step and untimed suite step fails" 'ci.yml:.jobs.integration = {"name":"Integration suite","runs-on":"ubuntu-latest","timeout-minutes":10,"steps":[{"name":"Prepare fixture","timeout-minutes":1,"run":"true"},{"name":"Run suite","run":"just test --all"}]}' 'job integration: step '\''Run suite'\'' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml integration job with matched setup step and untimed suite step fails" 'ci.yml:.jobs.integration = {"name":"Integration suite","runs-on":"ubuntu-latest","timeout-minutes":10,"steps":[{"name":"Prepare integration fixture","timeout-minutes":1,"run":"true"},{"name":"Run suite","run":"just test --all"}]}' 'job integration: step '\''Run suite'\'' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes 10'
expect fail "ci.yml check-guild with untimed run step beside compat fails" 'ci.yml:.jobs["check-guild"].steps += [{"name":"Run guild suite","run":"just test --all"}]' 'job check-guild: step '\''Run guild suite'\'' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes 10'
expect pass "ci.yml integration job with timed steps below job timeout passes" 'ci.yml:.jobs.integration = {"name":"Integration suite","runs-on":"ubuntu-latest","timeout-minutes":10,"steps":[{"name":"Prepare integration fixture","timeout-minutes":1,"run":"true"},{"name":"Run suite","timeout-minutes":8,"run":"just test --all"}]}'
wr="on.workflow_run belongs only to a caller of"
same_repo=" && github.event.workflow_run.head_repository.full_name == github.repository"
expect fail "workflow_run on a workflow that does not call release-pr.yml" 'verify-npm.yml:.on.workflow_run = {"workflows": ["ci"], "types": ["completed"]}' "$wr"
expect fail "workflow_run after another workflow" 'release.yml:.on.workflow_run.workflows = ["release"]' "$wr"
expect fail "workflow_run on a requested ci run" 'release.yml:.on.workflow_run.types = ["requested", "completed"]' "$wr"
expect fail "a release caller without the head-repository guard" "release.yml:.jobs.release.if |= sub(\"$same_repo\"; \"\")" "$wr"
expect fail "a root job without the head-repository guard" 'release.yml:.jobs["check-guild"].if = "${{ !inputs.tag }}"' "$wr"
expect fail "a checkout of the triggering run's head" 'release.yml:(.jobs["check-guild"].steps[] | select((.uses // "") | test("checkout"))).with.ref = "${{ github.event.workflow_run.head_sha }}"' "$wr"
expect fail "an artifact download from the triggering run" 'release.yml:.jobs["check-guild"].steps += [{"uses": "actions/download-artifact@v8", "with": {"run-id": "${{ github.event.workflow_run.id }}"}}]' "$wr"
expect fail "a PR-mode step that a workflow_run run skips" "release-pr.yml:$release = \"\${{ !steps.pending.outputs.commit && (steps.gate.outputs.go == 'true' || github.event_name == 'schedule') }}\"" "$guard"
expect fail "a merge step that a workflow_run run skips" "release-pr.yml:$merge_step.if = \"github.event_name == 'push' || github.event_name == 'schedule'\"" "keep one step 'Merge green workflow-opened PRs'"
expect pass "a PR under auto/ with its ci.yml dispatch" "release-pr.yml:$(printf "$pr_step" 'gh pr create --head auto/x; gh workflow run ci.yml --ref auto/x')"

guild_work="$work/guild-like"
mkdir -p "$guild_work/scripts"
cp "$repo/scripts/ci-lint.sh" "$guild_work/scripts/ci-lint.sh"
cp -R "$repo/.github/workflows" "$guild_work/workflows"
cp "$repo/release-please-config.json" "$guild_work/release-please-config.json"
yq -i 'del(.jobs["check-guild"])' "$guild_work/workflows/ci.yml"
out=""
status=0
out="$("$guild_work/scripts/ci-lint.sh" "$guild_work/workflows" "$guild_work/release-please-config.json" 2>&1)" || status=$?
if [ "$status" -ne 0 ]; then
  echo "ci-lint-test: guild-like repo without check-installation-compat.sh: want pass, got exit $status: $out" >&2
  failed=1
fi

guild_caller="$work/guild-caller"
mkdir -p "$guild_caller/workflows"
cp "$repo/.github/workflows/ci.yml" "$guild_caller/workflows/ci.yml"
cp "$repo/release-please-config.json" "$guild_caller/release-please-config.json"
yq -i 'del(.jobs["check-guild"])' "$guild_caller/workflows/ci.yml"
out=""
status=0
out="$("$repo/scripts/ci-lint.sh" "$guild_caller/workflows" "$guild_caller/release-please-config.json" 2>&1)" || status=$?
if [ "$status" -ne 0 ]; then
  echo "ci-lint-test: guild caller without release-pr.yml: want pass, got exit $status: $out" >&2
  failed=1
fi

for pid in "${pids[@]}"; do
  wait "$pid" || failed=1
done

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "ci-lint-test: the release lint passes main's workflows, guild-like repos without check-guild, and a workflow PR under auto/ with its CI, and refuses 5 release-race mutants, a caller outside the release group, release-please outside release-pr.yml, an App token, another secret, a workflow PR with no CI or no merge, a ci.yml with no workflow_dispatch, a workflow PR whose merge step or release caller is gone, a merge step disabled by its if or its job's, a release-please config without bump-minor-pre-major or whose releasable commit types are not feat, fix, perf, revert and refactor, missing major_compat guards, Search-backed gh pr list calls in release workflows, removing or weakening check-guild or its workflow_dispatch commit status in ci.yml, omitting --event workflow_dispatch or fail-closed pr-title commit status in steps.merge, callers not granting statuses: write, and an on.workflow_run outside the release caller, after another workflow or event type, without the head-repository guard, or checking out or downloading from the triggering run, and the PR-mode and merge steps without the workflow_run alternative"
