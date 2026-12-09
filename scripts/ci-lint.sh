#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
dir="${1:-$repo_root/.github/workflows}"
config="${2:-$repo_root/release-please-config.json}"
main_by_sha="github.ref == 'refs/heads/main' && github.sha"
failed=0
fail() {
  echo "$1: $2" >&2
  failed=1
}

check_triggers() {
  local file="$1" name="$2" triggers
  triggers="$(yq -r '.on | ((select(tag == "!!map") | keys | .[]), (select(tag == "!!seq") | .[]), select(tag == "!!str"))' "$file")"
  if grep -qx push <<<"$triggers" &&
    [ "$(yq -o=json -I=0 '.on.push // {} | with_entries(select(.key != "paths" and .key != "paths-ignore"))' "$file" 2>/dev/null)" != '{"branches":["main"]}' ]; then
    fail "$name" "push triggers only on main (on.push.branches: [main]); a branch is checked by its pull_request run"
  fi
  grep -qxE 'push|pull_request' <<<"$triggers" || return 0
  local group cancel
  group="$(yq -r '.concurrency | (select(tag == "!!map") | .group // ""), (select(tag == "!!str"))' "$file")"
  cancel="$(yq -r '.concurrency | select(tag == "!!map") | .["cancel-in-progress"] // ""' "$file")"
  if [ -z "$group" ]; then
    fail "$name" "add concurrency, so a superseded branch run is cancelled"
  elif [ "$cancel" = true ] && [[ "$group" != *"$main_by_sha"* ]]; then
    fail "$name" "concurrency cancels main runs: key main by commit, group: ci-\${{ $main_by_sha || github.ref }}"
  fi
}

every_pull_request() {
  [ "$(yq '.on | (tag == "!!map" and has("pull_request") and ((.pull_request // {}) | (has("paths") or has("paths-ignore") or has("branches") or has("branches-ignore")) | not)) or (tag == "!!seq" and any_c(. == "pull_request")) or (tag == "!!str" and . == "pull_request")' "$1")" = true ]
}

check_jobs() {
  local file="$1" name="$2" job timeout step_name step_timeout
  while IFS=$'\t' read -r job timeout; do
    if ! [[ "$timeout" =~ ^[0-9]+$ ]]; then
      fail "$name" "job $job: set timeout-minutes, so a hung job cannot run for hours (now: $timeout)"
    elif every_pull_request "$file" && [ "$timeout" -gt 10 ]; then
      fail "$name" "job $job: runs on every pull request, so set timeout-minutes to at most 10 (now: $timeout)"
    fi
  done < <(yq -r '.jobs | to_entries[] | select(.value | has("uses") | not) | [.key, (.value["timeout-minutes"] // "none")] | @tsv' "$file")
  if every_pull_request "$file"; then
    while IFS=$'\t' read -r job timeout step_name step_timeout; do
      if ! [[ "$timeout" =~ ^[0-9]+$ ]]; then
        continue
      fi
      if ! [[ "$step_timeout" =~ ^[0-9]+$ ]] || [ "$step_timeout" -lt 1 ] || [ "$step_timeout" -ge "$timeout" ]; then
        fail "$name" "job $job: step '$step_name' runs a per-PR compat/integration check, so set step timeout-minutes strictly below job timeout-minutes $timeout (now: $step_timeout)"
      fi
    done < <(yq -o=json -I=0 '.' "$file" | jq -r '.jobs | to_entries[] | select(.value | has("uses") | not) | select(((.key | test("compat|integration|check-guild"; "i")) or ((.value.name // "") | test("compat|integration|check-guild"; "i")) or ([.value.steps[]? | select((.id == "compat") or ((.run // "") | test("check-installation-compat\\.sh")))] | length > 0))) | .key as $job | (.value["timeout-minutes"] // "none") as $jt | [.value.steps[]? | select((.id == "compat") or ((.run // "") | test("check-installation-compat\\.sh")) or ((.name // "") | test("compat|integration"; "i")) or ((.id // "") | test("compat|integration"; "i")))] as $matched | if ($matched | length) > 0 then $matched[] | [$job, ($jt | tostring), (.name // .id // "unnamed"), ((.["timeout-minutes"] // "none") | tostring)] else [.value.steps[]? | select(((.run // "") != "") and ((.["timeout-minutes"] // null) | (type == "number" and . >= 1 and ($jt | type == "number") and . < $jt)))] as $timed | if ($timed | length) > 0 then empty else [.value.steps[]? | select((.run // "") != "")] as $runs | if ($runs | length) > 0 then $runs[] | [$job, ($jt | tostring), (.name // .id // "unnamed"), ((.["timeout-minutes"] // "none") | tostring)] else [$job, ($jt | tostring), "<no timed execution step>", "none"] end end end | @tsv')
  fi
  while IFS=$'\t' read -r job; do
    fail "$name" "job $job: give jdx/mise-action install_args with only the tools its recipe uses"
  done < <(yq -r '.jobs | to_entries[] | select([.value.steps[]? | select((.uses // "") | test("^jdx/mise-action@")) | select((.with.install_args // "") == "")] | length > 0) | .key' "$file")
}

