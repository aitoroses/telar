# ADR 0030: Message delivery is a fact gated by a send hook

## Status

Accepted

## Context

In T5a, `message-recorded` records that a case produced a message for a role, with its rendered text. It does not record whether that message reached any seat, nor does it give an installation a programmable gate over text leaving to seats.

Installations need both:

1. A gate that can allow or withhold rendered text before it reaches a seat (for example, to prevent one project's text from reaching another seat).
2. Durable delivery facts per seat and attempt so later work (read, acknowledgement, deadlines, and redelivery) builds on facts in the trail rather than side-channel state.

## Decision

1. Delivery is recorded in the trail as two facts: `message-delivered` and `message-withheld`, each referencing the `message-recorded` fact id, the target seat id, and an `Attempt(NonZeroU32)` starting at 1. `message-withheld` carries a non-empty reason.
2. In `telar-core::world`, the pure synchronous seam `SendGate` decides `SendVerdict::Allow` or `SendVerdict::Deny { reason }` for a `SendInput` carrying the subject (`Message` or `Draft`), case summary, destination role, seat summary, and rendered text (no raw payload).
3. `MessageDelivery` (the payload of `Fact::MessageDelivered`) is constructible in live execution only from `SendVerdict::Allow` (`pub(crate)`), and on replay only through `StoredEntry::check`.
4. After a batch records a `message-recorded`, the engine evaluates the gate for every active eligible seat of `to_role` in `SeatId` order and stages `message-delivered` or `message-withheld`. When a seat binds later (`seat-bound`), it receives all messages of open cases it has not yet received.
5. Every `Engine` constructor takes the send gate as a required argument. When the spec omits `hooks.send`, the argument is `None`, every eligible seat receives the message, and no `extension-observed` fact is written. A declared extension never runs on a silent default: a spec that declares `hooks.send` with no gate is refused with `SEND_GATE_REQUIRED`, and a gate given for a spec without the hook is refused with `SEND_GATE_UNDECLARED`. When the spec declares `hooks.send`, a plugin filling `hook:<ns>.send` supplies the verdict, and each verdict is recorded first as `extension-observed` (point `hook:<ns>.send`, input digest, verdict) before its delivery fact.
6. Replay runs without any plugin. It checks that every eligible seat receives a delivery fact in order, that each delivery fact follows a matching `extension-observed` when `hooks.send` is declared, and that none appears when `hooks.send` is absent.

## Consequences

- `telar-core` stays pure and synchronous (rule A2); stdio plugins remain in `telar-scenario` and `telar-cli`.
- Dropping or tampering with a delivery fact or hook observation fails replay.
- A trail written before T6a replays as it did. As with T8a's `links_bounds`, the rule is a per-case marker. The T6a engine writes `tracks_delivery: true` on every `case-opened` fact. Only a tracked case queues deliveries, live and on replay, so each message recorded on it must settle every eligible seat's delivery within its batch. A `case-opened` fact without the marker was written before T6a, and its messages leave no pending delivery. Replay refuses an untracked case whose pinned spec declares `hooks.send`. Appending to an older trail keeps its untracked cases untracked, and every case opened after that is tracked. Dropping a delivery fact from a tracked case fails replay, whether or not the trail kept other delivery facts.
- `telar draft`, `telar check`, and `telar answer` reuse the same `SendGate` contract with `SendSubject::Draft`.
