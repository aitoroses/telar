#!/usr/bin/env bash
set -euo pipefail

pending() {
  gh pr list --repo "$GITHUB_REPOSITORY" --state merged --base main --label 'autorelease: pending' --json mergeCommit --jq '.[].mergeCommit.oid'
}
commit="${1:-}"
if [ -z "$commit" ]; then
  commit="$(pending)"
  commit="${commit%%$'\n'*}"
  if [ -z "$commit" ]; then
    echo "release: no merged release is pending; nothing to cut" >>"$GITHUB_STEP_SUMMARY"
    exit 0
  fi
fi
ref="release-cut/$commit"
if ! gh api "repos/$GITHUB_REPOSITORY/git/refs" -f ref="refs/heads/$ref" -f sha="$commit" >/dev/null 2>&1; then
  gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/$ref" >/dev/null
fi
cuts="$(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/heads/release-cut/" --jq '.[].ref')" ||
  echo "release: the release-cut refs could not be listed; a later run deletes the older ones" >>"$GITHUB_STEP_SUMMARY"
while read -r old; do
  sha="${old#refs/heads/release-cut/}"
  if [ -n "$old" ] && [ "$sha" != "$commit" ] &&
    [ "$(gh api "repos/$GITHUB_REPOSITORY/compare/$sha...$commit" --jq .status 2>/dev/null || true)" = ahead ]; then
    gh api -X DELETE "repos/$GITHUB_REPOSITORY/git/$old" >/dev/null 2>&1 ||
      echo "release: $old was not deleted; it is already gone or a later run deletes it" >>"$GITHUB_STEP_SUMMARY"
  fi
done <<<"$cuts"
active="$(gh run list --repo "$GITHUB_REPOSITORY" --workflow release.yml --branch "$ref" --json status --jq '[.[] | select(.status != "completed")] | length')"
if [ "$active" != 0 ]; then
  echo "release: the cut of $commit is already running on $ref" >>"$GITHUB_STEP_SUMMARY"
  exit 0
fi
parent="$(gh api "repos/$GITHUB_REPOSITORY/commits/$commit" --jq '.parents[0].sha')"
ci="$(gh run list --repo "$GITHUB_REPOSITORY" --workflow ci.yml --commit "$parent" --event push --json conclusion --jq '.[0].conclusion // empty')"
if [ "$ci" != success ]; then
  echo "release: ci.yml has not passed on $parent, the first parent of $commit; the next push run or schedule tick dispatches the cut once it does" >>"$GITHUB_STEP_SUMMARY"
  exit 0
fi
if ! grep -qxF "$commit" <<<"$(pending)"; then
  echo "release: $commit is no longer the merge of a pending release PR; nothing is dispatched" >>"$GITHUB_STEP_SUMMARY"
  exit 0
fi
gh workflow run release.yml --repo "$GITHUB_REPOSITORY" --ref "$ref"
echo "release: dispatched the cut of $commit on $ref" >>"$GITHUB_STEP_SUMMARY"
