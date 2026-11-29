# ADR 0033: A blind view admits only a seat bound to that case

## Status

Accepted. Refines what `blind` means in [ADR 0014](0014-a-seats-view-is-declared-by-the-installation.md).

## Context

A blind view is anchored on one case: the seat sees that case and its parent. Before this change a seat bound to `all` or to a scope could still answer, owe debts, send and receive messages on a case whose view for its role is `blind`. `ValidatedSeatBinding::new` already refused an `all` binding for a role whose default view is not `all`, but it read only the role default, so a protocol's `roleViews` override to `blind` slipped past it, and a `scope` binding was never checked. telar-guild's readings need an `all`-bound architect that cannot answer a reading it was not seated for.

## Decision

1. On a case whose view policy for a seat's role is `blind`, only a seat with a `case` binding to that case is eligible. The policy is the protocol's `roleViews` entry for the role, else the role's default, read from the case's pinned spec.
2. One predicate, `seat_eligible_for_case`, decides eligibility for answers, authorizations, receipts, debts, direct sends, delivery queueing and seat-bound catch-up. `compute_seat_view` takes its anchors from the same rule, so a seat anchors exactly the cases it is eligible for.
3. The rule is a per-case marker, as `send_origin` is. This engine writes `blind_case_bound: true` on every `case-opened` fact. At open, the reducer records which roles the case's pinned spec makes blind; a case without the marker records none. A re-staged open takes the marker from its recorded `case-opened` fact.
4. No spec key is added, so pinned spec artifacts and their hashes do not change.

## Consequences

- An `all`-bound seat still sees a blind case through an anchor whose policy is `all`, such as its parent. To hide it there too, the installation sets the parent protocol's view for that role.
- A scope-bound seat of a role whose default view is `blind` anchors nothing, so it sees nothing, owes nothing and receives nothing.
- A trail written before this change replays unchanged, answers from `all` or scope seats on blind cases included. Appending to it keeps its open cases on the old eligibility, and every case opened after that carries the marker.
- One identity holding both an `all` seat and a `case` seat is a seating question for the installation; the engine does not see identities.
