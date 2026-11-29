# T6a follow-up: the send hook sees a message's origin (`telar`)

## Ticket

**A send hook can refuse a message by where it came from.**

telar-guild T6.4 needs every Brief to pass a clarity check before it reaches the User (guild ADR 0029, Story 42). A `brief-clear` step emits the checked Brief. But any seat eligible on a case can also send a direct `ask-brief` to `user`, and the send hook cannot tell the two apart. Its args carry the kind, case, target role, seat and rendered text, not the origin. The trail already records the origin on `message-recorded` (`MessageOrigin::StepEffect { step }` or `DirectSeat { from_seat }`). This change passes it to the hook.

Policy stays in the installation ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)). The hook stays the one gate over delivery ([ADR 0030](../adr/0030-message-delivery-is-a-fact-gated-by-a-send-hook.md)). No spec key, role rule or new refusal code is added.

Acceptance criteria:

- [ ] For a message on a case opened by this engine, the hook args carry `subject.origin`, at the first attempt, at late-bind catch-up and at every T9a redelivery.
- [ ] Replay without a plugin accepts a trail whose hook denied a direct send, and refuses one whose observation digest omits the origin, on both replay paths: per-fact and T9a re-staging.
- [ ] A trail written before this change replays unchanged, including one where T9a re-staging opens a case. Appending to it keeps its open cases on the old args.
- [ ] Draft args and draft vectors do not change.

## 1. Wire change

`subject` of `_tag: "Message"` gains `origin`. Draft subjects do not change.

```jsonc
"subject": {
  "_tag": "Message", "message": "f-000012", "messageKind": "ask-brief",
  "origin": { "_tag": "Step", "step": "brief-clear" }
  // or:  { "_tag": "Seat", "seat": "s-000002", "role": "lead" }
}
```

- `Step.step` is the step whose `emit-message` effect recorded the message. The step's case is `case.id`, because an `emit-message` effect always records on the case that took the step (`PendingEffect::owner_case_id`). A direct send that also takes a step stays `Seat`. Its effect messages are separate `Step` records.
- `Seat.seat` and `Seat.role` are the fact's `from_seat` and `from_role`, as replay verifies them for a direct message (`verify_direct_message_recorded`). The role lets a policy refuse by sender role without its own seat table.
- `origin` is absent only for a message on a case opened before this change (section 3). A hook that enforces an origin rule must treat an absent origin as unknown.
- `Step` proves that a spec step emitted the message. It does not prove clarity. guild's policy matches the approved protocol and step, not the tag alone.

In `telar-core::world`, `SendSubject::Message` gains `origin: Option<SendOrigin>`, with `enum SendOrigin { Step { step: StepName }, Seat { seat: SeatId, role: RoleName } }`. `SendInput::to_hook_args` stays the one encoder. `RecordedMessage` stores the origin from its `message-recorded` fact. `build_message_send_input` takes the origin from that message and the args rule from the message's case. It never reads them from the batch that delivers, from the recipient, or from the sender seat's current state.

The delivery rule becomes `DeliveryRule::{PreT6a, Tracked(HookArgs)}` with `enum HookArgs { NoOrigin, WithOrigin }`. The existing `== DeliveryRule::Tracked` predicates in `delivery.rs` stop compiling, so each one is rewritten to `matches!(rule, Tracked(_))`. The builder reads `HookArgs` and nothing else.

Vectors (`docs/design/examples/std-send-hook-vectors.json`): `message-allow` gains a `Step` origin, `message-deny` gains a `Seat` origin, and two vectors are added. `message-direct-deny` denies a `Seat`-origin `ask-brief` to `user`. `message-pre-origin` has no `origin` and documents the old shape. The two draft vectors and the six malformed verdicts stay byte-equal.

## 2. Live and replay

Live: the origin comes from the `message-recorded` fact staged in the same batch, so the hook sees exactly what the trail records. Every delivery attempt of one message builds the same origin. That covers the first attempt, seat-bound catch-up and T9a redeliveries, which change the attempt and not the origin.

Replay: no plugin runs (ADR 0030, item 6). One operation in `delivery.rs` decides whether a recorded hook observation is accepted:

```rust
fn checked_hook_verdict(spec: &CasesSpec, obs: &ExtensionObservation, input: &SendInput)
    -> Result<SendVerdict, ReplayError>
// point == spec.hooks().send, obs.input_digest == digest(input.to_hook_args()),
// verdict = SendVerdict::from_wire_value(..)
```

Both replay drivers call it, and neither checks a point, digest or verdict on its own. In the per-fact path, `apply_hook_observed` only holds the raw observation and refuses a second unconsumed one. `verify_hook_match` builds the input, calls `checked_hook_verdict`, and compares the verdict with the delivery fact. In T9a's lockstep `RecordedSendGate`, `decide(input)` takes the observation at the cursor, calls `checked_hook_verdict`, and returns the verdict to the stager. Cursor handling stays with each driver, and so does fact comparison. Editing a fact's origin changes the digest, so replay fails on either path. The origin is derived, not stored a second time.

