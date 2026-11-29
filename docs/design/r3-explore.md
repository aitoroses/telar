# R3 design: `telar scenario explore`

Status: decided. Written against telar `afce20b` (R1 merged). PR 0 builds section 3.

## Goal

An installation proves, by machine and before a reading, that its protocols cannot strand a case and never show a debt they then refuse. `telar scenario explore` starts from the worlds an installation's scenarios reach and searches outward. It does not prove liveness in full (see Limits).

## 1. Worlds and actions

**A world is a trail.** A node is the list of entries from the seed scenario's trail plus the batches of its path. The explorer opens a node with `Engine::open_existing` over an in-memory store. That replays and verifies every batch, so P3 holds by construction (section 2).

From an opened node, the explorer runs one action live on the real engine. Plugins come from the same `--plugin/--exec/--arg` flags as `scenario run`. The new batch's trail is the child node, so a plugin is called once per edge and never on replay. explore.rs already works this way: it re-runs paths from a fresh `MemoryTrailStore`, and needs no clone of `Engine`.

Every action is generated from engine queries. Nothing is hand-listed per protocol.

| ID | Action | Generated from | Notes |
|---|---|---|---|
| A1 | Answer a debt | For each active seat, each `OpenDebt` in `seat_debts`, including ack-answer debts. Variants come from `debt.variants`, or every `AdmittedRoleAnswerShape::tag()` when the debt takes any variant. | Payloads come from the bank, then the generator (below). Do not copy explore.rs's `attempted`. |
| A2 | Observe a check | For each open case, each observed check it awaits, from a per-case `awaited_checks` (section 3). Observed both `Pass` and `Fail` with the awaited args. | Computed checks are not actions. Their plugin runs inside A1. |
| A3 | Advance the clock | `next_deadline()` + 1 ms (the strict `<`), through `advance_clock`. | Misses, redeliveries and miss opens settle in that batch, before any A1, so a pending miss never reaches P2. |
| A4 | Read | For each open `Read` receipt, each seat in its `delivered_seats`, `record_read`. | |
| A5 | Seat a role | After every action: for each open case with a payable case-level debt (`case_debts`, viewer none) for a role that has no eligible active seat, bind one `Case`-bound seat of that role, with the label values the debt's steps name. | This is normalisation, not a branch. It stands in for "the installation seats someone", and it is how blind children stay explorable. |
| A6 | Toggle availability (PR 2) | For each role that some class names in `delegatedWhenAway`: one away and one back. | Explores the "decides when away" branches. |
| A7 | Send for a message need (PR 2) | For each step whose need is a `message` from role r, the eligible seat of r sends the declared kind. Payloads come from the bank or the generator. | |

**Payloads.**

1. **The bank.** Every answer, ack and message payload in the seed trail, keyed by (protocol, state, role, shape, variant). It is tried first. These payloads already passed the installation's validators (`prose/1`, `brief/2`, guild's), which a generator cannot reliably satisfy.
2. **The generator.** It makes the minimal valid payload for each variant of the admitted schema. It handles the subset telar admits, and it shares `telar draft`'s template walk. Ack answers use telar's built-in ack shape (`AnswerShape::from_ack_schema`), which is never in `spec.schemas`.
3. **A refusal by shape or validator on a generated payload** is recorded as `PAYLOAD_GAP`. That marks a branch the search did not cover, not a violation. `--strict-payloads` turns a gap into a failure.

## 2. Properties

**P1, nothing is stranded.** It is checked at every node. An open case c is `STRANDED { case, protocol, state }` when none of the following holds at that node, after A5:

- an action A1–A7 targets c,
- c has an open child,
- c has an open receipt with a deadline still ahead.

P1 is per case. It never reports a seat.

- **A Brief withheld from the User is not a stranded User.** Under the P5 rule its receipt is `Withheld` and owes nothing. The conversation case still has chief-of-staff's debts.
- **A blind child is not stranded,** because A5 seats a `Case`-bound reader for it.
- **An authorizer with no seat:** A5 seats the authorizer role. A world where only a delegate can pay is live once A6 lands. Before PR 2 it is reported, which is correct: nothing in it could move.

**P2, every shown debt is payable.** Every A1 submission is classified.