check_docs_skip() {
  local file="$1" name="$2" job
  while IFS= read -r job; do
    fail "$name" "job $job: builds Rust, so add a step id: affected and a step named 'docs only', so a docs-only change skips it"
  done < <(yq -r '.jobs | to_entries[] | select([.value.steps[]? | select(((.uses // "") | test("^dtolnay/rust-toolchain@")) or ((.run // "") | test("\\b(cargo|rustup)\\b")))] | length > 0) | select(([.value.steps[]? | select(.id == "affected")] | length == 0) or ([.value.steps[]? | select(.name == "docs only")] | length == 0)) | .key' "$file")
}

shared="the shared release workflow aitoroses/telar/.github/workflows/release-pr.yml (./.github/workflows/release-pr.yml in telar)"
release_group='release-${{ github.ref }}'
release_pr_steps=()
release_callers=()
pr_openers=()
merge_step_if="github.event_name == 'push' || github.event_name == 'schedule'"
release_pr_if="\${{ !steps.pending.outputs.commit && (steps.gate.outputs.go == 'true' || github.event_name == 'schedule') }}"

group_of() {
  yq -r '.concurrency | (select(tag == "!!map") | .group // ""), (select(tag == "!!str"))' "$1"
}

check_release_group() {
  local file="$1" name="$2" group
  group="$(group_of "$file")"
  if [ "$group" != "$release_group" ]; then
    fail "$name" "release-please opens release PRs, so serialize every run on main that can open or merge one: concurrency.group: release-\${{ github.ref }} exactly (now: $group)"
  fi
}

check_release_step() {
  local file="$1" name="$2" cond keys key
  while IFS=$'\t' read -r cond keys; do
    release_pr_steps+=("$name")
    if [ "$(yq '.on | (tag == "!!map" and has("workflow_call"))' "$file")" != true ]; then
      check_release_group "$file" "$name"
    fi
    if [ "$cond" != "$release_pr_if" ]; then
      fail "$name" "release-please must not open a release PR while a merged one is untagged: its if is exactly $release_pr_if (now: $cond)"
    fi
    for key in target-branch config-file manifest-file release-as; do
      if grep -qxF "$key" <<<"${keys//,/$'\n'}"; then
        fail "$name" "drop $key from the release-please step that opens release PRs, so it uses the one canonical branch and the manifest's version"
      fi
    done
  done < <(yq -o=json -I=0 '[.jobs[].steps[]?]' "$file" | jq -r '.[] | select((.uses // "") | startswith("googleapis/release-please-action@")) | select((.with // {})["skip-github-pull-request"] | tostring != "true") | [(.if // ""), ((.with // {}) | keys | join(","))] | @tsv')
}

