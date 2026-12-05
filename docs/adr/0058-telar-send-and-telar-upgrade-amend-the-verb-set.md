# ADR 0058: telar send and telar upgrade amend the verb set

## Status

Accepted. 2026-12-05, the lane-mistakes design (telar outcomes T1 and T2). Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and resolves the sender as [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §3 resolves a seat. §1 is built by T1. T2 adds its section for `telar upgrade` when it lands.

## Context

The engine records a direct message to a role on a case and delivers it to every seat that holds that role, now or when a seat binds (`Engine::send_message`). Only scenarios call it. A person or an outside agent that has something to tell a seat has no verb, so it reaches the seat through a stored runner thread id, and that id breaks when the runner rotates the thread.

## Decision

### 1. `telar send <case> <file>` is a Seat verb

`telar send <case> <file> [--dry-run] [--seat <seat>] [--as <role>]` sits beside `telar answer`.

1. **The file** is `{ "to": <role>, "kind": <message kind>, "payload": { ... } }`, and nothing else. The target is always a role on a case, never a seat or a thread.
2. **The engine decides.** The verb calls `Engine::send_message` and nothing else writes the message. The engine checks the role, the kind and the payload, the send hook gates each delivery, and a role with no seat yet gets the message when a seat binds.
3. **The sender** is the seat that resolves as ADR 0051 §3 says: `TELAR_SEAT`, then the identity a runner declared, then `--seat`. The case must admit that seat. A seat sends as itself, so `--as` beside a seat is refused with `SENDER_CONFLICT`.
4. **With no seat, `--as <role>` names a manual role.** The role must be `manual: true` in the configuration's seating, or the verb refuses with `NOT_A_MANUAL_ROLE`. With no seat and no `--as`, it refuses with `SENDER_REQUIRED`. Both fixes name the manual roles. A role that a runner seats is never sent as from outside. The verb reuses the role's active seat for that case's binding, or binds one with the host's own function (`bind_configured_seat`), which the host's pass also calls.
5. **Output.** `SENT <message> to <role> on <case>`, then `DELIVERED <seat>` for each seat that received it and `WITHHELD <seat>` for each seat the send hook declined, or `PENDING` when none holds the role yet.
6. **`--dry-run`** runs the same checks, binding and send hook, prints `DRY_RUN` in place of `SENT`, and writes nothing to the trail.

## Consequences

- A message reaches whichever seat holds the role, through every rotation of its thread, because the host wakes a seat's current thread for its unread messages.
- No role or script needs a stored thread id to reach a seat. `telar status` keeps showing the holder's thread for diagnosis.
- `telar-core` does not change. The verb names engine code that had no verb.
