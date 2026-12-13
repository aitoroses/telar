# A case closes only when its children have ended

## Status

Amended.

2026-11-27 · build log, design decisions for the engine slice of guild's first protocol.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose these rules for children and bounds:

- **A children need** names a condition, `ended` or a given state, and always states `allowEmpty` explicitly (telar-guild's [ADR 0045](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0045-a-conversation-may-close-with-no-children.md)). Without a protocol named, it covers every child protocol.
- **No case closes with an open child.** The engine refuses every close, live and on replay, while any direct child is open or has entered a final state with effects still pending, whatever the protocols.
- **Cancel cascades.** Cancelling a case cancels its unended descendants, deepest first, and the case itself, in one atomic batch.
- **Bounds are static per case.** When a case opens, each bounded step's limit is resolved from a field of the case's data (`bound.byField`) or else from the bound's maximum, strictly from the pinned spec.
- **A reached bound is a payable debt.** It refuses the step and gives the role named for the limit a debt to answer hold or abort, from every bounded state, including closing with open children. Hold keeps the exhausted step locked, so closing waits for the children; abort cancels the case and its children.

## Amended

[ADR 0041](0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md) adds the linked-bound rule: when `bound-limit-reached` opens a `bound-reached` step for `onLimit`, the engine marks the bound reached instead of raising a `Hold`/`Abort` debt. Unlinked bounds and states where no linked step opens keep the `Hold`/`Abort` debt.

On 2026-12-06 the User (Aitor) ordered a need that reads the parent, so that a child case can end when its parent stops waiting on it (telar outcome c-000295). A child may read its parent's fields; no case writes another. A `parent` need names `parentField`, `op` (`eq` or `ne`) and `childField`. It is met when the case has a parent and both fields are present and compare as the op says. It is never met on a root case. A batch that records data on a case also takes up that case's open children whose steps from their current state hold a parent need, so such a child moves in the same batch as its parent's change. Admission requires `childField` in the child's data, at least one protocol that opens the child, and `parentField` in each such parent's data.

On 2026-12-08 the User (Aitor) ordered a step effect (`cancel-children`, TS helper `cancelChildren({ reason })`) that ends every open child subtree below a case when the case takes a step into a final state (telar outcome c-000710). The invariant that no case closes with an open child still holds: the engine expands `cancel-children` into deepest-first `case-cancelled` (`effect:cancel-children`) and `child-ended` (`Cancelled`) facts before recording `case-closed`, all in one atomic batch, and replay verifies the exact FIFO order and reason. Admission restricts `cancel-children` to steps entering a final state, at most once per step, never combined with `open-child`, and requires `reason` to statically yield a non-empty string. A final step carrying `cancel-children` is payable while open children exist and does not cause open children to suppress `waiting: true` on other debts in the same state; final steps without `cancel-children` continue to refuse open children.

[ADR 0083](0083-a-split-parent-counts-a-cancelled-part-only-through-a-named-closed-replacement.md) lets a `childrenEndedIn` need name a `replacements` field of `{ part, by }` pairs, so a cancelled child counts as ended in a required state when its pair names a `by` case of the need's protocol that is closed in one of those states. Replacements never chain, and without the field a cancelled child still never meets the need.
