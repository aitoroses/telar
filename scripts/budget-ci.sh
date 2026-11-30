#!/usr/bin/env bash
set -euo pipefail

run_id="${1:?usage: budget-ci <run-id>}"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
budget_file="$repo_root/ci-budget.json"
repo="${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}"

run="$(gh api "repos/$repo/actions/runs/$run_id")"
jobs="$(gh api --paginate "repos/$repo/actions/runs/$run_id/jobs?per_page=100" --jq '.jobs[]' |
  jq -s '[.[] | select(.name != "budget" and .conclusion != "skipped")]')"

running="$(jq '[.[] | select(.status != "completed")] | length' <<<"$jobs")"
if [ "$running" -ne 0 ]; then
  echo "budget-ci: run $run_id has $running jobs still running; read it when they finish" >&2
  exit 2
fi

wall="$(jq '(map(.completed_at | fromdate) | max) - (map(.started_at | fromdate) | min)' <<<"$jobs")"
runner="$(jq 'map((.completed_at | fromdate) - (.started_at | fromdate)) | add' <<<"$jobs")"
slowest="$(jq -r '
  def d: (.completed_at | fromdate) - (.started_at | fromdate);
  max_by(d) as $job
  | ($job.steps | map(select(.started_at != null and .completed_at != null)) | max_by(d)) as $step
  | "slowest job: \($job.name) \($job | d) s; its slowest step: \($step.name) \($step | d) s"' <<<"$jobs")"
ran() { jq --arg name "$1" '[.[].steps[]? | select(.name == $name and .conclusion == "success")] | length' <<<"$jobs"; }

event="$(jq -r .event <<<"$run")"
echo "budget-ci: run $run_id ($event, $(jq -r .head_sha <<<"$run" | cut -c1-7)): wall_s=$wall runner_s=$runner"
echo "budget-ci: $slowest"

if [ "$(jq '[.[].run_attempt] | unique | length' <<<"$jobs")" -gt 1 ]; then
  echo "budget-ci: rerun: its jobs come from more than one attempt, so wall_s spans both; recorded, not gated"
  exit 0
fi
if [ "$(ran "cold cache")" -gt 0 ]; then
  echo "budget-ci: cold run (a cache missed); recorded, not gated"
  exit 0
fi
if [ "$(ran "docs only")" -gt 0 ]; then
  echo "budget-ci: skipped: docs only"
  exit 0
fi

read -r wall_limit runner_limit < <(jq -r '[.budget.wall_s, .budget.runner_s] | map(. * (1 + $tol) | floor) | @tsv' \
  --argjson tol "$(jq .tolerance "$budget_file")" "$budget_file")
echo "budget-ci: warm; limits wall_s=$wall_limit runner_s=$runner_limit (ci-budget.json budget x (1 + tolerance))"

if [ "$event" != pull_request ]; then
  echo "budget-ci: not gated: only pull_request runs are gated"
  exit 0
fi

failed=0
if [ "$wall" -gt "$wall_limit" ] || [ "$runner" -gt "$runner_limit" ]; then
  echo "budget-ci: over budget: wall_s $wall of $wall_limit, runner_s $runner of $runner_limit" >&2
  echo "budget-ci: fix: speed up the $slowest; or raise budget in ci-budget.json in this PR and give the reason on a line starting 'CI budget:' under '## Tradeoffs' in the PR body" >&2
  failed=1
fi

pr="$(gh api "repos/$repo/commits/$(jq -r .head_sha <<<"$run")/pulls" --jq '.[0].number // empty')"
if [ -z "$pr" ]; then
  echo "budget-ci: run $run_id names no pull request; the raise rule is not checked" >&2
else
  pull="$(gh api "repos/$repo/pulls/$pr")"
  base="$(gh api -H 'Accept: application/vnd.github.raw' "repos/$repo/contents/ci-budget.json?ref=$(jq -r .base.sha <<<"$pull")" 2>/dev/null)" || base=""
  if [ -n "$base" ] && jq -e --argjson base "$base" \
    '.budget.wall_s > $base.budget.wall_s or .budget.runner_s > $base.budget.runner_s or .tolerance > $base.tolerance or .target != $base.target' "$budget_file" >/dev/null; then
    if jq -r '.body // ""' <<<"$pull" | tr -d '\r' |
      awk '/^## / { in_tradeoffs = ($0 ~ /^## Tradeoffs[[:space:]]*$/) } in_tradeoffs && /^CI budget: *[^[:space:]]/ { found = 1 } END { exit !found }'; then
      echo "budget-ci: ci-budget.json raised against the base, reason given under ## Tradeoffs"
    else
      echo "budget-ci: ci-budget.json raised against the base (budget, tolerance or target) with no reason: add a line starting 'CI budget:' under '## Tradeoffs' in the body of #$pr" >&2
      echo "budget-ci: editing the body starts no run; re-run the budget job after adding the line" >&2
      failed=1
    fi
  fi
fi
exit "$failed"
