# std judgment contract (`telar-std::judgment`)

A judgment is a closed question answered by a ladder of seats. The engine runs it as an ordinary protocol. This document is the published contract for that protocol. It is proved by [`examples/std-judgment-vectors.json`](../design/examples/std-judgment-vectors.json).

[telar#124](https://github.com/aitoroses/telar/issues/124) tracks the std generator that will replace this contract for installations.

telar owns the shape. An installation generates the protocol in its own builder and proves its generator equal to the vectors. The reference generator is `judgmentProtocol` in [`packages/telar/src/std/judgment.ts`](../../packages/telar/src/std/judgment.ts), and `packages/telar/tests/std-protocols.test.ts` proves it equal to the vectors. `telar-std::judgment` keeps only the evaluators the protocol names (`telar.std/ladder/1`, `telar.std/compare/1`).

## What is generated and what is hashed

The generator takes its input (below) and returns the judgment protocol: one JSON object with four members, each a section of `telar.spec/1`.

| Member | Content |
|---|---|
| `schemas` | `<q>-open`, `<q>-data`, `<q>-answer`, `<q>-record`, `<q>-policy-args` |
| `checks` | `<q>.policy`: `{ "input": "<q>-policy-args", "evaluator": <policy.evaluator> }` |
| `roles` | for each rung role, `{ "seatLabels": { "rung": [<its rung labels>] } }`. The installation adds the role's `view` |
| `protocols` | `<q>`: the protocol declaration |

`<q>` is the question id. It must be an identifier (`^[a-z][a-z0-9-]*$`), so its names never collide with another question's.

**What is hashed.** The protocol hash is the SHA-256, as 64 lowercase hex digits, of the UTF-8 bytes of the RFC 8785 (JCS) form of this four-member object. The protocol declaration alone names schemas, a check and role labels it does not define, so a generator could match it and still differ in an answer shape. The four members pin all of it. `roles` carries only `seatLabels`, because the `view` of a role is the installation's choice.

Check a vector by hand:

```sh
jq -j '.vectors[0].protocolJcs' docs/design/examples/std-judgment-vectors.json | shasum -a 256
jq -r '.vectors[0].protocolHash' docs/design/examples/std-judgment-vectors.json
jq -j '.vectors[0].protocolJcs | fromjson' docs/design/examples/std-judgment-vectors.json | jq -cS . | tr -d '\n' | shasum -a 256
```

The first two lines print the same hash. The third re-sorts the parsed object with `jq` and prints it again, which proves the string is in canonical key order.

An installation puts the object into its spec by taking the union of each section, with `roles[r].seatLabels.rung` merged by value. In the TS builder, `withRungLabels` merges a role's rung labels this way.

## Generator input

| Field | Meaning |
|---|---|
| `question` | The question id, an identifier. It is the protocol name |
| `input` | The `TypeSchema` of the question's input. The case data field `input` has this schema |
| `rationale` | The rationale schema, a `TypeSchema` of kind `string`. An installation may annotate it. The vectors use `{ "kind": "string", "nonEmpty": true }` |
| `kind` | `{ "choice": { "options": [id, ...], "evidenceRequired": bool } }` or `{ "custom": { "fields": { <name>: <field decl> }, "outcomes": [id, ...], "record": [name, ...] } }` |
| `rungs` | Non-empty list of `{ "role", "label" }`, rung 0 first. Two rungs of one role need distinct labels |
| `policy` | `{ "evaluator", "params", "paramsSchema" }`: the evaluator id, its parameters as data, and the `TypeSchema` the engine validates them against |
| `outcomeEffects` | Optional. For an outcome id, effects appended to the step that settles on it |

## Case data

| Field | Type | Set by |
|---|---|---|
| `question` | string | the opener |
| `questionVersion` | string, a 64-hex digest | the opener |
| `outcomes` | non-empty list of the kind's outcome ids | the opener |
| `input` | the `input` schema | the opener |
| `subject` | optional string, for the opener's `children.where` | the opener |
| `inputHash` | string, `digestOf: input` | the engine, after every write to `input` |
| `answers` | list of `JudgmentAnswerRecord`, default `[]` | each rung's answer step |
| `lastRationale` | optional, the rationale schema | each rung's answer step |
| `settled` | optional outcome id | the settling step |
| `settledRungIndex` | optional integer ≥ 0 | the settling step |

`<q>-open` holds the opener's fields. `answers` and `inputHash` are engine-managed, so an opener cannot set them.

Profile `m1` has no `pattern`, so the schema cannot enforce that `questionVersion` is 64-hex. The installation's opener does.

## The judgment kind seam

A kind decides what an answer holds. It gives the generator three things.

| Part | Contract |
|---|---|
| `fields` | The kind's own answer fields, as spec field declarations. The generator adds `cost` (`number`, min 0) and `rationale` (the rationale schema), so a kind that declares either is refused (`ReservedKindField`) |
| `outcomes` | Non-empty, distinct identifiers. Each is one final state, `settled-<outcome>` |
| `record` | The flat list of kind fields copied into `JudgmentAnswerRecord` with `$answer.<field>`. Each entry names a required kind field. An entry that names an engine-supplied field (`question`, `questionVersion`, `inputHash`, `seat`, `rung`, `cost`) is refused (`ReservedRecordField`) |

The answer shape is `fields` plus `cost` and `rationale`. A kind with `cost` or `rationale` inside `fields` would say the same thing twice, so the generator owns both.

### `choice`

`choice` is std's kind. Its fields are `option` (an enum of the options), `probability` (`number`, 0 to 1) and `evidence` (a list of typed refs `{ kind, id, title }`, optional unless `evidenceRequired`). Its outcomes are its options, and its `record` is `[option, probability]`.

## `JudgmentAnswerRecord`

A flat struct, `<q>-record`. One `record-data` append builds it from a `valueMap`.

| Field | Source |
|---|---|
| `question`, `questionVersion`, `inputHash` | `$field` of the case data |
| `seat` | `$seat.id`, the seat that gave the answer |
| `rung` | `$literal`, the rung index (0-based integer) |
| `cost` | `$answer.cost` |
| each `record` entry | `$answer.<entry>` |

For `choice` it adds `option` and `probability`.

## States and steps

For each rung `k` (0-based) of `n`:

- States `asking-k` and `deciding-k`, plus one final state `settled-<outcome>` per outcome. The start state is `asking-0`.
- `answer-k`, `asking-k` to `deciding-k`. It needs an answer from the rung's role with shape `<q>-answer` and `seatLabel { "key": "rung", "values": [<label k>] }`, at every rung including the last. It appends the record to `answers` and sets `lastRationale` from `$answer.rationale`.
- `settle-k-<o>`, `deciding-k` to `settled-<o>`, for each outcome `o`. Its only need is the computed check `<q>.policy` with `expect` set to `{ "kind": "settle", "outcome": "<o>" }`. It sets `settled` to `o` and `settledRungIndex` to `k`, then runs `outcomeEffects[o]`.
- `continue-k`, `deciding-k` to `asking-(k+1)`, for `k < n-1`. Its only need is `<q>.policy` with `expect` set to `{ "kind": "continue" }`. It has no effects.

Every `deciding-k` has only computed exits, so it is a deciding state. Exactly one of its steps holds, because the policy decides one thing. A policy that breaks this fails the batch with `AMBIGUOUS_STEP` or `NO_DECISION`.

## Policy contract

The check `<q>.policy` takes these arguments, validated against `<q>-policy-args` before the evaluator runs.

| Argument | Value |
|---|---|
| `answers` | `$field answers`: every record so far |
| `params` | `$literal` of `policy.params`, validated against `policy.paramsSchema` |
| `rung` | `$literal k` |
| `rungCount` | `$literal n` |
| `expect` | `$literal` of `{ "kind": "continue" }` or `{ "kind": "settle", "outcome": "<id>" }` |

An evaluator holds if and only if the policy's decision equals `expect`. At the last rung every policy must settle. If it does not, the engine fails the batch with `NO_DECISION`.

## std evaluators

- `telar.std/ladder/1`. Params: `{ "thresholds": [number, ...] }`, one entry per rung except the last. At rung `k`, the policy settles on the last answer's `option` when its `probability` is at or above `thresholds[k]`. Otherwise it continues. At the last rung it always settles on that option.
- `telar.std/compare/1`. Arguments `{ left, op, right }` with `op` one of `eq`, `ne`, `lt`, `le`, `gt`, `ge`. `lt`, `le`, `gt` and `ge` compare two numbers or two strings.

Majority and score policies are user land. An installation supplies those evaluators with the same arguments.

## Vectors

[`examples/std-judgment-vectors.json`](../design/examples/std-judgment-vectors.json) holds `specShell` (a full spec with no protocol, used to admit each vector) and three fixtures. Each fixture has the generator `input` as data, `protocolJcs` and `protocolHash`.

| Fixture | Kind | Rungs | Evaluator | In telar |
|---|---|---|---|---|
| `choice-struct-3` | `choice`, `yes` or `no`, input is a struct | 3: `screener/cheap`, then `judge/medium` and `judge/strong` | `telar.std/ladder/1` | runs with replay |
| `choice-string-1` | `choice`, `one` or `split`, input is a string | 1 | `telar.std/ladder/1` | runs with replay |
| `kind-score-3` | a custom kind, `score` integer, outcomes `agreed` and `decided`, record `[score]` | 3, one role | `guild.score` | data only |

`kind-score-3` never runs in telar. Its spec is admitted, and preflight reports `guild.score` as an unfilled plugin point. An installation proves its generator on the `choice` fixtures with the vector's rationale schema, and on `kind-score-3` once it has a score kind.

## Generator rules

- The hashed object is the four-member protocol, not the protocol declaration alone.
- A kind declares its own fields, and the generator adds `cost` and `rationale`.
- `rung` in the record is the rung index. The label is on the seat.
- A policy states its `paramsSchema`, so the engine validates the parameters like any other argument.
- Schema and check names are prefixed with the question id, so one spec can hold many questions.
- A typed ref is `{ kind, id, title }`, the shape of std's brief refs.
