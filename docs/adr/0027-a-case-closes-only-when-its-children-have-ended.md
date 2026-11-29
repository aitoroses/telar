# A case closes only when its children have ended

## Status

Accepted.

2026-11-27 · build log, design decisions for the engine slice of guild's first protocol.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose these rules for children and bounds:

- **A children need** names a condition, `ended` or a given state, and always states `allowEmpty` explicitly (telar-guild's [ADR 0045](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0045-a-conversation-may-close-with-no-children.md)). Without a protocol named, it covers every child protocol.
- **No case closes with an open child.** The engine refuses every close, live and on replay, while any direct child is open or has entered a final state with effects still pending, whatever the protocols.
- **Cancel cascades.** Cancelling a case cancels its unended descendants, deepest first, and the case itself, in one atomic batch.
- **Bounds are static per case.** When a case opens, each bounded step's limit is resolved from a field of the case's data (`bound.byField`) or else from the bound's maximum, strictly from the pinned spec.
- **A reached bound is a payable debt.** It refuses the step and gives the role named for the limit a debt to answer hold or abort, from every bounded state, including closing with open children. Hold keeps the exhausted step locked, so closing waits for the children; abort cancels the case and its children.
