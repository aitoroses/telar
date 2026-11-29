# T6a Design: Answers by File, Prose Checks and Delivery (`telar`)

## Ticket

**T6a: An agent drafts, checks and submits its answer as a file. Text a person reads carries no bare id. Text reaches a seat only through a gate the installation programs.**

telar-guild T6 needs four engine pieces:

1. **Field problems with fixes.** `INVALID_ANSWER_SHAPE` today carries one message. `telar check` must return each failing field with its fix, and nothing for the fields that pass ([telar-guild ADR 0030](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0030-answers-are-files-drafted-checked-and-submitted.md)).
2. **Instructions from the schema.** A schema field carries a description, examples, limits and an audience. The engine turns them into the instructions of a debt ([telar-guild ADR 0003](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0003-each-message-kind-is-a-schema-and-a-logic-less-template.md)).
3. **Prose checks.** A string a person reads is refused when it holds a bare id, and a Brief renders as text with refs as titled links ([telar-guild ADR 0029](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0029-every-text-a-person-reads-is-a-brief.md)).
4. **Delivery through a gate.** A message reaches each seat as a fact, `delivered` or `withheld`, after a hook the installation fills decides ([telar-guild ADR 0020](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0020-what-text-may-leave-is-a-programmable-hook.md)). T9a builds read, ack and deadlines on these facts.

Blocks telar-guild T6 and T9a. Can run in parallel with T7a and T8a. Its schema PR lands after T7a's.

Acceptance criteria:

- [ ] `telar draft` writes a `telar.draft/1` file for a seat's debt, with instructions generated from the answer schema.
- [ ] `telar check <file>` returns exactly the failing fields, each with `path`, `code` and `fix`, and exits 0 when none fail.
- [ ] `telar answer <file>` submits through the same admission as a scenario `answer`, and the trail replays.
- [ ] A scenario `answer` may expect `fields`, and the match is exact.
- [ ] A string with `validator: "telar.std/prose/1"` holding a bare id is refused with a fix naming the typed ref.
- [ ] A Brief under `telar.std/brief/2` renders as text, with each ref as a titled link and no id outside a link target.
- [ ] With `hooks.send` declared, each message to an eligible seat records `message-delivered` or `message-withheld` from the hook's verdict, and replays without the plugin.

## 1. Goal and Binding Decisions

- The core stays pure and synchronous (rule A2). The send gate and the evaluators are traits the runner fills, like `ValueValidator`.
- One admission path. `telar check`, `telar answer` and the scenario `answer` input call the same `check_answer` function. The CLI never re-implements a rule.
- Validators may carry a text renderer under their id ([ADR 0026](../adr/0026-the-core-validates-values-through-a-seam-std-fills.md)). `brief/1` keeps its behavior. `brief/2` adds the renderer, so existing rendered output does not change under the same id.
- Delivery as a fact gated by an installation's hook is a new engine concept and gets a telar ADR with PR 4.

## 2. Data Shapes

Spec additions (`telar.spec.v1.schema.json`), all optional:

```jsonc
// typeSchema, every kind: inert annotations, included in the hash when present
{ "kind": "string", "nonEmpty": true, "maxLength": 80,             // maxLength: new on string
  "validator": "telar.std/prose/1",                                // validator: now also on string
  "description": "What happened, in one line", "examples": ["CI is red on the release branch"],
  "audience": "person" }                                           // "person" | "agent"

// top level: the hook that gates text leaving to seats
"hooks": { "send": "guild.send" }   // filled by a plugin as "hook:guild.send"
```

Core types:

