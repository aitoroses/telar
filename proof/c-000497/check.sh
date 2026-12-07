#!/usr/bin/env bash
set -euo pipefail

proof="$(cd "$(dirname "$0")" && pwd)"
root="$(git rev-parse --show-toplevel)"
group_want="release-\${{ github.ref }}"
problems=()

problem() {
  problems+=("$1")
}

finish() {
  local ok="$1" p
  if [ "${#problems[@]}" -eq 0 ]; then
    echo "$ok"
    return 0
  fi
  for p in "${problems[@]}"; do
    echo "FAIL $p"
  done
  return 1
}

workflows() {
  find "$1" -maxdepth 1 -type f \( -name '*.yml' -o -name '*.yaml' \) | sort
}

reusable() {
  [ "$(yq '.on | (tag == "!!map" and has("workflow_call")) or (tag == "!!seq" and any_c(. == "workflow_call")) or (tag == "!!str" and . == "workflow_call")' "$1")" = true ]
}

release_please_steps() {
  yq '[.jobs[].steps[]? | select((.uses // "") | test("^googleapis/release-please-action@"))] | length' "$1"
}

release_please_pr_mode() {
  yq '[.jobs[].steps[]? | select((.uses // "") | test("^googleapis/release-please-action@")) | select(((.with // {})["skip-github-pull-request"] | tostring) != "true")] | length' "$1"
}

group_of() {
  yq -r '.concurrency | (select(tag == "!!map") | .group // ""), (select(tag == "!!str"))' "$1"
}

