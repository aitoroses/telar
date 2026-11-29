# Authority comes from the seat, never from the payload

## Status

Accepted.

2026-11-27 · build log, design decisions for the engine slice of guild's first protocol.

An installation such as guild lets one seat decide in the User's name when the User is away, except for some classes. If an answer could carry a field saying under whose authority it is given, any seat could claim any authority.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose that authorization is derived only from the seat that answers: its role, the roles a class authorizes, and the roles delegated to decide when the User is away. An answer's payload carries no authority flag at all.

- **The class comes from the spec.** A step's class is either fixed on a typed operation, or pinned on the case by the protocol step that created the pending decision. The pending operation has a closed, admitted shape. Its class goes in a separate engine-managed case field, `pendingDecisionClass`, set to a literal the installation derives from the admitted operation, and the decision is resolved explicitly by approve or reject. An escalation question is a typed scalar, with its `notes` starting empty (`notes: []`). Neither the asker nor the answerer chooses a class in prose.
- **One eligibility predicate.** Whether a seat may act on a case is one function, shared by the debts a seat sees and by the admission of its answers and messages, for every kind of seat binding (one case, a scope, or all cases).
- **One answer shape per state and role.** Where a role has outgoing answer steps from a state, those steps share one declared shape, a struct or a union with disjoint variants. The debts a seat is shown and the answers it may pay are the same model, so paying any variant discharges that debt.
- **A fixed refusal order.** An answer is refused in this order: unknown or closed case; unknown or closed seat; seat not eligible; invalid answer shape (schema, variant or value validator); wrong role; bound reached; unauthorized class; open children or an unmet need.
- **Answer and authorization evidence is tied to its causal batch** on replay ([ADR 0024](0024-replay-and-live-share-one-evidence-reducer.md)).

How a case's opening data is kept from seeding a decision is [ADR 0025](0025-a-case-opens-with-caller-data-and-engine-managed-fields-apart.md).