| Outcome | Class |
|---|---|
| Accepted | ok |
| `WRONG_ROLE`, `UNAUTHORIZED_CLASS`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED`, `UNKNOWN_*` | Violation |
| `UNSATISFIED_NEED`, when no computed check of that step evaluated false in the attempt | Violation |
| `UNSATISFIED_NEED`, when a computed check of the step evaluated false | Exempt (`computed-false`), with the check name recorded |
| `OPEN_CHILDREN_REMAIN` | Violation (`ENGINE_DEBT_MISMATCH`) until C3 lands, then impossible |
| `INVALID_ANSWER_SHAPE` or a validator problem, on a banked payload | Violation. A payload the installation once accepted is refused in another world. |
| The same refusal on a generated payload | `PAYLOAD_GAP` |

Since R1, submission and debts share `eval_step_needs`. So a violation names either an installation defect (for example an override no role can pay) or a lost R1 parity. Either way it should block.

**P3, live equals replay.** At every edge, the live world after the action must equal the replayed child world (`compare_replayed_world`, from the runner). The child is opened by replay, so every batch is verified too.

**Output.** A `telar.explore.v1` JSON report:

- worlds, edges, depth and the budget hit,
- the violations, each with its path as scenario-style steps so it can be pasted as a failing scenario,
- the exemptions and gaps with counts.

The command exits 0 when there is no violation, 1 on a violation, and 2 on bad usage.

## 3. Engine queries (C4), their own PR first

These are read-only queries on `Engine` in telar-core, and the in-memory store. They exist so `telar-scenario` duplicates no engine rule.

- `open_receipts() -> Vec<OpenReceipt { case_id, message, to_role, kind: Read | Answer, delivered_seats, deadline_at: Option<TimestampMs> }>`, with `next_deadline() -> Option<TimestampMs>` derived from it. `delivered_seats` lists only seats still active, the rule `record_read` and seat debts apply, so A4 never reads from a closed seat. explore.rs's actions and clock moves read it instead of its own `Msg` ledger. The ledger stays as the trail-only oracle of E9–E11, because the seeded bugs of E9–E11 corrupt the engine's message record that `open_receipts` reads. A new check, E17, compares `open_receipts` and `next_deadline` with that oracle at every state of the ack world.
- `case_awaited_checks(case_id) -> Vec<AwaitedCheck>`, the per-case form of the world-wide `awaited_checks`.
- `case_debts(case_id)` with viewer none, for A5. It is already public as `Engine::debts`.
- `CasesSpec::effective_role_view(protocol, role)` public beside `effective_ack`. Already on main (22e2645).
- C3: `step_payable_by` refuses a final-target step while children are open. This is query-only, so trails do not change. Already on main (#105).
- `telar_core::trail::MemoryTrailStore`: a public in-memory `TrailStore` beside `ManualClock`. It needs only std and core, so telar-core takes no dependency on telar-store (A4, ADR 0017). It refuses a spec artifact whose hash does not match and a known fact id, and numbers appended rows after the highest stored sequence, so an imported trail with gaps or a later start still replays. explore.rs's `TestStore` becomes this store.

They come first because R3 PR 1 cannot otherwise be written without copying the ledger. Replacing explore.rs's ledger with `open_receipts` proves the query with the existing E1–E16 and mutants.

## 4. PRs, each at most 1,000 lines

| PR | Content | Lines | Proof it ends in |
|---|---|---|---|
| 0, telar-core | Section 3 | ~450 (+620 −170) | `just check`. `just formal` at depth 6 with E1–E16 reached as before (`REACHED`, `ACK_REACHED`, `BLIND_REACHED`), with explore.rs on `open_receipts` and `MemoryTrailStore`. `just formal-mutants`: every mutant still caught. A unit test per query, with a closed case and a withheld receipt. |
| 1a, telar-scenario and telar-cli | Library `explore` module: node = trail, open by replay, A1 with the bank only, A3, A4, A5, P1, P3, the CLI and the report schema | ~750 | Fixture specs in `crates/telar-scenario/tests/fixtures/explore/`, each with a seed scenario (list below). Two seeded mutants of explore itself: P1 ignoring open receipts (the receipt fixture goes red) and A5 turned off (blind-child goes red). `verify` skill journey `scenario explore`. |
| 1b | Payload generator with the built-in ack shape, A2 pass/fail, the P2 classification table, `--strict-payloads` | ~650 | Fixture specs (list below). A mutant that treats every `UNSATISFIED_NEED` as exempt makes `unpayable-override` pass. |
| 2 | A6 availability, A7 message-need sends, exploring from every step of a scenario, world-digest dedup, `--max-states` | ~550 | A fixture where only the away delegate can pay is red in 1b and green in 2. State counts with and without dedup on telar's own scenarios, reported in the PR. |

PR 1a fixtures, with the expected result:

- `zero-part-split`: B2. `STRANDED` in `waiting-parts`.
- `missed-ack-for-lead`: guild T9 P1. Not stranded, because A5 seats `chief`, the role that answers it (ADR 0035).
- `blind-child`: rule C. Not stranded.
- `withheld-brief`: P5. Not stranded.
- `clock-receipt`: not stranded, then the miss.
- `clean`: exit 0.

PR 1b fixtures:

- `unpayable-override` (B1/F4 in a computed form that R2 cannot see): a violation.
- `computed-false`: exempt.
- `validator-generated`: a gap.
- `banked-ack`: ok.

**Does explore.rs move onto the library?** Decided: O1, it does not.

- **O1, decided:** keep explore.rs as the engine's own formal check.
  - It searches hand-built profiles (Base, Acks, Blind) with oracles that R3 lacks: E1–E16 compare against expected outcomes, not just against replay.
  - What the two share is the ledger and the store, and PR 0 removes that duplication.
  - The remaining shared BFS loop is about 100 lines. Moving it would put E1–E16 and 16 mutant patches at risk for no new check.
- **O2:** a PR 3 replaces explore.rs's loop with the library and keeps every profile, the E16 labels and the mutants. Take it only if a second copy of the loop starts drifting.

## 5. ADR

**An installation proves its protocols can move by exploring from its scenarios**

Status: Accepted (with R3 PR 1a).

**Context.** Four of guild T8's six defects were liveness (B1, B2, N2, L1), found by hand in readings. telar's explorer checks "every case can end" only on telar's own test specs. R1 made debts mean payable now, and R2 refuses statically unpayable authorization at admission. Neither can see a world-dependent stranding, such as a split with zero parts.

**Decision.**

1. `telar scenario explore <scenario> --depth N [--max-states M] [--strict-payloads] [plugin flags]` starts from the worlds a scenario reaches. It applies every action the engine's own queries generate: answers to shown debts, observations of awaited checks, advancing to the next deadline, reads, and seating a role that has a payable debt and no eligible seat.
2. It reports three properties:
   - **P1:** no open case lacks every way to move.
   - **P2:** every shown debt, paid with a payload the installation accepted before or a generated valid one, is accepted. The exemptions are a computed check that evaluated false, and a gap in generated payloads.
   - **P3:** every step is equal live and on replay.
3. Plugins run live on each new edge and never on replay. A world is its trail.
4. The command writes no trail outside memory. It is a check, not a runner of real work.

**Consequences.** An installation runs it in CI over its scenarios, and a violation names the path as steps that become a failing scenario. The search is bounded and starts only from worlds the scenarios reach, so a branch that needs specific data stays unexplored unless the scenarios hold a payload for it. explore.rs stays the engine's oracle-based check.

## 6. guild PR

Size: about 200 lines. It lands after telar 1b is pinned.

- **Command:** `just explore` runs `telar scenario explore` with `--plugin guild` (every guild run needs the plugin) over a seed list. That is one scenario per protocol pack that reaches the deepest state, about 15 of the 118 runs. `just check` includes it.
- **CI:** a new parallel job `telar (explore)` at depth 2, with `--max-states 2000` per seed. A nightly or main-push job runs every scenario at depth 3.
- **Gate:** `--strict-payloads` stays off at first. Each gap is turned into a bank entry by adding the payload to a scenario.
- **Measured CI now:** run 46231823086 on guild main took 97 s for the `telar (scenarios)` job. Its 118 scenario runs, including SQLite replay and the plugin, took 32 s, about 0.27 s each with process start. The longest job sets the wall time.
- **Explore cost is not measured yet,** because the command does not exist. My estimate: about 5–15 actions per world, about 10² nodes per seed at depth 2, and in-memory replay in milliseconds, so seconds per seed. PR 1a must report its measured worlds per second on telar's fixtures. The guild PR must report the job time and keep it at or under 90 s, so the parallel job does not extend the wall time.
- **Guild trips:**
  - A send hook that withholds a Brief from the User produces no `STRANDED` (P5).
  - Scenario packs that index steps by position are not affected, because explore reads only the final trail.
  - Guild's T9 P1 (`missed-ack` for `lead`) is not reported as `STRANDED`, because A5 seats the role that answers it (ADR 0035).

## Order

1. PR 0, 1a, 1b and 2, each merged before the next.
2. The guild PR after 1b. A6 and A7 come later, with their own fixtures.

## Limits

- The search is bounded. It catches a case with no way to move, but not a loop that moves forever without ending. Bounds catch those at runtime.
- Worlds start only from the scenarios.
- Payloads are minimal or banked.
- Plugins must be deterministic per call, for P3 to mean anything.
