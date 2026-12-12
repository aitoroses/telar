# ADR 0073. An authorized answer orders cases before slot reentry

## Status

Accepted. Extends ADR 0015 for #599.

## Decision

A case can occupy a slot across several turns. A lease covers execution for one attempt. A returned lease does not end slot occupancy. The protocol determines when a case leaves the slot.

A protocol may declare a string or enum field as its order key. A step may declare the answer field containing a target. Admission requires a direct answer need. The normal seat and answer checks authorize the change. The recorded answer and step suffice to rebuild the order in replay and projection.

The order is installation-wide. A case position takes precedence over its group's position. A group can be ranked before its first case opens. Clearing a case position restores group inheritance. Unranked cases follow ranked cases. Within a position, the existing prior visit, state entry and case id rules apply. Availability, wait checks and capacity still gate admission.

The roster may reserve openings within a slot limit. Total occupancy stays bounded by the limit and unranked occupancy by the difference. A ranked occupant can fill an otherwise idle ordinary opening. Changes to order or adopted limits drain existing excess without evicting an occupant. The adoption fact carries the effective limit and reserve. Numeric limits keep their historical encoding and imply a zero reserve.

An order can carry an absolute UTC deadline in `expiresAtMs`. The first engine input at or after the deadline removes the position and reconsiders slot waiters. The host records a clock advance when otherwise idle. Replay and projection use the batch time. Moving a position replaces its deadline.

The read model exposes slot holders and candidates in admission order. A query may report the position among visible peers. It omits total occupancy and idle reserved openings when the principal cannot see every candidate. A blocked candidate keeps its priority without taking a place ahead of an eligible waiter.

## Consequences

The core has no issue tracker or role vocabulary. A protocol chooses its stable grouping field and who can order work. An installation with no ordering steps keeps its existing behavior. The order lives in the case table and changes through the same reducer as other state transitions.
