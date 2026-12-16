# ADR 0092: A conversation shows a held seat as held activity

## Status

Accepted. 2026-12-14, outcome c-000713 for [#544](https://github.com/aitoroses/telar/issues/544) (design f-033138, accepted by the lead in f-033154). Amends section 4 of [ADR 0087](0087-native-conversation-surface-contract.md) (the `activity` frame). The capability stays inactive.

## Context

[ADR 0087](0087-native-conversation-surface-contract.md) section 4 lets an `activity` frame say `idle`, or `running` with an `attemptId` that an `interrupt` can name. A seat can also be busy without a turn the client could interrupt: a terminal attach holds it, and while the hold lasts no submit can run. Showing that seat as `idle` invites input that cannot start. Showing it as `running` hands the client an `attemptId` for a turn that does not exist, and inventing a message to explain it puts text in the history that no one wrote.

## Decision

1. **`activity` gains `held`.** Host to client, `activity` is `idle`, `running` with `attemptId`, or `held` with no other field. `held` means the seat's checked hold is claimed and no turn of the pool is running for it. It carries no `attemptId`, so nothing can interrupt it.
2. **The host derives activity from its own state.** `running` comes only from a turn the host's pool is running for the seat, with an opaque `attemptId` that stays the same until that turn completes and is never reused. `held` comes only from the seat's checked hold. A claimed hold blocks input at once; a turn already running stays `running` until it drains, and then the seat shows `held` until the hold is released. Activity is never a message, and it travels independently of message order.
3. **`telar.conversation/1` stays one strict contract.** `held` is added to the one decoder. A decoder that predates this ADR refuses a `held` frame as `INVALID_FRAME`; the capability stays inactive until compatible clients ship, so no deployed client meets one.

## Consequences

- A client shows a held seat as busy and keeps its composer disabled, with nothing to interrupt.
- The decoder, the `ConversationFrame` type, its fixtures and the reference in [runners.md](../reference/runners.md#conversation-surfaces) carry the third case.
- The SDK's runtime projection for Claude ships beside this ADR, so a runtime now implements `history`. The surface stays unreachable until the part that activates it.
