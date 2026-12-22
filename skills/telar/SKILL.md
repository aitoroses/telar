---
name: telar
description: Drive a live telar installation with the telar CLI. `telar show` prints a seat's debts, waiting cases, optional steps and unread messages, `telar status` prints the case-centred `telar.status/2` view (`your turn`, `stuck`, `running`, `waiting`), `telar read` marks a message read, `telar answer` prints a debt's draft, checks it and pays it, and `telar replay` checks the trail. Use when you hold a `TELAR_SEAT` and must find and pay your debts, when you run the host of an installation, or when you inspect its trail.
---

# Drive a live telar trail

## Words

These are [GLOSSARY.md](https://github.com/aitoroses/telar/blob/main/GLOSSARY.md) words.

- **Trail**: the append-only record of everything that happened, one SQLite file. It is the only state.
- **Spec**: the installation's roles, classes, protocols and checks. It is installed into the trail once.
- **Case**: one piece of work with one outcome. Its state follows from its protocol and the trail.
- **Seat**: a credential to answer for a role on a case, a scope or the whole installation.
- **Debt**: what a role owes now on a case, and the shape of the answer.
- **Delivery**: the fact that a message reached a seat, or was withheld from it by the send hook.

Every verb finds the trail from its context, replays it, does one thing and exits. A verb finds its instance from any directory by the rule in [Instance resolution](https://github.com/aitoroses/telar/blob/main/docs/reference/cli.md#instance-resolution). `telar context` prints which one it found and by which rule. With `TELAR_SEAT` set, a verb acts as that seat (a cooperative CLI view convention, not OS process authentication; see [docs/reference/host.md](https://github.com/aitoroses/telar/blob/main/docs/reference/host.md#multi-instance-supervision-pause-and-resume) for cross-instance rules). Without `TELAR_SEAT`, a verb acts as the installation's host. No verb takes a trail, spec or plugin flag. The engine decides every step. Read state only through `telar show`, `telar status` or `telar query`, and change it only through the verbs below. Never open the trail file in any other way.

## Host verbs

Run these with no `TELAR_SEAT` (or from an active `view: "all"` seat for cross-instance `status`, `check`, `query`, `pause`, and `resume`), from under the directory of `telar.config.ts`, with `-i <installation>`, or after `telar use <installation>`.

`telar host [--all] [--once]` runs one installation, or with `--all` supervises every non-paused registered installation in one loop (see [docs/reference/host.md](https://github.com/aitoroses/telar/blob/main/docs/reference/host.md)). `telar init`, `telar check` and `telar host` register an installation paused, and `telar resume [instance]` is the one way to let `telar host --all` run it. An active registration is never repointed at another checkout (`INSTANCE_ELSEWHERE`); see [Registration](https://github.com/aitoroses/telar/blob/main/docs/reference/cli.md#registration). `telar pause [instance]` and `telar resume [instance]` toggle paused state in `host.json`. `telar check [--all] [--json]` validates one installation's `telar.config.ts` and lock, or with `--all` checks every non-paused registered instance in one shot. `--once` runs one pass and prints nothing. Each instance holds its own `host.lock`, so a second single-instance host is refused with `HOST_RUNNING`.

1. Show the case-centred status view. Bare `telar` and `telar status` render `telar.status/2` ([format](https://github.com/aitoroses/telar/blob/main/docs/reference/cli.md#telar-status), [schema](https://github.com/aitoroses/telar/blob/main/docs/design/telar.status.v2.schema.json)): instance liveness (`ok`, `stale`, `stopped`, `paused`, `error`), followed by open cases grouped into `your turn`, `stuck`, `running`, `waiting`, and `idle`. Waiting cases that share prerequisites appear together, and multiple idle cases appear as a count. Run `telar status --all-cases` for every individual wait and idle case. Pass `--all` for every registered instance, `--since <dur|date>` to count opened/closed/cancelled cases since a cutoff, `--check` to exit `1` if anything is stuck or failing, `--watch` to redraw live on trail/state changes (NDJSON with `--json`), and `--json` for the `telar.status/2` JSON document. `telar cases --watch` and `telar case <id> --watch` (exiting `0` when the case ends) follow the same file-watch NDJSON contract. Enable shell tab completion with `telar completion zsh|bash|fish`. Run `telar query --all <name> [args]` to run a declared query across all registered instances.

   ```sh
   telar status --json
   ```

   - `instances`: each inspected instance's `name`, `host` state, `telarVersion`, `installName`/`installVersion`, `lastPassAt`/`lastPassAgeMs`, optional `hint`, `error`, `unobservable`, `checkErrors`, `seatKeyErrors`, `pinned`, `rotatedSeats`, and `--check` `checks`.
   - `yourTurn`: open cases actionable by a manual role, each with `question` and optional `link`/`linkLabel` (rendered as one plain line in text and omitted when empty).
   - `stuck`: open cases stuck on a seat/role (with `reason` and optional `lastReply`) or on a broken gate (`[gate broken]`, `gate broken (<check> <args>): <reason>`, covering explicit `unobservable` verdicts immediately and observer errors that repeat on two consecutive passes).
   - `running`: open cases actionable by an automated role.
   - `waiting`: open cases waiting on another case, check ("not yet", or `(retrying after <SAFE_CODE>)` after a single first-pass observer error before the next pass retries), slot, child, or deadline, each with its exact `missing` reason.
   - `since` (`--since` only): `opened`, `closed`, and `cancelled` counts since the cutoff.

2. Check that the trail replays to the same world.

   ```sh
   telar replay
   ```

   It prints `REPLAY_OK <installation> (<trail>): <n> cases, <n> entries`, or a refusal. `telar replay` also works under `TELAR_SEAT`.

`telar explore --depth <n> [--max-states <m>]` explores every world the installation's scenarios reach and prints one `telar.explore.v1` report per scenario, one per line. It exits 1 on a violation and 2 on bad usage or a scenario that does not pass.

## Seat verbs

The host gives your seat `TELAR_SEAT`. Every verb below reads it. If `TELAR_SEAT` is not set, a verb acts as the seat whose runner declared an identity that this environment matches (for example `BB_THREAD_ID`). If several seats match, it refuses with `AMBIGUOUS_SEAT`.

1. Show your view ([format and schema](https://github.com/aitoroses/telar/blob/main/docs/reference/cli.md#telar-show)).

   ```sh
   telar show
   ```

   By default `telar show` prints compact text grouped into `your turn` (what you owe, declared brief fields and sections, and unread messages), `waiting (do nothing; you will be woken)` (open waiting cases for your seat), and `you can also` (optional steps), or `nothing waits on <role> <seat> in <instance>`. Pass `--full` for guides, visible cases (without full `data`), all waiting cases, and untruncated fields; pass `--watch --json` to stream one NDJSON line each time `digest` changes; pass `--json` for the `telar.show/2` JSON document ([schema](https://github.com/aitoroses/telar/blob/main/docs/design/telar.show.v2.schema.json)):

   - `debts`: what you owe now, each with `case`, `shape`, `title`, declared `fields`, `sections`, `command`, `dryRunCommand`, and `guideBytes` (`guide` with `--full`). A debt with `message` is an ack on that message.
   - `waiting`: open cases for this seat that are waiting ("not yet", `stuck: false` — do nothing; you will be woken; a single first-pass observer error stays `waiting` with `(retrying after <SAFE_CODE>)` and retries on the next pass) or stranded on a broken gate (`stuck: true`, rendered under `stuck` with `[gate broken]` and accompanied by an unread `stuck-notice` delivered to the escalation role on an explicit `unobservable` verdict or two consecutive failing passes). For CI checks, distinguish a broken gate (`stuck: true`, `[gate broken]`, repeated observer error or explicit `unobservable`) from a stale PR merge ref (`check-observed` `ok: false`, not `[gate broken]`, where a close/reopen ran an outdated `refs/pull/<n>/merge` predating a workflow fix on `main`; rebase or push to the PR branch to regenerate the merge ref).
   - `optionalSteps`: optional steps and `withdraw` moves you may take now, each with its `command`.
   - `unread`: unread delivered messages, each with `message`, `case`, `kind`, `text`, and `command`. When a check answers `unobservable` or errors on two consecutive passes, the host delivers a deduplicated `stuck-notice` naming the case, check, and safe fault code or category (`gate broken (<check>): <reason>`) in that pass.
   - `replies` (omitted when empty): answers the User gave with `telar reply` to this seat's `telar ask` questions, each with `id`, `askId`, `question` and `answer`. Only the seat that asked sees them.
   - `digest`: SHA-256 hash over `debts`, `unread` and unread reply ids only (stable across waiting-case and optional-step changes).
   - `cases` and `guide` (`--full` only): the cases visible under your view (without full `data`) and your seat guide. Use `telar case <id> --data` when you need full case data.

2. Read each message under `unread`. The receipt is followed by the full message. If the output was cut off, repeat the command with the same message id. For a reply under `replies`, read the answer in `telar show --full` before recording the read. Replies can only be marked read once.

   ```sh
   telar read "$MESSAGE"
   ```

3. For each debt, print its draft. For an ack debt, name the message instead of the case.

   ```sh
   telar answer "$CASE" > answer.json
   ```

   The `telar.draft/1` document holds the instructions and an `answer` skeleton. Do the work, then fill `answer`. When the debt allows several variants, set the tag to one of its `variants`.

4. Check the draft until it prints `{"ok":true,"fields":[]}`. It writes nothing.

   ```sh
   telar answer "$CASE" answer.json --dry-run
   ```

5. Submit it, then show your view again, because your debts changed.

   ```sh
   telar answer "$CASE" answer.json
   ```

To tell a role on a case something, write `{"to": <role>, "kind": <message kind>, "payload": {...}}` to a file and run `telar send <case> <file>`. It reaches whichever seat holds that role, through every rotation of its thread, so never reach a seat by its thread id. It prints `SENT <message> to <role> on <case>`, then `DELIVERED <seat>` or `WITHHELD <seat>` (the send hook declined it) per seat, or `PENDING` until a seat binds. With no seat, add `--as <role>` with a role that seating marks `manual: true`. `--dry-run` writes nothing.

To declare that an open case waits on another open case or an observed check, run `telar wait <case> --on <case-id>...` or `telar wait <case> --check <name> [--args <json>]` (with optional `--reason <text>`, `--as <role>`, and `--dry-run`). It prints `WAITING <case>` (or `DRY_RUN <case>`). Wait cycles are refused with `WAIT_CYCLE`; the wait clears automatically when all targets settle, or when a step or move is taken on the case.

To withdraw an open case when its protocol declares `withdraw`, run `telar withdraw <case> [--reason <text>] [--as <role>] [--dry-run]`. It prints `WITHDRAWN <case>` and runs the protocol's declared cleanup effects and open-descendant cancellation.

## Plugins

The installation that `telar.config.ts` imports is the only plugin. A seat verb loads it from the configuration directory the host recorded in the home. When the spec declares a send hook, `answer` runs it on the draft and on the submitted file. A `WARNING: plugin shutdown failed` line on stderr does not change the verb's result.

## Refusals

A refusal exits 1 and prints `error: <message> (<CODE>)` on stdout, then `  try: <fix>` when it has a fix ([format](https://github.com/aitoroses/telar/blob/main/docs/reference/cli.md#output-refusals-and-exit-codes)). Field problems are the exception: `answer` prints `{"ok":false,"fields":[...]}` on stdout, each with `path`, `code`, `message` and `fix`. Fix each field and check again.

| Code | Meaning | Do |
|---|---|---|
| `DEBT_NOT_OPEN` | The debt is paid, gone, or never was yours. | Show again and pay what is listed. |
| `SEND_DENIED` | The send hook refused the draft's text. | Change what the hook named and draft again. |
| `PLUGIN_REQUIRED` | The spec has a send hook and the installation does not fill it. | Stop and tell the host. |
| `INVALID_DRAFT` | The answer file is not a JSON object or a `telar.draft/1` document. | Print the draft again and edit only `answer`. |
| `INVALID_SEAT`, `INVALID_CASE`, `INVALID_MESSAGE` | An id is malformed. | Copy the id from `show`. |
| `UNKNOWN_SEAT` | No seat has that id, or its installation has no trail on this machine. | Use the `TELAR_SEAT` the host gave you. |
| `SENDER_REQUIRED`, `NOT_A_MANUAL_ROLE`, `SENDER_CONFLICT` | `send`, `wait`, or `withdraw` has no sender, `--as` names a role a runner seats, or `--as` sits beside a seat. | With no seat, pass `--as` with a manual role the fix names. Under a seat, drop `--as`. |
| `WAIT_CYCLE` | `wait` would introduce a cycle in the wait-for graph. | Wait only on cases that do not transitively wait on this case. |
| `INVALID_WAIT`, `INVALID_CHECK`, `INVALID_CHECK_ARGS` | `wait` has no target, duplicate targets, an ended or unknown case, a non-observed or already-passed check, or malformed `--args` JSON. | Pass open case ids or observed checks with valid JSON object args. |
| `WITHDRAW_NOT_ALLOWED`, `WITHDRAW_NOT_ALLOWED_IN_STATE`, `INVALID_CANCEL` | The protocol does not declare `withdraw`, the case is not in a state listed in `withdraw.states`, or `--reason` is empty. | Follow the guide in the refusal message. |
| `INVALID_SINCE` | `--since` is not a valid duration (`1h`, `7d`) or ISO-8601 date (`2026-01-01`). | Pass a valid duration or date. |
| `UNKNOWN_ROLE` | `send` names a role the spec does not declare. | Use a role from the spec. |
| `UNKNOWN_MESSAGE` | The message was never sent to your seat. | Read only messages your view lists. |
| `MESSAGE_NOT_DELIVERED` | The message was withheld from your seat. | Nothing to read. Wait for a redelivery. |
| `WRONG_ROLE`, `WRONG_SEAT_LABEL`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED` | This seat cannot answer here. | Stop and tell the host. |
| `BOUND_REACHED` | The step's bound is at its limit. On `answer`, the first refusal records `bound-limit-reached` on the trail (`--dry-run` writes nothing). | If `--dry-run` returned it, submit the draft to record the limit. Then show again: `show` drops the exhausted step and lists the step the bound opens (or `Hold`/`Abort` for the `onLimit` role). |
| `CASE_NOT_OPEN`, `UNSATISFIED_NEED`, `OPEN_CHILDREN_REMAIN`, `UNAUTHORIZED_CLASS` | The step cannot be taken now. | Show again. The debt is no longer listed. |
| `NO_TRAIL` | The installation has no trail on this machine yet. | Run `telar host` first. |
| `NO_SEAT` | `show` or `read` ran with no seat. | Set the `TELAR_SEAT` the host gave you. For the host view, run `telar status`. |
| `STATUS_NEEDS_HOST` | A seat asked for the host view, which reads every case. | Use `telar show` for your own view. |
| `INSTANCE_ELSEWHERE` | `telar init`, `telar check` or `telar host` ran in a checkout other than the `configDir` of an active registration with the same name. | Run `telar pause <instance>`, then `telar check` here to move it to this checkout, or give this installation another name. |
| `SEAT_VIEW_REFUSED` | A seat asked for cross-instance access outside its view, a disallowed foreign-instance verb, `telar host` supervision, or `telar retire`. | Run `telar host` or foreign-instance mutating verbs without `TELAR_SEAT`; cross-instance `status`, `check`, `query`, `pause`, and `resume` require an active `view: "all"` seat or no `TELAR_SEAT`. |
| `HOST_RUNNING` | Another `telar host` holds this installation's `host.lock`. | Read it with `telar status`. Stop that host before starting another. |
| `RETIRE_HOME_OVERLAP` | `telar retire` would move the trail, the state directory or the checkout, because the instance's config home lies on the way to it by any spelling, or is itself a symlink. Nothing changed. | Keep `XDG_CONFIG_HOME` apart from `XDG_DATA_HOME`, `XDG_STATE_HOME` and the config checkout, make the config home a real directory, then run `telar retire <instance>` again. |
| `RETIRE_SEATS_OPEN` | `telar retire` could not end every seat, because a runner's `end` failed. The instance stays paused and registered. | Fix the runner `end` shown above it and run `telar retire <instance>` again. |
| `NO_INSTANCE`, `NO_CONFIG`, `UNKNOWN_INSTANCE`, `INVALID_CONTEXT` | No instance, or no configuration directory, resolves from here, or `telar use` names an instance with no home on this machine. | Follow the refusal's fix. |
| `READ_ERROR`, `TRAIL_ERROR`, `REPLAY_ERROR`, `REPLAY_FAILED`, `INTERNAL` | A file or the trail cannot be read or written. | Stop and report the full line. |

Any other code comes from the engine and names a wrong host input or spec. Report the full line.
