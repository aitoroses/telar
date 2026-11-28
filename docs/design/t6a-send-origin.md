# T6a follow-up: the send hook sees a message's origin (`telar`)

## Ticket

**A send hook can refuse a message by where it came from.**

telar-guild T6.4 needs every Brief to pass a clarity check before it reaches the User (guild ADR 0029, Story 42). A `brief-clear` step emits the checked Brief. But any seat eligible on a case can also send a direct `ask-brief` to `user`, and the send hook cannot tell the two apart. Its args carry the kind, case, target role, seat and rendered text, not the origin. The trail already records the origin on `message-recorded` (`MessageOrigin::StepEffect { step }` or `DirectSeat { from_seat }`). This change passes it to the hook.

Policy stays in the installation ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)). The hook stays the one gate over delivery ([ADR 0030](../adr/0030-message-delivery-is-a-fact-gated-by-a-send-hook.md)). No spec key, role rule or new refusal code is added.

Acceptance criteria:

- [ ] For a message on a case opened by this engine, the hook args carry `subject.origin`.
- [ ] Replay without a plugin accepts a trail whose hook denied a direct send, and refuses one whose observation digest omits the origin.
- [ ] A trail written by `86caaaa` replays unchanged, and appending to it keeps its open cases on the old args.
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

- `Step.step` is the step whose `emit-message` effect recorded the message. The step's case is `case.id`, because an `emit-message` effect always records on the case that took the step (`PendingEffect::owner_case_id`).
- `Seat.seat` and `Seat.role` are the fact's `from_seat` and `from_role`. The role lets a policy refuse by sender role without its own seat table.
- `origin` is absent only for a message on a case opened before this change (section 3). A hook that enforces an origin rule must treat an absent origin as unknown. guild denies a Brief to `user` when the origin is not `Step`.

In `telar-core::world`: `SendSubject::Message` gains `origin: Option<SendOrigin>`, with `enum SendOrigin { Step { step: StepName }, Seat { seat: SeatId, role: RoleName } }`. `RecordedMessage` stores the origin from the fact. `build_message_send_input` fills it when the case's delivery rule is `TrackedWithOrigin`, and leaves it `None` for `Tracked`. The case's rule decides which args are built, so the builder cannot add `origin` to a pre-origin case or drop it from a new case.

Vectors (`docs/design/examples/std-send-hook-vectors.json`): `message-allow` gains a `Step` origin, `message-deny` gains a `Seat` origin, and two vectors are added. `message-direct-deny` denies a `Seat`-origin `ask-brief` to `user`. `message-pre-origin` has no `origin` and documents the old shape. The two draft vectors and the six malformed verdicts stay byte-equal.

## 2. Live and replay

Live: the origin comes from the `message-recorded` fact staged in the same batch, so the hook sees exactly what the trail records. Every delivery attempt of one message, including seat-bound catch-up and T9a redeliveries, builds the same origin.

Replay: no plugin runs (ADR 0030, item 6). Replay rebuilds the args from the replayed `message-recorded` fact, digests them, and compares with the recorded `extension-observed` digest, as `verify_hook_match` does today. Under T9a's lockstep `RecordedSendGate`, the stager builds the same args. Either way, the recorded verdict is replayed against args that include the origin. Editing a fact's origin changes the digest, so replay fails. The origin is derived, not stored a second time.

## 3. Compatibility

This follows T8a's per-case rule pattern (`links_bounds`, `tracks_delivery`). This engine writes `send_origin: true` on every `case-opened` fact, beside `tracks_delivery: true`. `open_rules` maps the markers to `DeliveryRule`:

| `tracks_delivery` | `send_origin` | Rule | Message args |
|---|---|---|---|
| absent | absent | `PreT6a` | no delivery |
| true | absent | `Tracked` (T6a) | no `origin` |
| true | true | `TrackedWithOrigin` | with `origin` |
| absent | true | refused, `InvalidDelivery` | none |

Pinned spec artifacts do not change, because no spec key is added and `casesHash` is unchanged. An older trail keeps its rule per case. Appending to it leaves its open cases on `Tracked`. Every case opened after that, including T9a miss-opened cases and child cases, is `TrackedWithOrigin`.

## 4. Named tests

- `telar-scenario/tests/t6a_send_hook.rs::send_hook_vectors_match_engine_encoding_and_verdict_codec`: extended to cover all six vectors, four of them with an origin key or its documented absence.
- `telar-core/tests/t6a_delivery.rs` adds the following tests:
  - `hook_sees_step_origin_for_emitted_message`
  - `hook_sees_sending_seat_for_direct_message`
  - `hook_denying_direct_sends_withholds_and_replays`: the guild F2 shape. The hook allows the step-emitted `ask-brief` to `user` and withholds the direct one. Replay without a plugin is ok.
  - `pre_origin_trail_replays_and_appends_on_old_args`: uses the new fixture `tests/fixtures/t6a-pre-origin-delivery-trail.json`, written by `86caaaa`.
  - `send_origin_without_tracks_delivery_is_refused`
  - `observation_digest_without_origin_fails_replay`
- `core-formal`: the `explore.rs` gate denies on `Seat` origin, so the BFS walks both origins. A new independent mutant, `e8b-replay-args-drop-origin.patch`, builds replay args without `origin` while live sends them. It must fail E1.

## 5. Size and order

This is one vertical PR, about 450 changed lines: core about 120, tests about 250, vectors, ADR and docs about 80. Its ADR is "a send hook sees where a message came from", at the next free number.

It builds after T9a's PR 2 stack (`2b3c`) and merges right after it. T9a adds two new callers of the args builder: redelivery attempts and miss-opened cases. Building after T9a lets this PR cover both, and no T9a head has to be reopened. guild T6.4 merges with F2 recorded open until then.

guild's follow-up comes at the pin bump. `send-hook-wire.ts` decodes with `onExcessProperty: "error"`, so it must accept `subject.origin` in the same bump. Its hook then denies a Brief kind to `user` unless the origin is `Step`. Story 39 gains a direct `ask-brief` to `$user` that expects `message-withheld`. The send still records with `ok: true`, because the hook gates delivery and does not refuse the send. guild must also declare `hooks.send` in every installation that installs `ask-brief`, because without a hook every eligible seat receives the message.
