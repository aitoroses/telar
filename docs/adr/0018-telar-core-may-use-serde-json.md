# telar-core may use serde_json

## Status

Accepted.

2026-11-27 · build log, a design decision for the first engine slice.

`telar-core` keeps its dependencies to a short allowed list (rules A2 and A4, [ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)). The spec, scenarios and facts are JSON.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, allowed `serde_json` in `telar-core`. It is pure data with no I/O, so it does not break the core's purity, and the alternative, a JSON model of the core's own beside serde's, would be a second definition of the same values.