## 3. Compatibility

This follows T8a's per-case rule pattern (`links_bounds`, `tracks_delivery`). This engine writes `send_origin: true` on every `case-opened` fact, beside `tracks_delivery: true`. The marker is parsed in the existing `StoredEntry::check` to `parse_case_opened` path, with the same true-when-present rule. `open_rules` maps the markers to a rule, and it keeps ADR 0030's refusal of an untracked case whose spec declares `hooks.send`:

| `tracks_delivery` | `send_origin` | Rule | Message args |
|---|---|---|---|
| absent | absent | `PreT6a` | no delivery |
| true | absent | `Tracked(NoOrigin)` | no `origin` |
| true | true | `Tracked(WithOrigin)` | with `origin` |
| absent | true | refused, `InvalidDelivery` | none |

The pinned spec artifact does not choose the args. It is checked under its existing `casesHash`, and one artifact can back old and new cases. The checked `case-opened` fact chooses the rule.

T9a re-staging opens cases on replay: miss opens, plus host and child opens in a batch with a due-miss prefix. A re-staged open takes its markers from its recorded `case-opened` fact. The stager reads that fact in lockstep, the same way it adopts the recorded `case_id`, and passes the markers through `open_rules` before it stages any effect of that case. Same-batch emissions then build the historical args. A live open always writes the current markers. Fact-for-fact comparison still covers every other field.

An older trail keeps its rule per case. Appending to it leaves its open cases on `Tracked(NoOrigin)`. Every case opened after that, including miss-opened cases and child cases, is `Tracked(WithOrigin)`. guild's pin bump does not retrofit origins onto historical trails.

## 4. Named tests

- `telar-scenario/tests/t6a_send_hook.rs::send_hook_vectors_match_engine_encoding_and_verdict_codec`: extended to cover all six vectors, four of them with an origin key or its documented absence.
- `telar-core/tests/t6a_delivery.rs` adds the following tests. Each one drives the public engine with a capturing hook and asserts the exact args the hook saw and the delivery facts:
  - `hook_sees_step_origin_for_emitted_message`
  - `hook_sees_sending_seat_for_direct_message`
  - `hook_denying_direct_sends_withholds_and_replays`: the guild F2 shape. The hook allows the step-emitted `ask-brief` to `user` and withholds the direct one. Replay without a plugin is ok.
  - `late_bound_seat_gets_original_origins`: a step and a `lead` seat each record an `ask-brief` to `user` before any `user` seat binds. Binding the `user` seat gives the hook args with `Step` and `Seat { role: "lead" }`. The test asserts `message-delivered` for the step message and `message-withheld` for the direct one, then replays the bind batch without a plugin.
  - `pre_origin_trail_replays_and_appends_on_old_args`: uses `tests/fixtures/t6a-pre-origin-delivery-trail.json`, written by `86caaaa`.
  - `send_origin_without_tracks_delivery_is_refused`
  - `observation_digest_without_origin_fails_replay`: runs on an ordinary send batch and on a batch with a due miss.
- `telar-core/tests/t9a_*.rs` adds `pre_origin_restaged_open_replays_on_historical_rule`. Its fixture, `tests/fixtures/t9a-pre-origin-miss-open-trail.json`, is written by the T9a merge head before this change. A due miss opens a case whose entry step emits a hooked message in the same batch. The test replays the fixture through `replay_from_store_with` and through `Engine::open_existing`, then appends a new open that carries `send_origin`.
- `core-formal`: the `explore.rs` gate denies on `Seat` origin, so the BFS walks both origins. A new independent mutant, `e8b-catch-up-drops-origin.patch`, builds args without `origin` only for seat-bound catch-up. It must fail E1 or `late_bound_seat_gets_original_origins`.

## 5. Size and order

This is one vertical PR, about 550 changed lines: core about 150, tests and fixtures about 320, vectors, ADR and docs about 80. Its ADR is "a send hook sees where a message came from", at the next free number. It builds after T9a merges, and covers redelivery, miss opens and `RecordedSendGate` in one PR. guild T6.4 merges with F2 recorded open until then.

guild's follow-up comes at the pin bump, as its own PR:

- `send-hook-wire.ts` keeps its strict decoder (`onExcessProperty: "error"`) and gains an optional tagged `origin` on `Message` only. A guild plugin built against older args rejects the new ones, so the pin bump is the coordination point.
- The published vectors run through `decodeSendHookArgsWire`, including the absent origin, both tags and the unchanged drafts.
- The hook withholds a Brief kind to `user` unless the origin is the clarity-approved step of the approved protocol.
- Story 39 gains a direct `ask-brief` to `$user` that expects `message-withheld`. The send still records with `ok: true`, because the hook gates delivery and does not refuse the send.
- guild declares `hooks.send` in every installation that installs `ask-brief`, because without a hook every eligible seat receives the message.