```rust
// telar-core::protocol
pub struct FieldProblem { path: JsonPointer, code: ProblemCode, message: NonEmptyString, fix: NonEmptyString }
pub enum ProblemCode { Missing, UnknownField, WrongType, TooShort, TooLong, OutOfRange, NotInEnum, WrongVariant, Validator(ValidatorId) }
pub struct FieldProblems(NonEmptyVec<FieldProblem>);     // a refusal always names at least one field
pub fn check_answer(spec: &CasesSpec, debt: &OpenDebt, payload: &DataMap) -> Result<AdmittedAnswer, FieldProblems>;
pub fn answer_instructions(spec: &CasesSpec, debt: &OpenDebt) -> Instructions;   // pure, deterministic
pub struct Instructions { shape: SchemaName, variants: Vec<String>, fields: Vec<FieldInstruction> }
pub struct FieldInstruction { path: JsonPointer, kind: &'static str, required: bool,
                              description: Option<NonEmptyString>, examples: Vec<ExactJson>,
                              limits: Limits, audience: Option<Audience> }

pub trait ValueValidator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem>;  // was Result<(), String>
    fn render_text(&self, value: &ExactJson) -> Option<String> { None }
}

// telar-core::world
pub trait SendGate {
    fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError>;
}
pub struct SendInput { subject: SendSubject, case: CaseSummary, to_role: RoleName, seat: SeatSummary, rendered: String }
pub enum SendSubject { Message { message: FactId, message_kind: MessageKindName }, Draft { shape: SchemaName, variant: Option<String> } }
pub enum SendVerdict { Allow, Deny { reason: NonEmptyString } }

// telar-core::trail, two new facts
MessageDelivered { case_id, message: FactId, seat_id, attempt: Attempt }   // Attempt(NonZeroU32), 1 here
MessageWithheld  { case_id, message: FactId, seat_id, attempt: Attempt, reason: NonEmptyString }
```

`INVALID_ANSWER_SHAPE` now carries `FieldProblems`. For a union answer, the problems are those of the variant the payload's tag names. A payload with an unknown tag gets one `WrongVariant` problem at `/_tag` that lists the variants the debt allows.

**Delivery.** After a batch records a `message-recorded`, the engine finds the active seats of `to_role` that are eligible for the case, in `SeatId` order. For each, it asks the gate and stages `message-delivered` or `message-withheld`. A seat bound later receives, at its `seat-bound`, the messages of open cases it has not yet received. With no `hooks.send` in the spec, the gate is `AllowAll` and no extension observation is recorded. With `hooks.send`, each verdict is recorded first as T4a's `extension-observed` (point `hook:<ns>.send`, input digest), then the delivery fact. Replay checks that each delivery fact follows a matching observation in its batch when the spec declares the hook, and that none does when it does not.

**`telar.std/prose/1`.** It refuses a string holding any of these bare ids: an id telar mints (`c-`, `s-` or `f-` followed by six digits, or a 64-hex spec hash), `#` followed by digits, a run of 7 to 64 hex characters with at least one digit and one letter, or a URL with a scheme. The fix reads: `put "<token>" in evidence as a typed ref { kind, id, title } and name it by its title`. The token list is in `examples/std-prose-parity.json`.

**`telar.std/brief/2`.** It runs `brief/1`'s checks, runs `prose/1` on the headline, context, ask, each option's label and consequence, the recommendation's reason and each evidence title (the visible label of its link), and renders the Brief as Markdown: the headline, the context, the ask, the numbered options each with its consequence, the recommendation with its reason, the evidence as `[title](telar:<kind>/<id>)`, and the urgency.

**Draft file `telar.draft/1`** (`docs/design/telar.draft.v1.schema.json`):

```jsonc
{ "format": "telar.draft/1",
  "debt": { "case": "<case id>", "seat": "<seat id>", "role": "lead", "shape": "outcome-answer", "variants": ["Merge"] },
  "instructions": { /* Instructions */ },
  "answer": { "_tag": "Merge", "head": null } }   // required fields start as null
```

The CLI: `telar draft --trail <db> --seat <id> --case <id> [--message <id>] [--variant <tag>] --out <file>`, `telar check --trail <db> <file>`, and `telar answer --trail <db> <file>`. Each takes T4a's `--plugin <ns> --exec <program> [--arg <a>]...` flags, as `telar scenario run` does, and starts the plugin for its one call. When the trail's pinned spec declares `hooks.send` and no plugin fills `hook:<ns>.send`, the command exits with `PLUGIN_REQUIRED` before reading the draft. All three run the send gate on the draft's text for the seat. `draft` exits with `SEND_DENIED` and the hook's reason and writes no file when the gate denies it. `answer` appends one batch through `Engine::submit_answer`. A draft names its debt by subject. `--message <id>` drafts the ack debt on that message and writes `debt.message`. Without it `draft` takes the seat's first debt on the case, and state debts come before ack debts. `check` and `answer` read `debt.message`, and a draft without it answers the state debt only.

