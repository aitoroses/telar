# std ack contract

A message kind can ask its receiver for an ack. std publishes two things about it: the shape of an answer ack, and the miss policy it installs by default. This document is the contract. It is proved by [`examples/std-ack-parity.json`](../design/examples/std-ack-parity.json) and the runnable examples named under [Check it](#check-it).

[telar#124](https://github.com/aitoroses/telar/issues/124) tracks the std generator that will replace this contract for installations.

telar owns the shape. An installation declares it in its spec and proves its builder equal to the fixture. The core does not know the default policy below. It is data in the spec, so an installation replaces it by writing a different list ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)).

## The built-in `ack` shape

`"shape": "ack"` on an `answer` ack names a shape that every spec has. It does not need an entry in `schemas`. A spec that declares its own schema under another name uses that instead.

| Payload | Meaning |
|---|---|
| `{ "_tag": "Understood" }` | The message was read and understood. |
| `{ "_tag": "WillDo" }` | The message was read and will be acted on. |
| `{ "_tag": "Cannot", "reason": "<non-empty>" }` | The message was read and cannot be acted on. |

Any other payload is refused with `INVALID_ANSWER_SHAPE`: an empty or missing `reason`, a `reason` that is not a string, an extra field, an unknown tag. All three variants meet the ack. What `Cannot` returns to the sender is an open question in telar-guild T9, so for now nothing returns.

The fixture lists the valid and invalid payloads. An implementation passes when it accepts each `valid` payload and refuses each `invalid` one. The Rust test is `std_ack_parity_runs_through_check_answer_on_the_built_in_schema` in `crates/telar-core/tests/t9a_std_ack.rs`.

## The default miss policy

std's default for an ack is a policy of two actions:

```jsonc
"onMiss": [
  { "kind": "redeliver" },
  { "kind": "open", "protocol": "<the installation's protocol>", "forRole": "<the responsible role>",
    "dataMap": { "message": { "$message": "id" }, "messageKind": { "$message": "kind" }, "toRole": { "$message": "toRole" } } }
]
```

The installation fills the two placeholders. Its protocol's `openData` names the keys of the `dataMap`, and every key it requires appears in the map. The responsible role is the one that follows up on a message nobody acknowledged, for example a chief of staff. `$message` also reads `case`. `$literal` puts a fixed value in a field.

| Time | What the engine records |
|---|---|
| Message recorded at `t` | `message-recorded`, then a delivery for each eligible seat. The deadline is `t + within`. |
| First miss, after `t + within` | `ack-missed` (attempt 1, `redeliver`), then a `message-delivered` or `message-withheld` per eligible seat with attempt 2. The next deadline is the miss time `+ within`. |
| Second miss, after that deadline | `ack-missed` (attempt 2, `open`), then `case-opened` with origin `ack-missed` for the responsible role. The ack debt ends. |
| Later | Nothing. The policy has no third action. |

A read or an ack before a deadline meets the ack and no later miss fires. A receipt at exactly the deadline still counts. An ack debt outlives its case: a message sent on the step that closes a case can still be acked and can still miss.

The same two-action list is the default for a `read` ack. A `read` ack has no debt. The `read` is a trusted host input that names a seat and a message, as `bind-seat` does.

## Answer it from a draft

A seat that owes an ack debt answers it with the same three commands as any other debt. `--message` names the debt by its message:

```sh
telar draft --trail trail.sqlite --seat s-000002 --case c-000001 --message f-000006 --out ack.draft.json
telar check --trail trail.sqlite ack.draft.json
telar answer --trail trail.sqlite ack.draft.json
```

Without `--message`, `draft` takes the seat's first debt on the case, and state debts come before ack debts. So a seat that owes only an ack debt needs no flag. The draft file records `debt.message`, and `check` and `answer` pay that debt and no other. A draft with no `debt.message` answers the state debt only.

## Seat labels

`bind-seat` carries opaque labels that the spec admits per role. A seat binds once, so its `seat-bound` fact holds the labels for every later fact of that seat. Read and ack times group by any label with one join on `seat_id`:

```sql
SELECT json_extract(s.payload, '$.labels.model') AS model, r.kind, r.at_ms
FROM facts r JOIN facts s
  ON s.kind = 'seat-bound' AND json_extract(s.payload, '$.seat_id') = json_extract(r.payload, '$.seat_id')
WHERE r.kind IN ('message-read', 'message-acked');
```

## Check it

The scenarios use the spec [`examples/t9a-ack.spec.json`](../design/examples/t9a-ack.spec.json), which declares std's default policy with a protocol `missed-ack` and a responsible role `chief`. They need the send hook plugin that the spec names, as [`crates/telar-cli/tests/t9a_acks_cli.rs`](../../crates/telar-cli/tests/t9a_acks_cli.rs) shows.

| Scenario | Proves |
|---|---|
| `examples/t9a-ack-read-met.scenario.json` | A read in time meets the ack. Each read joins to its seat's labels. |
| `examples/t9a-ack-answer-closed.scenario.json` | An ack debt on a closed case is payable and ends when paid. |
| `examples/t9a-ack-two-misses.scenario.json` | The default policy redelivers, opens a case, then goes silent. |
| `examples/t9a-ack-withheld-read.scenario.json` | A seat with a withheld delivery cannot read, and a seat of another role gets `WRONG_ROLE`. |
