export const twoPullHead = "abc1234";
export const releaseMerge = "6e1ea5e" + "1".repeat(33);
export const mainMerge = "3a1f000" + "0".repeat(33);

const pull = (number: number, baseRef: string, mergedAt: string, mergeCommitSha: string) => ({
  number,
  state: "closed",
  head: { sha: "abc1234deadbeef" },
  base: { ref: baseRef },
  html_url: `https://github.com/acme/api/pull/${String(number)}`,
  merged_at: mergedAt,
  merge_commit_sha: mergeCommitSha,
});

export const releasePull = pull(10, "release/1", "2026-12-02T10:00:00Z", releaseMerge);
export const mainPull = pull(11, "main", "2026-12-01T10:00:00Z", mainMerge);
export const twoPulls = [releasePull, mainPull] as const;