**The send hook's wire** (`telar.stdio.v1.schema.json`, `hook:<ns>.send`), camelCase, with every case in `examples/std-send-hook-vectors.json`:

```jsonc
// call args
{ "subject": { "_tag": "Message", "message": "f-000012", "messageKind": "ask-brief" },   // or { "_tag": "Draft", "shape": "...", "variant": "Merge" }
  "case": { "id": "c-000003", "protocol": "conversation", "project": "alpha", "scope": "alpha" },  // project, scope optional
  "toRole": "lead", "seat": { "id": "s-000002", "role": "lead", "labels": {} }, "rendered": "..." }
// answer value
{ "allow": true }   |   { "allow": false, "reason": "<non-empty>" }
```

The engine sends no payload: a hook judges the rendered text and the routing, and an installation that needs fields puts them in its template.

Scenario additions: `answer.expectError` gains `fields: [{ path, code, fix? }]`, compared exactly as a set, with `fix` compared exactly when present, and `expect.debts[c][role]` gains optional `instructions` (field paths and descriptions), compared as a subset.

## 3. Module Map

| Module | Change |
|---|---|
| `telar-core::protocol` | Annotations, `maxLength`, string `validator`, `hooks.send`; `FieldProblem`, `check_answer`, `answer_instructions`; `ValueValidator` signature |
| `telar-core::world` | `SendGate`, `AllowAll` |
| `telar-core::case` | `submit_answer` uses `check_answer`; delivery after each batch and at `seat-bound`; replay of delivery facts |
| `telar-core::trail`, `telar-store` | Two facts and their round-trip |
| `telar-std` | `prose` (`ProseValidator`), `brief` (`brief/2` with `render_text`), parity fixtures |
| `telar-scenario` | `expectError.fields`, debt `instructions`, stdio `hook:` fill as a `SendGate` |
| `telar-cli` | `draft`, `check`, `answer` subcommands over a trail opened through `FilesPower` |

## 4. Boundaries

| Boundary | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|
| Spec JSON | `telar.spec.v1.schema.json` | The existing admission path. Annotations are decoded once into `TypeSchema` | Negatives: `maxLength` below 1, `validator` id not registered, `hooks.send` without a plugin → `UNSUPPORTED` at preflight |
| Answer payload (scenario, CLI) | The debt's `TypeSchema` plus `ValidatorRegistry` | `check_answer` only. `submit_answer`, `telar check` and `telar answer` call it | The same payload gives the same `FieldProblems` through a scenario and through `telar check` |
| Draft file | `telar.draft.v1.schema.json` | `parse_strict_json` → schema → `RawDraft` → `check_answer` on `answer` | Unknown key refused; a draft for a debt that no longer exists refused with `DEBT_NOT_OPEN` |
| Send hook | `telar.stdio.v1.schema.json`, with `fills` extended to `hook:<ns>.send`, and `examples/std-send-hook-vectors.json` | T4a's call/answer path. Args are encoded once from `SendInput`; `value` decodes as `{ "allow": true }` or `{ "allow": false, "reason": "<non-empty>" }` | Each vector's args equal the engine's encoding; a malformed verdict fails the run; replay without the plugin passes |
| Prose and Brief rules | `telar-std` | `ProseValidator`, `Brief::from_value` | `std-prose-parity.json` and `std-brief-parity.json` (extended with `brief/2` render cases) run in Rust tests and in telar-guild |

## 5. Invariants as Types

