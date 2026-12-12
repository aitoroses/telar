# ADR 0077. Review inactive turns before suspending work

## Status

Accepted. Extends ADRs 0073 and 0076 for #599.

## Decision

An installation can declare `rules.turnReview` for one protocol, state and role. It identifies a suspension answer by its `_tag`. Positive `warnAfterMs` and a later `reviewAfterMs` measure the interval since the later of turn start and case state entry. A heartbeat proves liveness. It does not reset that interval. An explicit question or a waiting case stays outside the review.

The CLI reports inactivity in status. Only a protocol-authorized answer can suspend work. Before recording it, the CLI takes the instance host lock and holds it through commit. It requires a matching seat, an old enough turn, a prior lease attempt and a settled launch with no process group or outstanding lease. An uncertain launch or a running host prevents suspension. The operator can pause supervision and wait for confirmed exit. No timer stops a process.

The protocol chooses the suspended state outside its slot and sends resumed work back through slot admission. The case and seat remain open. No step deletes the workspace.

## Consequences

The signal measures recorded progress. A quiet process may be doing useful work, so the warning requests review. A host that cannot establish exit must reconcile the turn before the opening can be reused. This conservative guard requires a break in host supervision for suspension.
