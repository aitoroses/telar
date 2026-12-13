# Trail

The [trail](../learn/01-why-telar.md#trail) is the append-only SQLite record of everything that ran in an [installation](../learn/01-why-telar.md#installation) (`telar.trail/1`, [ADR 0007](../adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md), [ADR 0017](../adr/0017-the-trail-store-is-its-own-crate-reached-through-the-files-power.md), [ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md)). Its JSON Schema lives in [telar.trail.v1.schema.json](../design/telar.trail.v1.schema.json). Tests hold `Fact::KINDS` in `telar-core` to that schema in both directions.

## Storage and tables

[`telar host`](cli.md#telar-host) stores each installation's trail at `$XDG_DATA_HOME/telar/<name>/trail.sqlite` (default `~/.local/share/telar/<name>/trail.sqlite`). The database contains three `STRICT` append-only tables guarded by `BEFORE UPDATE` and `BEFORE DELETE` triggers. A query also reads the engine's read model ([cases](../learn/01-why-telar.md#case), [debts](../learn/03-roles-seats-and-views.md#debt), `clock`), which is computed from the trail and not stored in it: see [Queries](queries.md#the-read-model).

### spec_artifacts

Stores each adopted installation spec as canonical JCS JSON.

| Column | SQLite type | Constraints | Meaning |
| --- | --- | --- | --- |
| `cases_hash` | `TEXT` | `PRIMARY KEY NOT NULL` | 64-hex SHA-256 of `canonical_json` |
| `canonical_json` | `TEXT` | `NOT NULL` | Canonical JCS text of the spec's cases part |
| `stored_at_ms` | `INTEGER` | `NOT NULL` | Engine clock timestamp in Unix milliseconds |

### rules_artifacts

Stores each adopted set of live rules as canonical JCS JSON. The rules sit outside `cases_hash` and `roster_hash`, and a `rules-adopted` fact names the row in force ([ADR 0009](../adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)). Replay re-hashes each row and refuses a `rules-adopted` whose row is missing or does not match its hash. A trail written before this table existed gets it with its first `rules-adopted`.

| Column | SQLite type | Constraints | Meaning |
| --- | --- | --- | --- |
| `rules_hash` | `TEXT` | `PRIMARY KEY NOT NULL` | 64-hex SHA-256 of `canonical_json` |
| `canonical_json` | `TEXT` | `NOT NULL` | Canonical JCS text of the spec's `rules` object |
| `stored_at_ms` | `INTEGER` | `NOT NULL` | Engine clock timestamp in Unix milliseconds |

### facts

Stores every engine fact in strict append order.

| Column | SQLite type | Constraints | Meaning |
| --- | --- | --- | --- |
| `seq` | `INTEGER` | `PRIMARY KEY AUTOINCREMENT` | Strictly increasing append order starting at `1` |
| `batch_id` | `TEXT` | `NOT NULL` | Shared by all facts written in one engine call (`b-000001`) |
| `id` | `TEXT` | `NOT NULL UNIQUE` | Fact identifier (`f-000001`) |
| `at_ms` | `INTEGER` | `NOT NULL` | Engine clock timestamp in Unix milliseconds |
| `kind` | `TEXT` | `NOT NULL` | One of the fact kinds listed below |
| `case_id` | `TEXT` | nullable | Case identifier (`c-000001`) or `NULL` |
| `spec_version` | `TEXT` | `NOT NULL` FK to `spec_artifacts(cases_hash)` | Spec version in force when the fact was written |
| `source` | `TEXT` | `NOT NULL` | Who supplied the input |
| `ref` | `TEXT` | nullable | Input reference at its source |
| `method` | `TEXT` | `NOT NULL` | How the input reached `telar` |
| `payload` | `TEXT` | `NOT NULL` | JSON object whose shape depends on `kind` |

Four indexes exist on `facts`: `idx_facts_case_seq (case_id, seq)`, `idx_facts_batch_seq (batch_id, seq)`, `idx_facts_kind_seq (kind, seq)`, and the partial index `idx_facts_seat_closed_seat_seq (json_extract(payload, '$.seat_id'), seq) WHERE kind = 'seat-closed'`. On an unmigrated trail created before `idx_facts_seat_closed_seat_seq` existed, read-only closed-seat story lookups stay read-only and fall back to `idx_facts_kind_seq` (zero full-table scans); the first read-write open (such as `telar host` or `telar answer`) creates `idx_facts_seat_closed_seat_seq` automatically so later lookups seek per seat id.

Read-only queries run under `PRAGMA query_only = ON` and read payload fields with `json_extract(payload, '$.field')`. When `trail.sqlite` has a live WAL (`trail.sqlite-shm` exists alongside a nonempty `trail.sqlite-wal`), read-only inspection opens the on-disk file directly without copying `trail.sqlite` into memory. Exception: when `trail.sqlite-wal` is nonempty while `trail.sqlite-shm` is absent (an orphaned WAL left without a live shared-memory index), SQLite cannot read the WAL frames read-only without creating `-shm`, so read-only inspection copies `trail.sqlite` and `trail.sqlite-wal` into a private in-memory snapshot to keep the on-disk trail untouched and sidecar-free.

## Fact kinds

Each row in `facts` uses one of the `Fact::KINDS` values below.

| Kind | `case_id` column | Payload fields |
| --- | --- | --- |
| `spec-adopted` | `NULL` | `previous`, `roster`. Optional: `slots` (map of slot name to adopted positive integer or `{ limit, reserved }` capacity; omitted when empty) |
| `rules-adopted` | `NULL` | `rules` (a `rules_artifacts.rules_hash`) |
| `case-moved` | moved case | `case_id`, `from` (the version the case ran), `to` (the adopted version, also the fact's `spec_version`). See [Case moves](#case-moves) |
| `case-opened` | opened case | `case_id`, `protocol`, `origin` (`external`, `source`, `child-effect`, or `ack-missed`; a `source` origin's `(instance, key)` appears at most once on a trail), `data`. Optional: `parent`, `for_role`, `scope`, `links_bounds`, `tracks_delivery`, `send_origin`, `blind_case_bound` |
| `seat-bound` | bound case for `case` binding, else `NULL` | `seat_id`, `role`, `binding`: the seat's key, the value its role's binding resolved to: `{kind: "case", case_id}`, `{kind: "all"}`, `{kind: "field", field, value}` or `{kind: "ancestor", protocol, case_id}`. A trail written before W68 may hold `{kind: "scope", scope}`, read as `{kind: "field", field: "scope", value: scope}`. Optional: `labels`, `holder`, `identity` |
| `seat-closed` | `NULL` | `seat_id` |
| `role-availability-changed` | `NULL` | `role`, `available`. Optional: `reason` |
| `answer-recorded` | case | `case_id`, `seat_id`, `role`, `shape` (schema name, `bound-resolution`, or `ack`), `payload` |
| `authorization-recorded` | case | `case_id`, `class`, `by_seat`, `by_role`. Optional: `on_behalf_of`, `evidence` (non-empty array of `{ kind, id?, url? }` references cited under `delegatedWithEvidence`; omitted when empty) |
| `message-recorded` | case | `case_id`, `origin` (`direct-seat`, `step-effect`, or `system`), `to_role`, `message_kind`, `payload`, `rendered`. Optional: `from_role` |
| `message-delivered` | case | `case_id`, `message` (fact id), `seat_id`, `attempt` |
| `message-withheld` | case | `case_id`, `message` (fact id), `seat_id`, `attempt`, `reason` |
| `case-data-recorded` | case | `case_id`, `field`, `mode` (`set` or `append`), `value` |
| `bound-limit-reached` | case | `case_id`, `bound` (`inline` or `shared`), `step`, `limit`, `owner_role` |
| `bound-resolved` | case | `case_id`, `bound`, `step`, `resolution` (`hold` or `abort`), `note` |
| `check-observed` | case | `case_id`, `check`, `args`, `ok`. Optional: `hint`, `evidence` (`{ refs?, status?, durationMs?, readings? }`), `method` (`{ kind: "computed", evaluator, invalid_args? }` or `{ kind: "observed", invalid_args: true }`) |
| `step-taken` | case | `case_id`, `step`, `from`, `to`, `visit` |
| `case-closed` | case | `case_id`, `state` |
| `case-cancelled` | case | `case_id`, `reason` |
| `child-ended` | `parent_case_id` | `parent_case_id`, `child_case_id`, `protocol`, `outcome` (`closed` or `cancelled`) |
| `extension-observed` | `NULL` | `step_index`, `point` (`input:` or `hook:`), `input_digest`, and either `extensions` or `error` (`{ code, message }`) |
| `clock-advanced` | `NULL` | `at_ms` |
| `message-read` | case | `case_id`, `message` (fact id), `seat_id` |
| `message-acked` | case | `case_id`, `message` (fact id), `seat_id`, `role`, `payload` |
| `ack-missed` | case | `case_id`, `message` (fact id), `attempt`, `action` (`redeliver` or `open`) |
| `ack-miss-open-refused` | case | `case_id`, `message` (fact id), `attempt`, `code`, `problems` |
| `action-requested` | case | `case_id`, `step`, `action`, `args` |
| `action-completed` | case | `case_id`, `request` (fact id), `action`, `ok`, `output`. Optional: `code`, `evidence` |
| `work-recorded` | `NULL` | `seat_id`, `work_id`, `started_at`, `ended_at`. Optional: `evidence` (no `at` or `durationMs`), `cases` (attributed case ids; omitted when empty), `outcome` (`done`, `asked`, `limited`, or `failed`), `profile`, `session` |
| `case-wait-recorded` | case | `case_id`, `by_seat`, `by_role`, `targets` (non-empty array of `{ kind: "case", case_id }` or `{ kind: "check", check, args }`). Optional: `reason` |
| `case-wait-cleared` | case | `case_id`, `cause` (`settled`, `replaced`, `step-taken`, `spec-moved`, or `bound-limit`) |
| `case-withdrawn` | case | `case_id`, `by_seat`, `by_role`, `reason` |

## Seat labels and holder

A `seat-bound` fact for a [seat](../learn/03-roles-seats-and-views.md#seat) carries two optional maps of string keys to string values:

| Field | Written by | Meaning |
| --- | --- | --- |
| `labels` | the binding | Authority. Each key and value must be one the [role](../learn/02-protocols-and-needs.md#role) declares in `seatLabels`, and an [answer](../learn/02-protocols-and-needs.md#answer) need can require one ([ADR 0029](../adr/0029-a-seat-label-is-a-source-of-authority.md)). It never changes for a seat. |
| `holder` | `telar host`, from each runner report's `holder` and `ref` | Who holds the seat: only the durable identity allowlist (`runner`, `ref`, `provider`, `model`, `effort`, `account`, `runtime`, `thread`, `rotations`, values up to 128 bytes) plus host-managed `relayRefused` goes onto `seat-bound`, keeping every new `seat-bound` payload under 1 KB. `ref` is reserved: the host writes the report's `ref` there, and removes it when the runner ends the thread, so the trail is the one home of each seat's runner ref. `relayRefused` is reserved too: the host writes there the refusals of the report's relayed `answers` ([Runners](runners.md#refusals)). `held` is reserved for [`telar attach`](cli.md#telar-attach): its value is the surface id of a live hold, it is never spilled, and a runner report that sets `holder.held` is refused as reserved ([Holds and `telar attach`](host.md#holds-and-telar-attach)). Any other runner-reported key (poll cursors, turn caches, or oversized identity values) and any optional holder key spilled to stay under 1 KB (including `relayRefused` and `rotations`) is written locally to `seats/<seat>.json` before committing a `seat-bound` fact that drops it, and every holder reader (`powers.read.seats()`, `telar status`, `telar case`, manual seat resolution) reads the merged trail-plus-local view ([Runners](runners.md#shape)). Historical trails whose `seat-bound` facts carry extra keys still replay unchanged. `telar-core` does not interpret the holder, and it grants no authority. |
| `identity` | `telar host`, from each runner report's `identity` | `{ env, value }`: the environment variable a command in the runner's thread reads and its value for this seat. A command with no `TELAR_SEAT` resolves to the active seat whose identity matches its environment ([Runners](runners.md)). |

The holder changes as the runner reports it. A change is a new `seat-bound` fact for the same `seat_id`, with the same `role`, `binding` and `labels` and a different `holder`. The host merges only the identity allowlist onto the trail: a key the report omits keeps its last value, and a poll that changes only local runtime keys writes no `seat-bound` fact.

`seat-bound` may repeat for one seat when its holder changes. A reader attributes a fact to the holder as of that fact (the newest `seat-bound` for the seat with `seq` ≤ the fact's `seq`), never to every `seat-bound` and never to the latest. For example, the model of each answer:

```sql
SELECT a.id, json_extract(a.payload, '$.seat_id') AS seat_id,
       (SELECT json_extract(s.payload, '$.holder.model') FROM facts s
        WHERE s.kind = 'seat-bound'
          AND json_extract(s.payload, '$.seat_id') = json_extract(a.payload, '$.seat_id')
          AND s.seq <= a.seq
        ORDER BY s.seq DESC LIMIT 1) AS model
FROM facts a WHERE a.kind = 'answer-recorded';
```

## Work and its cost

`telar host` writes one `work-recorded` fact for each entry of a runner report's `work` ([ADR 0048](../adr/0048-the-trail-records-who-worked-what-it-cost-and-only-what-changed.md)) and for each turn completed by a [`RuntimePlugin`](runners.md#runtime-plugins) seat ([ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md)). `evidence.readings` holds the named numbers reported for the turn, such as `usd` and `tokens.input` (unknown values are absent, never `0`). `work-recorded` carries `WorkEvidence` (no `at` or `durationMs`; `started_at` and `ended_at` hold the work's times) and optional `outcome` (`done`, `asked`, `limited`, `failed`, or `cancelled`), `profile`, and `session` fields when produced by a runtime-backed seat. The host decides `cancelled` for a turn it sent `session/cancel` to for a [`telar attach --now`](host.md#holds-and-telar-attach), and `done` for a turn it sent `session/cancel` to because its seat ended after recording its own answer ([Turn-mode runtime seats](host.md#turn-mode-runtime-seats)); trails without it replay unchanged. [`telar attach`](cli.md#telar-attach) records the work done in the native session as one `work-recorded` with outcome `done`.

`(seat_id, work_id)` appears at most once on a trail. The host checks the trail, not a list of its own, so the same work reported twice is recorded once, and replay refuses a second `work-recorded` for the same pair. Every case id recorded in `cases` must exist on the trail (replay and live `record_work` refuse unknown case ids); when a runner report supplies an unknown case id, the host drops it before recording so turn telemetry is preserved. For seats not bound to a single case (`all`, `field`, or `ancestor`) on a legacy runner, `telar host` keeps the woken cases of an in-flight turn until that turn's work is recorded and fills empty `work.cases` from them (leaving `cases` empty when no in-flight woken cases exist so views fall back rather than stamping unrelated cases); `cases` is omitted on the wire when empty (including for case-bound legacy runner seats), keeping legacy trails byte-identical. For multi-case runtime-backed turns (`RuntimePlugin`, including ACP), `telar host` computes `work.cases` after the turn completes by unioning the woken non-standing owed debt cases and actionable unread-message cases (falling back to standing cases only for standby turns) with every case on which the seat wrote a seat-authored case fact during the turn—leaving untouched standing debts out while including any standing case the turn actually answered or acted on.

When computing case cost, turns attribute to cases in order: (1) a case-bound seat (`binding.kind = "case"`) attributes every turn to its bound case; (2) otherwise, explicit non-empty `cases` on `work-recorded` wins; (3) otherwise, legacy and unset turns infer target cases from seat-authored case facts (`answer-recorded`, seat-sent `message-recorded`, `message-read`, `message-acked`, `case-wait-recorded`, `case-withdrawn`, and seat-provenanced `case-opened`) inside `[started_at, ended_at + 60s]`; (4) if still empty, an `ancestor`-bound seat falls back to its `binding.case_id`. When a turn attributes to multiple cases, its per-turn `usd` (`readingsScope: "turn"`) splits evenly across those cases so per-case shares sum to the turn cost without rewriting any trail fact. For example, the usd of each case and model, from case-bound seats:

```sql
SELECT json_extract(s.payload, '$.binding.case_id') AS "case",
       json_extract(s.payload, '$.holder.model') AS model,
       SUM(json_extract(w.payload, '$.evidence.readings.usd')) AS usd
FROM facts w JOIN facts s ON s.seq = (
  SELECT MAX(b.seq) FROM facts b
  WHERE b.kind = 'seat-bound' AND b.seq <= w.seq
    AND json_extract(b.payload, '$.seat_id') = json_extract(w.payload, '$.seat_id'))
WHERE w.kind = 'work-recorded' AND json_extract(s.payload, '$.binding.kind') = 'case'
GROUP BY 1, 2;
```

A scenario plays a fake runner with the `runner-report` input, `{ "kind": "runner-report", "seat": "$s", "report": { "ref", "state", "holder"?, "work"? } }`, which the scenario runner applies the same way the host does.

## World evidence and readings

`check-observed`, `action-completed`, and `work-recorded` share one `evidence` shape (`work-recorded` uses `WorkEvidence`, omitting `at` and `durationMs` because it carries `started_at` and `ended_at`):

| Field | Type | Meaning |
| --- | --- | --- |
| `at` | canonical UTC string (`YYYY-MM-DDTHH:MM:SS.sssZ`) | World time of the observation or action completion (observers and actions only; non-canonical spellings are refused) |
| `refs` | `Array<{ kind, id?, url? }>` | External references backing the world call (such as GitHub check-run `id` and `url`, or checked `http` `url`) |
| `status` | integer (`100..=599`) | Observed HTTP status code |
| `durationMs` | integer (`>= 0`) | Duration in milliseconds (observers and host-measured actions only) |
| `readings` | `Record<string, number>` | Named exact JSON numbers; unknown values are absent, never `0` |
| `readingsScope` | `"turn"` | Work only, and only beside non-empty `readings` without `durationMs`: the readings cover only this work item. Work without it may carry a runner's cumulative totals. Observer and action evidence refuse it |

The shared readings vocabulary across world evidence uses `tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `tokens.cacheWrite1h` (the 1-hour subset of `tokens.cacheWrite`), `usd`, and installation-defined measure names. `durationMs` is not a reading key: duration lives in `evidence.durationMs` (observers and actions) or `started_at`/`ended_at` (work). Legacy trails with top-level `work-recorded.readings` or `readings.durationMs` replay cleanly (`readings.durationMs` maps to `evidence.durationMs` on `check-observed` and is dropped on `work-recorded`).

## Case moves

A `case-moved` fact moves one open case from the spec version it ran (`from`) to the adopted version (`to`) ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)). Both [`telar update`](cli.md#telar-update) (when a trail exists) and [`telar host`](cli.md#telar-host) move every open case whose move is total to a fixed point (including chained parent and child moves) in the same trail transaction as adoption, and take in the same batch any automatic step a move enables. A move is written only when it is total:

| Condition | Reason shown when it fails |
| --- | --- |
| The case is open | `the case is not open` |
| No pending bound, action or effect | `the case has a pending bound, action or effect` |
| Its protocol exists in the adopted spec | `protocol <p> is gone from the adopted spec` |
| Its current state exists in the adopted protocol | `state <s> is gone from the adopted protocol` |
| Its current state is not final in the adopted protocol | `state <s> is final in the adopted protocol` |
| Its data validates against the adopted schema | `data invalid under the adopted schema: <problems>` |
| Every protocol a children need of its outgoing steps names exists | `a need names protocol <p>, gone from the adopted spec` |
| Every open message's kind exists | `open message kind <k> is gone from the adopted spec` |
| Every open or withheld receipt keeps its acknowledgement | `the acknowledgement of open message kind <k> changes in the adopted spec` |
| Its `for_role` exists | `role <r> is gone from the adopted spec` |
| It still fits its open parent | `the adopted protocol does not fit parent <c>` |
| Each open child still fits it | `open child <c> does not fit the adopted protocol` |
| Every answer at its state resolves to an adopted step | `an answer of role <r> resolves to no adopted step` |
| Every check its outgoing steps need is declared, its arguments resolve from the case data alone (no unset `$field`, no `$answer`), and they validate | `check <c> args do not resolve under the adopted spec` |

Replay re-checks each condition and refuses a `case-moved` whose `from` is not the case's version or whose `to` is not the adopted version. A move keeps the case's bound counts, locked and reached bounds and rule version, recomputes its bound limits from the adopted protocol, and clears its recorded check observations.

Before moving a case, [`telar update`](cli.md#telar-update) and [`telar host`](cli.md#telar-host) ask the installation's observers to admit the checks the moved case would await. A refusal keeps the case on its version, and the reason is recorded in the home state file `case-pins.json`. Replay does not repeat that gate. `telar host` retries pinned cases on every pass. [`telar check`](cli.md#telar-check) previews pending moves with the same observer gate, and [`telar status`](cli.md#telar-status) lists the pinned cases.

### Upcasts

A case whose data fails the adopted schema, for example because the adopted schema adds a required field, moves only when its adopted protocol names an [upcaster](upcasters.md). Without one it stays pinned with `data invalid under the adopted schema`. A case whose data already validates moves without calling it.

The upcaster returns the case's new data, and the move then holds two rules:

1. The upcast may change only the top-level fields that fail the adopted schema under the old data. Fields are compared by JSON value, so `1e0` and `1` are equal, and a field equal in value keeps its stored form. A change to any other field keeps the case pinned with `upcaster <id> changes field <f>, which the adopted schema accepts`.
2. Every condition in the table above runs on the upcast data. Data that still fails keeps the case pinned.

A failing upcaster keeps the case pinned with `upcaster <id> failed: <message>`, and the host records that reason in `case-pins.json`. A move with an upcast records it on the fact as `upcast: { upcaster, data }`, where `data` is the data the case holds after the move. Replay applies the recorded data, re-checks both rules and every condition, and never runs the upcaster.

## Versioning

Adding a fact kind or an optional payload field keeps `telar.trail/1`. Removing or renaming a table, column, fact kind, or payload field requires `telar.trail/2`.

## Example

After running the installation in [Actions](actions.md) with [`telar host`](cli.md#telar-host) `--once`, replay the trail with [`telar replay`](cli.md#telar-replay) to verify every fact:

```sh
telar replay
```

```text
REPLAY_OK action-demo (/Users/.../.local/share/telar/action-demo/trail.sqlite): 1 cases, 6 entries
```

Inspect the stored facts and spec artifact with `sqlite3`:

```sh
sqlite3 -readonly -list "$HOME/.local/share/telar/action-demo/trail.sqlite" \
  "SELECT seq, id, kind, COALESCE(case_id, 'null'), source, method FROM facts ORDER BY seq;"
```

```text
1|f-000001|clock-advanced|null|engine|clock
2|f-000002|case-opened|c-000001|engine|open
3|f-000003|step-taken|c-000001|engine|step
4|f-000004|action-requested|c-000001|engine|effect:call-action
5|f-000005|case-closed|c-000001|engine|close
6|f-000006|action-completed|c-000001|engine|action-completed
```

```sh
sqlite3 -readonly -list "$HOME/.local/share/telar/action-demo/trail.sqlite" \
  "SELECT cases_hash, length(canonical_json) FROM spec_artifacts;"
```

```text
2301cae8db374f65207a82a4ccf0c7f4d57fcb59bb85cd954c33753760e2cb46|1031
```