| Type | Invariant | Failure it rules out |
|---|---|---|
| `FieldProblems(NonEmptyVec<_>)` | A refusal names at least one field | "Invalid" with nothing to fix |
| `FieldProblem.fix: NonEmptyString` | Every problem has a fix | An error a writer cannot act on |
| `check_answer` is the only constructor of `AdmittedAnswer` | `Engine::submit_answer` takes `AdmittedAnswer` | CLI and engine admission drifting apart |
| `SendVerdict::Deny { reason: NonEmptyString }` | A withheld message says why | A silent drop |
| `MessageDelivered` is constructible only from `SendVerdict::Allow` in the engine's delivery path (`pub(crate)`) | No delivery without a verdict | Text reaching a seat around the gate |
| `Attempt(NonZeroU32)` | Attempts count from 1 | An off-by-one when T9a redelivers |

Threat model: the gate guards against honest mistakes, such as a project's text reaching the wrong seat. It does not sandbox the plugin.

## 6. Cross-Repo Contracts

| Contract | Owner | Consumer |
|---|---|---|
| Annotations, `maxLength`, string `validator`, `hooks.send` | telar | telar-guild `lowerEffectSchema` (T6 PR 1) |
| `telar.std/prose/1`, `telar.std/brief/2` and their parity fixtures | telar | telar-guild `PersonText` and `Brief` (T6 PR 1) |
| `telar.draft/1` and the three CLI subcommands | telar | telar-guild T6 PR 2 tests |
| `hook:<ns>.send` args, verdict and `std-send-hook-vectors.json` | telar | telar-guild wire codecs and plugin (T6 PR 3) |
| `--plugin` flags and `PLUGIN_REQUIRED`, `SEND_DENIED` on the three subcommands | telar | telar-guild story 39 (T6 PR 3) |
| `message-delivered` and `message-withheld` | telar | telar-guild queries (T9) and T9a |

## 7. Size Plan

About 3,950 changed lines in 5 PRs. Each builds and proves alone on the PRs before it. Generated files: none.

| PR | Scope | Est. lines | Proof |
|---|---|---:|---|
| 1 | Schema: annotations, `maxLength`, string `validator`, `hooks.send`; decoding, admission; preflight reports `hooks.send` as `UNSUPPORTED` until PR 4 | ~650 | Admission tests; T2 vectors unchanged |
| 2 | `FieldProblem`, `ValueValidator` new signature (Brief validator migrated), `check_answer`, `answer_instructions`, `AdmittedAnswer`; scenario `expectError.fields` with `fix` and debt `instructions` | ~850 | Field-problem matrix (one test per `ProblemCode`); a wrong `fix` fails the match; the T5a suite still green |
| 3 | `telar-std::prose`, `brief/2` with `render_text`, template rendering through `render_text`, parity fixtures | ~650 | Parity fixtures green; render golden test |
| 4 | `SendGate`, delivery facts, store round-trip, delivery at `seat-bound`, replay rules, stdio `hook:` fill, send-hook vectors | ~950 | Allow, deny and no-hook scenarios with replay; a dropped delivery fact fails replay; vector parity |
| 5 | `telar.draft.v1.schema.json`, `telar draft`, `check`, `answer` with `--plugin`; gate on drafts | ~850 | CLI tests on a trail from a scenario run with `--trail`: draft, edit, check (one failing field), fix, answer, `scenario replay`; on a hook-enabled trail, a fresh `draft` without `--plugin` exits `PLUGIN_REQUIRED`, a denied one exits `SEND_DENIED` with no file |

## 8. First Failing Tests

1. `check_answer_returns_only_failing_fields` (PR 2).
2. `wrong_tag_lists_allowed_variants` (PR 2).
3. `prose_refuses_bare_case_id_with_fix` (PR 3).
4. `brief2_renders_refs_as_titled_links` and `brief2_refuses_bare_id_in_evidence_title` (PR 3).
5. `send_hook_deny_records_withheld_and_replays_without_plugin` (PR 4).
6. `draft_check_answer_round_trip_on_scenario_trail` and `draft_denied_by_hook_writes_no_file` (PR 5).

## 9. Out of Scope

- Where draft files live. They belong to the case's workspace (telar-guild T11). `--out` takes an explicit path for now.
- Read and ack facts, deadlines and redelivery (T9a).
- Translation of rendered text. Messages travel in English.
