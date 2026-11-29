# The core validates values through a seam std fills

## Status

Accepted.

2026-11-27 · build log, design decisions for the engine slice of guild's first protocol; [ADR 0012](0012-std-is-user-land-and-that-is-checked.md).

Some answers must be checked beyond their schema. A Brief's recommendation, for example, must name one of its own options. The Brief lives in std, and the core may not depend on std ([ADR 0012](0012-std-is-user-land-and-that-is-checked.md)).

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose a generic value-validator seam in `telar-core`. std's Brief validator registers with it at the runner's boundary, under its own id. The core never imports std or names the Brief. An unregistered validator id is reported as unsupported.

- The Brief lives in `telar-std`, and its validator refuses a Brief with no options, with duplicate option ids, or whose recommendation names an option id that is not among its options.
- "No ack" is written as an extensible shape (`{ kind: "none" }`), so the general ack contract is not frozen before it is designed.
