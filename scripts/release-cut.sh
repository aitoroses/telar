#!/usr/bin/env bash
set -euo pipefail

commit="${1:-}"
if [ -z "$commit" ]; then
  commit="$(gh pr list --repo "$GITHUB_REPOSITORY" --state merged --base main --label 'autorelease: pending' --json mergeCommit --jq '.[0].mergeCommit.oid // empty')"
  if [ -z "$commit" ]; then
    echo "release: no merged release is pending; nothing to cut" >>"$GITHUB_STEP_SUMMARY"
    exit 0
  fi
fi
ref="release-cut/$commit"
if gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/$ref" >/dev/null 2>&1; then
  active="$(gh run list --repo "$GITHUB_REPOSITORY" --workflow release.yml --branch "$ref" --json status --jq '[.[] | select(.status != "completed")] | length')"
  if [ "$active" != 0 ]; then
    echo "release: the cut of $commit is already running on $ref" >>"$GITHUB_STEP_SUMMARY"
    exit 0
  fi
else
  gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/heads/release-cut/" --jq '.[].ref' | while read -r old; do
    gh api -X DELETE "repos/$GITHUB_REPOSITORY/git/$old"
  done
  gh api "repos/$GITHUB_REPOSITORY/git/refs" -f ref="refs/heads/$ref" -f sha="$commit" >/dev/null
fi
parent="$(gh api "repos/$GITHUB_REPOSITORY/commits/$commit" --jq '.parents[0].sha')"
ci="$(gh run list --repo "$GITHUB_REPOSITORY" --workflow ci.yml --commit "$parent" --event push --json conclusion --jq '.[0].conclusion // empty')"
if [ "$ci" != success ]; then
  echo "release: ci.yml has not passed on $parent, the first parent of $commit; the next push run or schedule tick dispatches the cut once it does" >>"$GITHUB_STEP_SUMMARY"
  exit 0
fi
gh workflow run release.yml --repo "$GITHUB_REPOSITORY" --ref "$ref"
echo "release: dispatched the cut of $commit on $ref" >>"$GITHUB_STEP_SUMMARY"
