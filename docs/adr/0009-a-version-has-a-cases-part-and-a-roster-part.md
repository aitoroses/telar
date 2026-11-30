# A version has a cases part and a roster part

## Status

Accepted.

2026-11-27 · [telar-proto#6](https://github.com/aitoroses/telar-proto/issues/6), amending [telar-proto#18](https://github.com/aitoroses/telar-proto/issues/18).

On 2026-11-27 the User (Aitor) split a version in two parts. The **cases part** (protocols, classes, schemas, effects, extension points) versions cases: every fact carries it, and a case ends on the version it started on ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)). The **roster part** (who holds seats, caps, grants) applies to every case at once.

Adoption re-admits every version that still has open cases against the current world, and is refused if one no longer fits. Migrations still go only from the previous version.

On 2026-11-30 (W71, telar-proto#29 N2) this ADR was amended in place: an installation's live **rules** sit outside both parts. The spec's optional top-level `rules` object, `{}` by default, is data telar does not read ([ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)): the installation types it. Its hash (`rulesHash`, the SHA-256 of its JCS) enters neither `cases_hash` nor `roster_hash`. The trail stores its content once in `rules_artifacts`, and each change is a `rules-adopted` fact that holds the hash, so the trail shows which rules were in force at any time. The current rules are the last `rules-adopted`, and they apply to every case at once, like the roster.

Two ways record `rules-adopted`, and no third:
- the configuration that creates a trail records its rules, with no seat, in the trail's first batch when they are not `{}`;
- `telar adopt`, under the governing class, records them when the configured `rulesHash` differs from the current one. A rules-only change appends `rules-adopted` alone. When the version changes too, `spec-adopted` and `rules-adopted` go in one batch.

Replay re-reads each artifact, re-hashes it, and refuses a `rules-adopted` whose artifact is missing or does not match.

## Why

A change of who sits in a seat, or the revocation of a grant, must reach every open case at once. If it were part of the cases part, cases started earlier would keep the old seat or the old grant until they ended.

Rules are kept apart from the roster because the roster's content is not on the trail, and a seat's brief is built from the trail alone, so it could not show them. A rules edit also does not read as a roster change in every adoption.
