# ADR 0039: Decisions live in ADRs and work lives in issues

## Amended

[guild ADR 0115](https://github.com/aitoroses/telar-guild/blob/c573fdb88adde9e13e7a375fd87591072fe376a1/docs/adr/0115-work-arrives-as-a-spec-issue-and-outcomes-are-its-tickets.md) moves open work out of issues: a spec issue is the input and outcomes in the installation's trail are the tickets. An ADR stays the single source for each decision.

## Status

Amended. User, 2026-11-29; amended 2026-12-11.

## Decision

A decision has one binding home: an ADR in the repo it governs, citing the User.
Work has an open issue that names its roadmap item. Under `docs/`, ADRs,
schemas, JSON vectors, and [published contracts](../contracts/) are binding. Keep other material only as history or
guidance.

Each ADR records its status. A superseded or amended ADR links to its successor
under `## Superseded` or `## Amended`. The status check runs locally and in CI.
For a successor in another repository, verify the ADR and register its
commit-pinned URL in [the status check](../../scripts/adr-status.awk).