check_shared_release() {
  local file="$1" name="$2" json found
  json="$(yq -o=json -I=0 '.' "$file")"
  if [ "${name##*/}" != release-pr.yml ] &&
    jq -e '[.jobs[].steps[]? | select((.uses // "") | startswith("googleapis/release-please-action@"))] | length > 0' <<<"$json" >/dev/null; then
    fail "$name" "runs release-please itself; releases go through $shared, called from release.yml"
  fi
  if jq -e '[.jobs[] | select((.uses // "") | test("(^|/)\\.github/workflows/release-pr\\.yml(@|$)"))] | length > 0' <<<"$json" >/dev/null; then
    release_callers+=("$name")
    check_release_group "$file" "$name"
  fi
  if jq -e '[.jobs[].steps[]? | select((.run // "") | test("gh pr create"))] | length > 0' <<<"$json" >/dev/null; then
    pr_openers+=("$name")
  fi
  if jq -e '[.jobs[].steps[]? | select((.uses // "") | test("create-github-app-token"))] | length > 0' <<<"$json" >/dev/null; then
    fail "$name" "uses a GitHub App token; workflows use only GITHUB_TOKEN, as $shared does"
  fi
  found="$(grep -oE 'secrets(\.[A-Za-z_][A-Za-z0-9_-]*|\[)' "$file" | grep -vx 'secrets\.GITHUB_TOKEN' | sort -u | paste -sd, - || true)"
  if [ -n "$found" ] || jq -e '[.jobs[] | select(has("secrets"))] | length > 0' <<<"$json" >/dev/null; then
    fail "$name" "reads a secret other than GITHUB_TOKEN (${found:-secrets:}); workflows use only GITHUB_TOKEN, as $shared does"
  fi
  while IFS= read -r found; do
    fail "$name" "step '$found' opens a PR, so push it to a branch under auto/ and dispatch gh workflow run ci.yml on it; $shared merges it on that green run"
  done < <(jq -r '.jobs[].steps[]? | select((.run // "") | test("gh pr create")) | select(((.run | test("auto/")) and (.run | test("gh workflow run ci\\.yml"))) | not) | .name // .id // "unnamed"' <<<"$json")
  if [ "${name##*/}" = release-pr.yml ] || [ "${name##*/}" = release.yml ]; then
    while IFS= read -r found; do
      fail "$name" "step '$found' uses Search-backed gh pr list (--state merged or --label); query strongly-consistent REST repos/\$GITHUB_REPOSITORY/pulls instead (as $shared does)"
    done < <(jq -r '.jobs[].steps[]? | select(((.run // "") | gsub("\\\\\\n"; " ")) | test("gh[[:space:]]+pr[[:space:]]+(list|ls)[^\\n;]*[[:space:]](((--state|-s)(=|[[:space:]]+)['\''\"]?merged\\b)|((--label|-l)(=|[[:space:]]+)))")) | .name // .id // "unnamed"' <<<"$json")
  fi
}

