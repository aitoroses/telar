# ADR 0039: Decisions live in ADRs and work lives in issues

## Status

Accepted. User, 2026-11-29.

## Decision

A decision has one binding home: an ADR in the repo it governs, citing the User.
Work has an open issue that names its roadmap item. Under `docs/`, ADRs,
schemas, JSON vectors, and [published contracts](../contracts/) are binding. Keep other material only as history or
guidance.

Each ADR records its status. A superseded or amended ADR links to its successor
under `## Superseded` or `## Amended`. The status check runs locally and in CI.
For a successor in another repository, verify the ADR and register its
commit-pinned URL in [the status check](../../scripts/adr-status.awk).
