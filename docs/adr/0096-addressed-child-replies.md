# A case seat can receive one result from a child

## Status

Accepted. 2026-12-24. Extends [role briefs](../reference/spec-types.md#roleprotocolbriefinput)
under [ADR 0033](0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md).

## Context

A reader asks for clarification. The case waits for a child to finish and then
returns the work to the reader. A blind reader can see that work has resumed
but cannot open the child to learn what the owner decided. Widening the view
would expose unrelated questions. Copying an answer into the parent could
share it with other readers.

## Decision

The installation can declare a single reply field in a role's brief for one
protocol. The opening step records the requesting seat and the identity of
the request. The engine derives the reply from the same snapshots it uses
for the active seat's brief. A missing or ambiguous match yields no reply.
The installation decides what belongs in the shared field. It must keep
private deliberation in separate fields.

The existing state obligation brings the reader back. There is no new message,
wake, acknowledgment or trail entry. Reading a reply grants no access to the
child case. Old briefs and historical requests without a recipient keep their
previous behavior.