check_workflow_prs() {
  local ci="$dir/ci.yml" shared_file="$dir/release-pr.yml" release_file="$dir/release.yml" wf
  if [ -e "$shared_file" ] && ! yq -o=json -I=0 '.' "$shared_file" |
    jq -e --arg cond "$merge_step_if" '[.jobs[] | select(has("if") | not) | .steps[]? | select(.name == "Merge green workflow-opened PRs" and .if == $cond) | (.run // "") | select(test("gh pr merge") and test("auto/") and test("--event workflow_dispatch") and test("gh workflow run ci\\.yml --repo \"\\$GITHUB_REPOSITORY\" --ref main"))] | length == 1' >/dev/null; then
    fail "${shared_file#"$repo_root"/}" "keep one step 'Merge green workflow-opened PRs', in a job with no if, with its if exactly $merge_step_if, that merges auto/ PRs on a green workflow_dispatch ci.yml run of their head and then dispatches ci.yml on main; workflow-opened PRs have no other merge path"
  fi
  if [ -e "$shared_file" ] && ! yq -o=json -I=0 '.' "$shared_file" |
    jq -e '.on.workflow_call.inputs.major_compat.type == "boolean" and .on.workflow_call.inputs.major_compat.default == true and .on.workflow_call.inputs.major_compat_sha.type == "string" and ([.jobs[].steps[]? | select(.id == "merge") | select((.env.MAJOR_COMPAT // "") == "${{ inputs.major_compat }}" and (.env.MAJOR_COMPAT_SHA // "") == "${{ inputs.major_compat_sha }}") | (.run // "") | select(test("\\.release-please-manifest\\.json") and test("MAJOR_COMPAT") and test("MAJOR_COMPAT_SHA") and test("parents\\[0\\]\\.sha"))] | length == 1) and ([.jobs[].steps[]? | select(.id == "dispatch" or .id == "head") | select((.env.MAJOR_COMPAT // "") == "${{ inputs.major_compat }}" and (.env.MAJOR_COMPAT_SHA // "") == "${{ inputs.major_compat_sha }}") | (.run // "") | select(test("\\.release-please-manifest\\.json") and test("MAJOR_COMPAT") and test("MAJOR_COMPAT_SHA"))] | length == 2)' >/dev/null; then
    fail "${shared_file#"$repo_root"/}" "guard major release PRs and cuts in steps.merge, steps.dispatch, and steps.head with workflow_call inputs major_compat (default true) and major_compat_sha, pinning MAJOR_COMPAT_SHA to the cut commit"
  fi
  if [ -e "$shared_file" ] && ! yq -o=json -I=0 '.' "$shared_file" |
    jq -e '[.jobs[] | select((.permissions.statuses // "") == "write") | .steps[]? | select(.id == "merge") | select((.env.RUN_URL // "") != "") | (.run // "") | select(test("--json headRefOid,title") and test("repos/\\$GITHUB_REPOSITORY/statuses/\\$head") and test("context=\"?pr-title\"?") and test("state=success") and test("state=failure"))] | length == 1' >/dev/null; then
    fail "${shared_file#"$repo_root"/}" "re-read headRefOid and title in steps.merge with statuses: write and post fail-closed pr-title commit status (state=success and state=failure) on head before merging"
  fi
  if [ -e "$shared_file" ] && [ -e "$release_file" ] && yq -o=json -I=0 '.' "$release_file" |
    jq -e '[.jobs[] | select((.uses // "") | test("(^|/)\\.github/workflows/release-pr\\.yml(@|$)")) | select(((.with // {}) | (has("major_compat") and has("major_compat_sha") and (.major_compat | tostring | test("needs\\.check-guild\\.result == '\''success'\''")) and (.major_compat_sha | tostring | test("needs\\.check-guild\\.outputs\\.sha")))) | not)] | length > 0' >/dev/null; then
    fail "${release_file#"$repo_root"/}" "pass major_compat (requiring needs.check-guild.result == 'success') and major_compat_sha to $shared so major releases pin the assessed commit"
  fi
  if [ -e "$shared_file" ] && [ -e "$release_file" ] && yq -o=json -I=0 '.' "$release_file" |
    jq -e '[.jobs[] | select((.uses // "") | test("(^|/)\\.github/workflows/release-pr\\.yml(@|$)")) | select(((.if // "") | (test("always\\(\\)") and test("needs\\.check-guild\\.result != '\''cancelled'\''") and (test("needs\\.check-guild\\.result == '\''success'\''") | not))) | not)] | length > 0' >/dev/null; then
    fail "${release_file#"$repo_root"/}" "keep jobs.release running when check-guild fails (always() and needs.check-guild.result != 'cancelled') so a failed compat check never stalls minor/patch or auto/ merges"
  fi
  if [ -e "$repo_root/scripts/check-installation-compat.sh" ] && [ -e "$shared_file" ]; then
    if [ ! -e "$ci" ] || ! yq -o=json -I=0 '.' "$ci" |
      jq -e '(.jobs["check-guild"] // null) as $job | $job != null and (($job.name // "check-guild") == "check-guild") and (($job | has("if")) | not) and (($job | has("continue-on-error")) | not) and ([$job.steps[]? | select(((.run // "") | test("scripts/check-installation-compat\\.sh")) and ((.run // "") | test("--github[[:space:]]+aitoroses/telar-guild")) and ((.if // "") == "steps.affected.outputs.code == '\''true'\''") and (has("continue-on-error") | not))] | length > 0)' >/dev/null; then
      fail "${ci#"$repo_root"/}" "keep job check-guild in ci.yml named check-guild running scripts/check-installation-compat.sh against --github aitoroses/telar-guild with if steps.affected.outputs.code == 'true' and no continue-on-error"
    fi
    if [ -e "$ci" ] && ! yq -o=json -I=0 '.' "$ci" |
      jq -e '(.jobs["check-guild"] // null) as $job | ((.permissions // {}) | has("statuses") | not) and $job != null and (($job.permissions.statuses // "") == "write") and ([.jobs | to_entries[] | select(.key != "check-guild" and ((.value.permissions // {}) | has("statuses")))] | length == 0) and ([$job.steps[]? | select(.id == "compat" and ((.run // "") | test("scripts/check-installation-compat\\.sh")))] | length == 1) and ([$job.steps[]? | select(((.if // "") | (test("always\\(\\)") and test("github\\.event_name == '\''workflow_dispatch'\''") and test("!cancelled\\(\\)"))) and (has("continue-on-error") | not) and ((.env.GH_TOKEN // "") == "${{ github.token }}") and ((.env.SHA // "") == "${{ github.sha }}") and ((.env.COMPAT // "") == "${{ steps.compat.outcome }}") and ((.run // "") | (test("repos/\\$GITHUB_REPOSITORY/statuses/\\$SHA") and test("context=\"?check-guild\"?") and test("state=failure"))))] | length == 1)' >/dev/null; then
      fail "${ci#"$repo_root"/}" "give only job check-guild permissions.statuses: write and report fail-closed commit status context check-guild on workflow_dispatch"
    fi
    if ! yq -o=json -I=0 '.' "$shared_file" |
      jq -e '[.jobs[].steps[]? | select(.id == "merge") | (.run // "") | select((test("gh run list[^\\n]*--workflow ci\\.yml[^\\n]*--event workflow_dispatch") or test("gh run list[^\\n]*--event workflow_dispatch[^\\n]*--workflow ci\\.yml")) and test("repos/\\$GITHUB_REPOSITORY/commits/\\$head/status") and test("context == \"check-guild\""))] | length == 1' >/dev/null; then
      fail "${shared_file#"$repo_root"/}" "filter ci.yml runs in steps.merge with --event workflow_dispatch and require check-guild commit status on head before merging"
    fi
    for wf in "$dir"/*.yml "$dir"/*.yaml; do
      [ -e "$wf" ] || continue
      [ "$wf" = "$ci" ] && continue
      if yq -o=json -I=0 '.' "$wf" |
        jq -e '[.jobs | to_entries[] | select((.value.name // .key) == "check-guild")] | length > 0' >/dev/null; then
        fail "${wf#"$repo_root"/}" "only ci.yml may publish check name check-guild; give this job a distinct name (such as release-check-guild)"
      fi
    done
  fi
  if [ "${#pr_openers[@]}" -gt 0 ] && [ "${#release_callers[@]}" -eq 0 ]; then
    fail "${pr_openers[*]}" "opens a PR, but no workflow calls $shared, which merges it; call it from release.yml"
  fi
  if [ "${#pr_openers[@]}" -gt 0 ] || [ "${#release_callers[@]}" -gt 0 ]; then
    if [ ! -e "$ci" ] || [ "$(yq '.on | (tag == "!!map" and has("workflow_dispatch")) or (tag == "!!seq" and any_c(. == "workflow_dispatch")) or (tag == "!!str" and . == "workflow_dispatch")' "$ci")" != true ]; then
      fail "${ci#"$repo_root"/}" "add on.workflow_dispatch: workflow-opened PRs and main after their merge get CI only by gh workflow run ci.yml, which $shared and the PR opener run"
    fi
  fi
  local callee="$shared_file" needed_perms missing_rows job missing
  [ -e "$callee" ] || callee="$repo_root/.github/workflows/release-pr.yml"
  if [ "${#release_callers[@]}" -gt 0 ] && [ -e "$callee" ]; then
    needed_perms="$(yq -o=json -I=0 '.' "$callee" | jq -c 'def rank: if . == "write" then 2 elif . == "read" then 1 else 0 end; (.permissions // {}) as $top | reduce ([.jobs[] | (.permissions // $top) | select(type == "object") | to_entries[]] | .[]) as $e ({}; .[$e.key] = ([.[$e.key] // 0, ($e.value | rank)] | max)) | with_entries(select(.value > 0))')"
    for wf in "${release_callers[@]}"; do
      missing_rows="$(yq -o=json -I=0 '.' "$dir/${wf##*/}" | jq -r --argjson need "$needed_perms" 'def rank: if . == "write" then 2 elif . == "read" then 1 else 0 end; def perm_name: if . == 2 then "write" else "read" end; def grant($p; $k): if $p == "write-all" then 2 elif $p == "read-all" then 1 elif ($p | type) == "object" then (($p[$k] // "none") | rank) else 0 end; .permissions as $top | .jobs | to_entries[] | select((.value.uses // "") | test("(^|/)\\.github/workflows/release-pr\\.yml(@|$)")) | (.value.permissions // $top // {}) as $p | [($need | to_entries[]) | select(grant($p; .key) < .value) | "\(.key): \(.value | perm_name)"] as $miss | select(($miss | length) > 0) | [.key, ($miss | join(", "))] | @tsv')"
      while IFS=$'\t' read -r job missing; do
        [ -n "$job" ] || continue
        fail "$wf" "job $job calls $shared without granting required permissions ($missing); reusable workflows cannot elevate caller permissions"
      done <<<"$missing_rows"
    done
  fi
}

