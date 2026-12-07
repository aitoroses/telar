#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
dir="${1:-$repo_root/.github/workflows}"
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
  local file="$1" name="$2" job timeout
  while IFS=$'\t' read -r job timeout; do
    if ! [[ "$timeout" =~ ^[0-9]+$ ]]; then
      fail "$name" "job $job: set timeout-minutes, so a hung job cannot run for hours (now: $timeout)"
    elif every_pull_request "$file" && [ "$timeout" -gt 10 ]; then
      fail "$name" "job $job: runs on every pull request, so set timeout-minutes to at most 10 (now: $timeout)"
    fi
  done < <(yq -r '.jobs | to_entries[] | [.key, (.value["timeout-minutes"] // "none")] | @tsv' "$file")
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

release_pr_steps=()
pending_guarded() {
  local top="${1//[[:space:]]/}"
  top="${top#\$\{\{}"
  top="${top%\}\}}"
  while [[ "$top" =~ \([^()]*\) ]]; do
    top="${top//"${BASH_REMATCH[0]}"/_}"
  done
  [[ "$top" != *'||'* && "&&$top&&" == *'&&!steps.pending.outputs.commit&&'* ]]
}

check_release_step() {
  local file="$1" name="$2" cond keys group key
  while IFS=$'\t' read -r cond keys; do
    release_pr_steps+=("$name")
    group="$(yq -r '.concurrency | (select(tag == "!!map") | .group // ""), (select(tag == "!!str"))' "$file")"
    if [ "$group" != 'release-${{ github.ref }}' ]; then
      fail "$name" "release-please opens release PRs, so serialize every run on main that can open or merge one: concurrency.group: release-\${{ github.ref }} exactly (now: $group)"
    fi
    if ! pending_guarded "$cond"; then
      fail "$name" "release-please must not open a release PR while a merged one is untagged: make !steps.pending.outputs.commit a top-level && term of its if, with no top-level || (now: $cond)"
    fi
    for key in target-branch config-file manifest-file release-as; do
      if grep -qxF "$key" <<<"${keys//,/$'\n'}"; then
        fail "$name" "drop $key from the release-please step that opens release PRs, so it uses the one canonical branch and the manifest's version"
      fi
    done
  done < <(yq -o=json -I=0 '[.jobs[].steps[]?]' "$file" | jq -r '.[] | select((.uses // "") | startswith("googleapis/release-please-action@")) | select((.with // {})["skip-github-pull-request"] | tostring != "true") | [(.if // ""), ((.with // {}) | keys | join(","))] | @tsv')
}

check_release_config() {
  local config="$repo_root/release-please-config.json"
  if [ "${#release_pr_steps[@]}" -gt 1 ]; then
    fail "${release_pr_steps[*]}" "release-please opens release PRs in ${#release_pr_steps[@]} steps; keep one and give the others skip-github-pull-request: true"
  fi
  if ! jq -e '(.packages | keys) == ["."] and .packages["."]["package-name"] == "telar" and ([., .packages["."]] | all(has("component") or has("release-as") or has("separate-pull-requests") or has("group-pull-request-title-pattern") | not))' "$config" >/dev/null; then
    fail "release-please-config.json" "keep one package \".\" named telar with no component, release-as, separate-pull-requests or group-pull-request-title-pattern, so release PRs use one branch and never force a version"
  fi
}

for file in "$dir"/*.yml "$dir"/*.yaml; do
  [ -e "$file" ] || continue
  name="${file#"$repo_root"/}"
  check_triggers "$file" "$name"
  check_jobs "$file" "$name"
  check_release_step "$file" "$name"
  if every_pull_request "$file"; then
    check_docs_skip "$file" "$name"
  fi
done
check_release_config

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "ci-lint: $(find "$dir" -maxdepth 1 -name '*.y*ml' | wc -l | tr -d ' ') workflows hold the CI shape"
