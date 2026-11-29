# Design — telar

Design documents for the `telar` Rust workspace, by milestone. Each document defines the data shapes, module seams, wire contracts, test scenarios, exclusions, and builder notes before production code is written.

## R3

- [R3: `telar scenario explore`](r3-explore.md): an installation proves its protocols cannot strand a case or show a debt they then refuse, by exploring from its scenarios. PR 0 adds the read-only engine queries and the in-memory trail store it needs.

## Milestone B

Engine slices for telar-guild T6–T9. Each is its own ticket, and each blocks the guild ticket that needs it.

- [T8a: Child filters and projected fields](t8a-child-filters-and-projected-fields.md): `children.where`, `condition: "ended-in"`, engine-managed `byField` values, and `bound-reached` steps offered only at their limit. Blocks T8 and the last PR of T6.
- [T7a: Computed checks, seat labels and std judgment](t7a-computed-checks-and-seat-labels.md): checks evaluated by registered or plugin-filled functions, seat labels for ladder rungs, `$seat`, `digestOf`, and std's judgment contract with its vectors. Blocks T7.
- [std judgment contract](std-judgment.md): the published shape of T7a's judgment protocol (case data, the judgment-kind seam, states, steps, policy arguments, std evaluators) with its [vectors](examples/std-judgment-vectors.json). Each installation's generator proves itself equal to them.
- [T6a: Answers by file, prose checks and delivery](t6a-answers-by-file-and-delivery.md): field problems with fixes, instructions from schema annotations, `telar draft`/`check`/`answer`, `telar.std/prose/1`, `telar.std/brief/2`, and delivery facts gated by an installation's send hook. Blocks T6 and T9a.
- [T9a: Acks, deadlines and miss policies](t9a-acks-and-deadlines.md): ack declarations, read and acked facts, deadlines with one `ack-missed` per attempt, and redeliver or open as miss actions. Blocks T9.
- [std ack contract](std-ack.md): the built-in `ack` answer shape, std's default miss policy `[redeliver, open]`, and how read and ack times group by seat label, with its [parity fixture](examples/std-ack-parity.json).
- [T6a follow-up: the send hook sees a message's origin](t6a-send-origin.md): the send hook's message args carry `origin` (the emitting step or the sending seat), so an installation's hook can withhold by origin. Builds after T9a PR 2. Unblocks telar-guild T6.4 F2.
- [T8 follow-up: a blind case admits only its case-bound seat](t8-blind-case-eligibility.md): on a case whose view for a seat's role is `blind`, only a seat bound to that case answers, owes, sends, receives or anchors a view there. Unblocks telar-guild T8 F1.

Order: the PRs land on `main` as T8a, T7a 1–4, T6a 1–5, T9a 1–4. T7a and T6a may be built in parallel, but merge in that order, because all four tickets change `telar.spec.v1.schema.json`. Every addition is optional, so the published vectors keep their hashes. telar-guild pins only merge commits of `main`; its design README lists which of these PRs each guild PR's pin contains.

## Milestone A

### Documents

- [T2: Minimal engine running `telar.scenario/1`](t2-minimal-engine.md) — pure core state machine, `telar.spec/1` (`m1` profile) admission with RFC 8785 (JCS) canonicalization and runtime schema validation, append-only SQLite trail with durable `spec_artifacts` and atomic `batch_id` evidence-checked replay (`telar-store`), grant-bound `FilesPower::open_sqlite` (`telar-powers`), and single `telar` CLI binary (`telar-cli`).
- [T4a: Stdio extension hook](t4a-stdio-hook.md) — T4's engine slice implementing `telar-proto#5` `op/ext/PROTOCOL.md` (`declare`, ID-correlated `call`/`answer`/`error`) via `telar-powers::process` with explicit executable + argv and persisted `Fact::ExtensionObserved` for plugin-free replay.
- [T5a: Engine support for the tracer bullet](t5a-engine.md) — authenticated seats (`case`/`scope`/`all`) with unified projection/admission eligibility, unforgeable class-driven authorization and refusal precedence, `telar-std::brief` generic `ValueValidator` seam, per-scope `bound.byField`, payable `BoundResolution` from every bounded state, universal `no_open_children` closure invariant, cascading cancel, and predecessor views.
- [`telar.spec/1` JSON Schema (profile `m1`)](telar.spec.v1.schema.json) — Draft 2020-12 wire contract shared by authoring compilers and `telar` engines.
- [`telar.scenario/1` JSON Schema](telar.scenario.v1.schema.json) — Draft 2020-12 scenario wire schema referencing `telar.spec.v1.schema.json` with mandatory replay.
- [Example T2 spec](examples/t2-gated-check.spec.json) and [Example T2 scenario](examples/t2-gated-check.scenario.json) — check-gated fixture exercising runtime schema rejection, check matching, clock advance, cancellation, and mandatory SQLite replay.
- [Shared `telar.spec/1` canonical vectors](examples/t2-spec-vectors.json) — verified RFC 8785 byte vectors, 64-hex SHA-256 hash vectors (base, roster-only change, bound 50 vs 10, non-ASCII/escapes, numeric JCS edges, admitted-as-unsupported action + `roleViews`), rejected `pattern` vector, and runtime data vectors.

## Companion Guild Designs

Milestone A tickets T3–T5 live in `telar-guild` under `docs/design/`:

- **T3**: Scenario authoring kit (TypeScript builder, templates, generators, RFC 8785 `telar.spec/1` compiler, pinned `telar` binary invocation, partitioned CI runs, milestone story coverage check).
- **T4**: Configuration (depends on T4a; `telar-guild-config` schema, CI declarations, derived `evaluateMeasure`, composable project kinds, partial-admission validator, `#5` stdio config plugin).
- **T5**: Tracer bullet (depends on T5a; `conversation` -> child `outcome` -> `closed`, debt/operation-derived authorization, `telar-std` Brief via validator seam, Stories 1–7 passing in pinned `telar scenario run`).

## Cold Review Findings Addressed (`telar`)

| Finding | What changed | Where |
|---|---|---|
| F1 | Completed T5a execution semantics for all 7 stories (scope-bound seats, normal escalation start, refusal precedence, payable bound resolution, universal closure guard). | [t5a-engine.md](t5a-engine.md) §§2–5 |
| F2 | Derived class strictly from typed operations (`Fixed`) or installation-pinned pending debt (`classFromCaseField` via `$literal`); added `openData` / `engineManagedFields` and `OpenOrigin::External \| ChildEffect` rejecting caller-supplied `decisions`, `governingDecisions`, and `pendingOperation`/`pendingDecisionClass` both live and on replay. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3–5 |
| F3 | Adopted exact RFC 8785 (JCS) canonical byte rules (ECMAScript number spelling, control escapes, raw UTF-8 non-ASCII), cut `pattern` from profile `m1`, and added non-ASCII/escape/numeric/raw-normalization/rejected-pattern vectors. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §§2, 4, [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F4 | Added append-only `spec_artifacts` table with FK from `facts.spec_version`, SHA-256 verification, pinned-version check on every case fact (`PinnedVersionMismatch`), and a two-artifact restart test. | [t2-minimal-engine.md](t2-minimal-engine.md) §§2–5 |
| F5 | Moved stdio hook to T4's engine slice (`t4a-stdio-hook.md`), reused `telar-proto#5` `op/ext/PROTOCOL.md` (`declare`, ID-correlated `call`/`answer`/`error`), explicit executable + argv via `ProcessPower`, namespace/ID validation, and persisted `ExtensionObserved` with `step_index` + `input_digest` for plugin-free replay. | [t4a-stdio-hook.md](t4a-stdio-hook.md), [t2-minimal-engine.md](t2-minimal-engine.md) §6 |
| F6 | Shipped single `telar` binary (`crates/telar-cli`) with `telar check scenario` and `telar scenario run` over one loader, default exit `2` on `UNSUPPORTED`; kept guild story inventory out of engine loader. | [t2-minimal-engine.md](t2-minimal-engine.md) §§3–5, [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json) |
| F7 | Moved file-backed SQLite open, WAL/SHM/journal sidecar checks, `SQLITE_OPEN_NOFOLLOW`, and `ATTACH` prevention into `telar-powers::files::FilesPower::open_sqlite -> GrantedSqlite`; scenario/spec reads go through `FilesPower::read_to_string`; in-memory stays grant-free. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F8 | Scoped T2 bound proof to static cycle admission; added payable `BoundResolution` (`Hold` \| `Abort`) from every bounded state including `closing` with open children, `children(condition: "ended", allowEmpty)`, `Fact::ChildEnded`, and cascading cancel in T5a. | [t2-minimal-engine.md](t2-minimal-engine.md) §5, [t5a-engine.md](t5a-engine.md) §§3–5 |
| F9 | Restricted `roster` to live operational bindings (`seating`, `caps`, `spendCapUsd`, `grants`); added static `bound.byField` in `cases` for per-scope bounds pinned to `casesHash`, with paired hash vectors. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json), [t5a-engine.md](t5a-engine.md) §3 |
| F12 | Removed `initialState` shortcut on `open-child`; added `bind-seat`/`close-seat`, `predecessorField` + `includePredecessor` views, `seatDebts`, and `expect.views`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3, 5 |
| F13 | Enabled `PRAGMA recursive_triggers = ON;` on every SQLite connection, declared `id TEXT NOT NULL UNIQUE ON CONFLICT ABORT`, kept writes strictly `INSERT INTO`, and added `INSERT OR REPLACE` abort test. | [t2-minimal-engine.md](t2-minimal-engine.md) §3, §5 |
| F14 | Removed `replay` opt-out toggle from `telar.scenario/1` and replaced `Passed { replay_ok }` with `Passed { steps_run }` + `ScenarioOutcome::ReplayMismatch { diffs }`. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §2, §4 |
| F15 | Removed core-hardcoded std schema ref; added generic `validator` ID on `TypeSchema::Struct` + `ValueValidator` trait in `telar-core` supplied by `telar-std::brief` at runner boundary; kept `StdTypedRef.kind` open to any non-empty ID and `ack` as `{ kind: "none" }`. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §2, [t5a-engine.md](t5a-engine.md) §3, §5 |
| F16 | Defined distinct `bind-seat` forms (`case`, `scope`, `all`), unified `seat_eligible_for_case` predicate for projection and answer admission, persisted `for_role` and `scope` on `CaseOpened`, and tested wrong-scope / wrong-case refusal. | [telar.scenario.v1.schema.json](telar.scenario.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3–5 |
| F17 | Enforced universal `no_open_children` invariant on every `CaseClosed` (live & replay) and made `children.protocol` optional so omitting it guards all child protocols. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t5a-engine.md](t5a-engine.md) §§3–5 |
| F18 | T2 uses per-visit check evidence reducer (`latest matching observation of the current visit`); T5a reuses that exact per-visit check reducer for inherited check needs, ties answer/authorization/message evidence to the causal transition batch, and adds a positive split-conjunction test. | [t2-minimal-engine.md](t2-minimal-engine.md) §§2–3, 5, [t5a-engine.md](t5a-engine.md) §§4–5 |
| F20 | Named admission profile `m1` with additive growth rules, admitted decided `actionDecl` fields (`class`, `revert`, `release`) as `UNSUPPORTED` in T2, and added per-protocol `roleViews` overriding installation defaults. | [telar.spec.v1.schema.json](telar.spec.v1.schema.json), [t2-minimal-engine.md](t2-minimal-engine.md) §§1–2, 4–5, [examples/t2-spec-vectors.json](examples/t2-spec-vectors.json) |
| F21 | Enforced one declared answer union (`shape`) per `(state, role)` at admission so enumeration (`debts`/`seatDebts`) and payment share one exact model; proved `waiting-on-you` User debt and both discharges. | [t5a-engine.md](t5a-engine.md) §§3, 5 |

> Note: `t2-minimal-engine.md` remains pinned at `032f883` for the T2 builder; the `bind-seat` discriminated `binding` shape, `record-data` `value`/`valueMap` sources, and `protocol.openData`/`engineManagedFields` additions land with T5a and do not affect any executable T2 fixture or capability.

## Milestone B review round 1

| Finding | Change | Section |
| --- | --- | --- |
| D1 | One merge order on `main`; guild pins integrated merge commits only | Order above |
| D2 | `hook:<ns>.send` wire (subject `Message` or `Draft`, `{ allow, reason }`) and its vectors are the one source; `--plugin` on the CLI with `PLUGIN_REQUIRED` and `SEND_DENIED` | T6a §§2, 4, 6–8 |
| D3 | `brief/2` runs `prose/1` on every text and evidence title; `expectError.fields` matches `fix` | T6a §2, §8 |
| D4 | `$cause.fact` names one answer occurrence; judgment `subject` for `where` | T7a §2 |
| D5 | Typed `input` per question; judgment-kind seam (answer shape, outcomes, record map); a non-choice kind in the vectors | T7a §2, §7 |
| D6 | Every rung labelled; deciding states fail with `NO_DECISION` or `AMBIGUOUS_STEP` | T7a §2, §5, §8 |
| D7 | `fromPredecessor` managed fields; `settledRungIndex` in the contract | T8a §2, T7a §2 |
| D8 | Check arguments stay `$field` and `$literal`; guild's T8 needs no answer-derived argument | T7a §2 |
| D10 | `$cause.fact` gives guild a round identity | T7a §2 |
| D11 | A bound linked to a `bound-reached` step resolves through it, not `BoundResolution` | T8a §2, §8 |
| D14 | `MissAction::Open.dataMap` wire names; admission requires the target's `openData` | T9a §2, §4 |
| D15 | Read and ack need a delivery to that seat; `clock-advanced` batches; replay refuses a missing due miss or effect | T9a §2, §4, §8 |

D9, D12, D13 and D16 change only telar-guild.

## Milestone B review round 2

| Finding | Change | Section |
| --- | --- | --- |
| D1 | Vector fixtures named with their schema inputs, plain string rationale and kinds; they use only T7a 1–3 features | T7a §2 |
| D5 | `JudgmentAnswerRecord` is flat, built by one `valueMap` with `$answer.<field>` entries | T7a §2 |
| D7 | `seatLabel` takes a set of values, so same-role rungs share one `(state, role)` step | T7a §2 |
| D11 | Linked state lives in the shared reducer (`apply_bound_limit`, `reached_bounds`); one recorded limit; restart test | T8a §§2, 3, 8 |
| D18 | Ack debts, reads and misses outlive their case; `Message` debts projected and payable after close | T9a §2, §5, §8 |
| Builder requirements | Sink states vs deciding states (T7a §10); deadline boundary order (T9a §10) | T7a §10, T9a §10 |

D9, D12, D16 and D17 change only telar-guild.

## Milestone B review round 3

| Finding | Change | Section |
| --- | --- | --- |
| D1 | `kind-score-3` names its evaluator `guild.score` and is data-only in telar: hash and admission checked, never run, so T7a PR 4 proves alone; guild T7.3 runs its settlement | T7a §2, §7 |
| D18 | No engine change: the ack stays message-level, and guild's story 44 now asserts it | telar-guild T9 §8 |
| Builder requirement (D5) | A kind's `record` may not collide with engine-supplied fields | T7a §10 |

D17 and the D7 and D12 builder requirements change only telar-guild.
