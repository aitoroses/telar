# ADR 0032: A send hook sees where a message came from

## Status

Accepted

## Context

An installation can require that a kind of message reach a role only through one step. telar-guild needs every Brief to pass a clarity step before it reaches the User. A step emits the checked Brief, but any eligible seat can also send the same kind directly, and the send hook of [ADR 0030](0030-message-delivery-is-a-fact-gated-by-a-send-hook.md) cannot tell the two apart. The trail already records where each message came from on `message-recorded`.

## Decision

1. The hook args of a message carry `subject.origin`: `{ "_tag": "Step", "step" }` for a message a step's `emit-message` effect recorded, or `{ "_tag": "Seat", "seat", "role" }` for a direct send, with the sender's seat and role. Draft args do not change.
2. The origin comes from the message's `message-recorded` fact, and the args rule from the message's case. Every delivery attempt of one message builds the same origin: the first attempt, seat-bound catch-up and every redelivery.
3. Policy stays in the installation. The engine adds no spec key, role rule or refusal code. `Step` proves that a spec step emitted the message, not that the message is clear.
4. One operation, `checked_hook_verdict`, decides whether replay accepts a recorded hook observation: the point is the spec's `hooks.send`, the input digest matches the args replay builds, and the verdict parses. Both replay paths call it, per-fact replay and T9a re-staging.
5. The args rule is a per-case marker, as `tracks_delivery` is. This engine writes `send_origin: true` on every `case-opened` fact, but only once both rules the marker selects take effect: these args and the withheld receipt. Until then new opens stay unmarked, so no trail is read under rules its writer did not run. A tracked case without the marker builds args without `origin`. Replay refuses `send_origin` without `tracks_delivery`. A re-staged open takes its marker from its recorded `case-opened` fact, before it stages any effect of that case.

## Consequences

- Editing a message's origin, or recording a digest of args without it, fails replay on both paths.
- A trail written before this change replays unchanged. Appending to it keeps its open cases on args without `origin`, and every case opened after that carries it. A hook that enforces an origin rule must treat an absent origin as unknown.
- A plugin that decodes the args strictly rejects the new field, so a plugin built against the old args needs updating when it moves to this engine.