check_release_config() {
  if [ "${#release_pr_steps[@]}" -gt 1 ]; then
    fail "${release_pr_steps[*]}" "release-please opens release PRs in ${#release_pr_steps[@]} steps; keep one and give the others skip-github-pull-request: true"
  fi
  if ! jq -e '(.packages | keys) == ["."] and .packages["."]["package-name"] == "telar" and ([., .packages["."]] | all(has("component") or has("release-as") or has("separate-pull-requests") or has("group-pull-request-title-pattern") | not))' "$config" >/dev/null; then
    fail "release-please-config.json" "keep one package \".\" named telar with no component, release-as, separate-pull-requests or group-pull-request-title-pattern, so release PRs use one branch and never force a version"
  fi
  if [ "$(jq '."bump-minor-pre-major"' "$config")" != true ]; then
    fail "release-please-config.json" "set \"bump-minor-pre-major\": true, so a breaking commit on 0.x proposes a minor"
  fi
}

for file in "$dir"/*.yml "$dir"/*.yaml; do
  [ -e "$file" ] || continue
  name="${file#"$repo_root"/}"
  check_triggers "$file" "$name"
  check_jobs "$file" "$name"
  check_release_step "$file" "$name"
  check_shared_release "$file" "$name"
  if every_pull_request "$file"; then
    check_docs_skip "$file" "$name"
  fi
done
check_workflow_prs
check_release_config

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "ci-lint: $(find "$dir" -maxdepth 1 -name '*.y*ml' | wc -l | tr -d ' ') workflows hold the CI shape"
