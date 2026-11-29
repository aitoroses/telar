# A version has a cases part and a roster part

## Status

Accepted.

2026-11-27 · [telar-proto#6](https://github.com/aitoroses/telar-proto/issues/6), amending [telar-proto#18](https://github.com/aitoroses/telar-proto/issues/18).

On 2026-11-27 the User (Aitor) split a version in two parts. The **cases part** (protocols, classes, schemas, effects, extension points) versions cases: every fact carries it, and a case ends on the version it started on ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)). The **roster part** (who holds seats, caps, grants) applies to every case at once.

Adoption re-admits every version that still has open cases against the current world, and is refused if one no longer fits. Migrations still go only from the previous version.

## Why

A change of who sits in a seat, or the revocation of a grant, must reach every open case at once. If it were part of the cases part, cases started earlier would keep the old seat or the old grant until they ended.
