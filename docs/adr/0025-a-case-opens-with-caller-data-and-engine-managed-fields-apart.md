# A case opens with caller data and engine-managed fields apart

## Status

Accepted.

Code does not hold this yet: [telar#135](https://github.com/aitoroses/telar/issues/135).
Replay appears to reject an external opening that omits a managed field with a default.

2026-11-27 · build log, a design decision for the engine slice of guild's first protocol (the reviewer's finding F2).

A cold read found that data supplied when a case opens could seed an unauthorized decision, such as a forged approval or a pending decision, with no authorization.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose that each protocol declares two sets of fields: `openData`, which a caller may set when opening a case, and `engineManagedFields` (such as decisions, governing decisions, the pending operation, its class and the escalation question), which only engine effects set. Each engine-managed field may have a default and says whether a checked parent effect may set it.

- **A standalone open** validates the caller's data against `openData`, refuses any engine-managed key with no fact written, and initializes engine-managed fields to their defaults.
- **A child opened by a checked parent effect** takes its data only from the parent step's declared effect, and may set only the engine-managed fields that allow it. A conversation's order thus passes its authorized governing decisions to the child outcome, while decisions and pending operations can never be seeded, even this way.
- The opening fact records its origin, external or child effect. On replay, an external opening may carry each engine-managed field only at its declared default, or omit it; a child opening must sit in the same causal batch as a justified step of its parent whose declared effect gives exactly the recorded data.
