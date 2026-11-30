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

check_jobs() {
  local file="$1" name="$2" job timeout
  while IFS=$'\t' read -r job timeout; do
    if ! [[ "$timeout" =~ ^[0-9]+$ ]] || [ "$timeout" -gt 10 ]; then
      fail "$name" "job $job: set timeout-minutes to at most 10 (now: $timeout)"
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

for file in "$dir"/*.yml "$dir"/*.yaml; do
  [ -e "$file" ] || continue
  name="${file#"$repo_root"/}"
  check_triggers "$file" "$name"
  check_jobs "$file" "$name"
  check_docs_skip "$file" "$name"
done

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "ci-lint: $(find "$dir" -maxdepth 1 -name '*.y*ml' | wc -l | tr -d ' ') workflows hold the CI shape"