callers_of() {
  local dir="$1" target="./.github/workflows/$2" f
  while IFS= read -r f; do
    if [ "$(yq "[.jobs[] | select((.uses // \"\") == \"$target\")] | length" "$f")" -gt 0 ]; then
      echo "$f"
    fi
  done < <(workflows "$dir")
}

check_shape() {
  local dir="$root/.github/workflows" f found=() bad
  while IFS= read -r f; do
    [ "$(release_please_steps "$f")" -gt 0 ] || continue
    if reusable "$f"; then
      found+=("$f")
    else
      problem "$(basename "$f") runs release-please outside a reusable release workflow"
    fi
  done < <(workflows "$dir")
  if [ "${#found[@]}" -ne 1 ]; then
    problem "want one reusable (workflow_call) workflow that runs release-please, found ${#found[@]}"
  elif ! callers_of "$dir" "$(basename "${found[0]}")" | grep -qx "$dir/release.yml"; then
    problem "release.yml does not call ./.github/workflows/$(basename "${found[0]}")"
  fi
  bad="$(grep -nE 'create-github-app-token|secrets\.[A-Za-z_]+' "$dir"/*.y*ml | grep -v 'secrets\.GITHUB_TOKEN' || true)"
  [ -z "$bad" ] || problem "a credential other than GITHUB_TOKEN: $bad"
  bad="$(grep -nE 'gh pr merge.*--auto|enable-pull-request-automerge' "$dir"/*.y*ml || true)"
  [ -z "$bad" ] || problem "native auto-merge: $bad"
  for f in ${found[@]+"${found[@]}"}; do
    bad="$(yq -r '.jobs | to_entries[] | select(.value | has("runs-on")) | select(.value["runs-on"] != "ubuntu-latest") | .key' "$f" | paste -sd, -)"
    [ -z "$bad" ] || problem "$(basename "$f") jobs $bad do not run on ubuntu-latest"
  done
  finish "shape ok: one reusable release workflow runs release-please and release.yml calls it; GITHUB_TOKEN only; it runs on ubuntu-latest; no native auto-merge"
}

serialized() {
  local dir="$1" f="$2" callers c
  [ "$(group_of "$f")" = "$group_want" ] && return 0
  reusable "$f" || return 1
  callers="$(callers_of "$dir" "$(basename "$f")")"
  [ -n "$callers" ] || return 1
  while IFS= read -r c; do
    [ "$(group_of "$c")" = "$group_want" ] || return 1
  done <<<"$callers"
}

check_merges() {
  local dir="$root/.github/workflows" f json merges matched gated=0
  while IFS= read -r f; do
    json="$(yq -o=json -I=0 '.' "$f")"
    merges="$(jq '[.jobs[].steps[]?.run // "" | [scan("gh pr merge")] | length] | add // 0' <<<"$json")"
    matched="$(jq '[.jobs[].steps[]?.run // "" | [scan("--match-head-commit")] | length] | add // 0' <<<"$json")"
    if [ "$merges" -gt "$matched" ]; then
      problem "$(basename "$f"): $merges gh pr merge, only $matched with --match-head-commit"
    fi
    if [ "$merges" -gt 0 ] || [ "$(release_please_pr_mode "$f")" -gt 0 ]; then
      serialized "$dir" "$f" || problem "$(basename "$f") merges or opens release PRs outside concurrency group $group_want"
    fi
    gated=$((gated + $(jq '[.jobs[] | [.steps[]?.run // ""] | select(any(test("gh pr merge"))) | select(any(test("ci\\.yml") and test("workflow_dispatch")))] | length' <<<"$json")))
  done < <(workflows "$dir")
  [ "$gated" -gt 0 ] || problem "no job merges a PR on a workflow_dispatch ci.yml run"
  finish "merges ok: every gh pr merge uses --match-head-commit in $group_want, and a job merges workflow-opened PRs on a workflow_dispatch ci.yml run"
}

lint_exit() {
  local status=0
  "$root/scripts/ci-lint.sh" "$1" >/dev/null 2>&1 || status=$?
  echo "$status"
}

check_mutant() {
  local fixture="$proof/mutants/$1.yml" work base mutant
  work="$(mktemp -d)"
  cp -R "$root/.github/workflows" "$work/workflows"
  base="$(lint_exit "$work/workflows")"
  cp "$fixture" "$work/workflows/proof-$1.yml"
  mutant="$(lint_exit "$work/workflows")"
  rm -rf "$work"
  echo "base=$base mutant=$mutant"
}

check_guild() {
  local work dir uses sha tag want base mutant
  work="$(mktemp -d)"
  git clone -q --depth 1 --branch "${GUILD_REF:-main}" https://github.com/aitoroses/telar-guild "$work/guild"
  dir="$work/guild/.github/workflows"
  uses="$(yq -r '.jobs[].uses // ""' "$dir/release.yml" | grep -E '^aitoroses/telar/\.github/workflows/[^@]+@[0-9a-f]{40}$' || true)"
  if [ "$(grep -c . <<<"$uses" || true)" -ne 1 ]; then
    problem "guild release.yml does not call one telar reusable workflow at a commit sha (found: ${uses:-none})"
  else
    sha="${uses##*@}"
    tag="$(jq -r .tag "$work/guild/telar-pin.json")"
    want="$(gh api "repos/aitoroses/telar/commits/$tag" --jq .sha)"
    [ "$sha" = "$want" ] || problem "guild release.yml calls telar at $sha, the pinned $tag is $want"
  fi
  while IFS= read -r f; do
    [ "$(release_please_steps "$f")" -eq 0 ] || problem "guild $(basename "$f") runs release-please itself"
  done < <(workflows "$dir")
  ! grep -q 'A person' "$dir/telar-pin.yml" || problem "guild telar-pin.yml still says a person merges the PR"
  base="$(lint_exit "$dir")"
  grep -v 'gh workflow run ci.yml' "$dir/telar-pin.yml" >"$work/pin.yml"
  cp "$work/pin.yml" "$dir/telar-pin.yml"
  mutant="$(lint_exit "$dir")"
  rm -rf "$work"
  finish "guild ok: release.yml calls telar's reusable release workflow at the pinned tag's commit; no own release-please; telar's lint base=$base mutant=$mutant"
}

shared_name() {
  local f
  while IFS= read -r f; do
    if reusable "$f" && [ "$(release_please_steps "$f")" -gt 0 ]; then
      basename "$f"
      return 0
    fi
  done < <(workflows "$root/.github/workflows")
  echo "none"
}

lint_named() {
  local dir="$1" shared="$2" out status=0
  out="$("$root/scripts/ci-lint.sh" "$dir" 2>&1)" || status=$?
  if [ "$shared" != none ] && [[ "$out" == *"$shared"* ]]; then
    echo "$status yes"
  else
    echo "$status no"
  fi
}

check_named_mutant() {
  local work shared base mutant named
  work="$(mktemp -d)"
  shared="$(shared_name)"
  cp -R "$root/.github/workflows" "$work/workflows"
  base="$(lint_exit "$work/workflows")"
  cp "$proof/mutants/$1.yml" "$work/workflows/proof-$1.yml"
  read -r mutant named < <(lint_named "$work/workflows" "$shared")
  rm -rf "$work"
  echo "base=$base mutant=$mutant names-shared=$named"
}

check_guild_old_release() {
  local work dir shared base mutant named
  work="$(mktemp -d)"
  shared="$(shared_name)"
  git clone -q --depth 1 --branch "${GUILD_REF:-main}" https://github.com/aitoroses/telar-guild "$work/guild"
  dir="$work/guild/.github/workflows"
  base="$(lint_exit "$dir")"
  cp "$proof/mutants/guild-old-release.yml" "$dir/release.yml"
  read -r mutant named < <(lint_named "$dir" "$shared")
  rm -rf "$work"
  echo "base=$base mutant=$mutant names-shared=$named"
}

rule_row() {
  grep -E '^\|' "$1" | grep -F 'GITHUB_TOKEN' | grep -F 'workflow_dispatch' | grep -iF 'shared release workflow' | grep -F 'ci-lint' | grep -cF 'User 2026-12-07' || true
}

check_agents() {
  local work telar guild
  work="$(mktemp -d)"
  git clone -q --depth 1 --branch "${GUILD_REF:-main}" https://github.com/aitoroses/telar-guild "$work/guild"
  telar="$(rule_row "$root/AGENTS.md")"
  guild="$(rule_row "$work/guild/AGENTS.md")"
  rm -rf "$work"
  echo "telar AGENTS.md rows=$telar guild AGENTS.md rows=$guild"
}

case "${1:-}" in
  shape) check_shape ;;
  merges) check_merges ;;
  no-ci | no-merge | second-release) check_mutant "$1" ;;
  app-token | app-secret) check_named_mutant "$1" ;;
  guild-old-release) check_guild_old_release ;;
  agents) check_agents ;;
  guild) check_guild ;;
  *)
    echo "usage: check.sh shape|merges|no-ci|no-merge|second-release|app-token|app-secret|guild|guild-old-release|agents" >&2
    exit 2
    ;;
esac
