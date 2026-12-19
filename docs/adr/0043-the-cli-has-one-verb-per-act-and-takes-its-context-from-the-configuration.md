# ADR 0043: The CLI has one verb per act and takes its context from the configuration

## Status

Amended. User, 2026-11-29. Built verb by verb; until each lands, `telar --help` and skills/telar describe the verbs the binary has.

[ADR 0091](0091-status-summarizes-dependent-cases.md) amends the default status text and adds `--all-cases` for the complete list.

## Decision

The context comes from `telar.config.ts` in the working directory, the installation's home, and `TELAR_SEAT`. No verb takes a flag for the trail, the spec, the installation or a plugin.

| Who | Verb | Act |
|---|---|---|
| Operator | `telar interview <seat> <work> <question> [--json]` | Ask a closed session one question in isolation ([ADR 0095](0095-isolated-interviews.md)) |
| Team | `telar init <installation>` | Writes a starting `telar.config.ts`, `telar.lock` and `tsconfig.json` |
| Team, CI | `telar check` | Locks the imports, checks the types, runs the installation's admission and telar's admission of the generated spec, runs the installation's pack against this configuration on a fake world, and replays |
| Operator | `telar check` | Verifies `telar.lock`, types, spec admission, scenarios, and open-case compatibility against an existing trail (printing any version delta) (amended 2026-12-01, D2; replaces `telar adopt`) |
| Operator | `telar host [--once]` | Runs the installation, and creates its home on the first run |
| Operator | `telar retire <instance>` | Ends every seat through the runner's `end`, unregisters the instance into `_archive` and keeps its trail (amended 2026-12-05, [ADR 0055](0055-telar-retire-ends-an-installation-and-keeps-its-trail.md)) |
| Operator | `telar upgrade <version>` | Installs a telar release after checking and replaying every instance with it; a running host re-executes the new binary (amended 2026-12-05, [ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md)) |
| Operator | `telar attach <seat> [--now] [--surface <id>]` | Holds an active seat on the trail, attaches interactively through a surface plugin (waiting for an active turn, or cancelling it with `--now`), records the attached work and its cost, and releases automatically on exit (amended 2026-12-12, [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md)) |
| Operator | `telar status` with `--surface <id> [--watch]` | Prints one instance's inbox as a declared surface plugin projects it, read-only; refused under `TELAR_SEAT` (amended 2026-12-13, [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md)) |
| Seat | `telar show` | The seat's debts, cases and messages (`telar.show/1`). With no `TELAR_SEAT`, it shows the host view |
| Operator | `telar show <query>` | Runs a query the installation declares ([ADR 0038](0038-telar-runs-the-queries-an-installation-declares.md)) read-only on the home's trail and prints its decoded rows. Refused under `TELAR_SEAT`, because a query reads every case |
| Seat | `telar read <message>` | Prints the message and records the read. With the id of an unread reply to the seat's own question, it records that reply read (amended 2026-12-12, [ADR 0072](0072-telar-ask-amends-the-verb-set.md)) |
| Seat | `telar answer <case> [file]` | With no file, prints the draft. With a file, checks and submits. `--dry-run` only checks |
| Seat | `telar send <case> <file>` | Sends the file's message to a role on the case. With no seat, `--as <role>` names a manual role. `--dry-run` writes nothing (amended 2026-12-05, [ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md)) |
| Seat | `telar wait <case> [--on <case>...] [--check <id> --args <json>]` | Declares that an open case waits on open cases or observed checks, rejecting cycles and clearing automatically when settled (amended 2026-12-09, [ADR 0068](0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)) |
| Seat | `telar withdraw <case> [--reason <text>]` | Withdraws an open case under the protocol's `withdraw` rule, running declared cleanup effects and cancelling open descendants (amended 2026-12-09, [ADR 0068](0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)) |
| Seat | `telar ask <question> [--file <path>] [--json]` | Records a question from the active seat on the trail, ends its active runtime turn as `asked`, and surfaces the question in the User's inbox (amended 2026-12-12, [ADR 0072](0072-telar-ask-amends-the-verb-set.md)) |
| Operator | `telar reply <question> <answer> [--file <path>] [--json]` | Answers an open question by its fact id: resolves exactly that question and delivers the answer to the seat that asked, in one trail write. Refused under `TELAR_SEAT` (amended 2026-12-12, [ADR 0072](0072-telar-ask-amends-the-verb-set.md)) |
| Author | `telar build <module.mjs> <types.d.mts> [--out <dir>]` | Packs and verifies the installation into `<name>.telar.json` (`telar.bundle/1`, [docs/design/telar.bundle.v1.schema.json](../design/telar.bundle.v1.schema.json)). It embeds no bundler: the npm package `telar` makes the module |
| Author, debug | `telar test`, `telar replay`, `telar explore` | Scenarios, replay and exploration |

A terminal gets a rendered view, and a pipe gets JSON (replaced 2026-12-07, [ADR 0066](0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md)). A refusal is `{"code","message","fix"}`. The skill's table of codes is generated from the code list.

## Consequences

- Deleted as each verb lands: `--plugin`, `--exec`, `--arg`, `--trail`, `--spec`, `--installation` and `--json`; the `draft` and `check` verbs; the `scenario` namespace; and `apply` as a user verb.
- [ADR 0036](0036-a-trail-shows-each-seat-and-its-host-only-what-the-engine-queries-return.md) §7 is deleted when `--plugin` leaves.

## Amended

[ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) amends the verbs: `telar show` is always the seat view and `telar status` is the host view, and both read the trail directly. `telar use` and `telar context` set and print the active instance, `telar update` rewrites the lock, `telar query <name> [args]` replaces `telar show <query>`, and `telar build` writes the bundle. The context comes from `TELAR_SEAT`, the runner's identity, `telar.config.ts` walking up, or `telar use`, and a person without a seat may pass `--seat`.

[ADR 0055](0055-telar-retire-ends-an-installation-and-keeps-its-trail.md) adds `telar retire <instance>`, the inverse of registering an instance on a machine.

[ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) adds `telar send <case> <file>`, a Seat verb that sends a message to a role on a case, and its manual-role sender (`--as`). It also adds `telar upgrade <version>`, the one install path for a telar release.

[ADR 0059](0059-a-registration-starts-paused-and-only-resume-lets-the-host-run-it.md) makes `telar resume <instance>` the one way to let `telar host --all` run a new registration, and has `telar init`, `telar check` and `telar host` refuse to repoint an active one (`INSTANCE_ELSEWHERE`).

[ADR 0064](0064-telar-status-prints-text-by-default.md) changes the output rule for `telar status`: it prints a text view on a terminal and on a pipe, and JSON only with `--json`.

2026-12-07, [ADR 0066](0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md): context resolution stays as decided here. The rule "a terminal gets a rendered view, and a pipe gets JSON" is replaced: text is the default everywhere and `--json` picks the document. The verbs gain `telar cases` and `telar case`, `telar show` prints `telar.show/2`, and a refusal goes to stdout in the command's format with exit codes 0, 1 and 2.

2026-12-09, [ADR 0068](0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md): adds Seat verbs `telar wait` (engine-native wait-for with cycle rejection and auto-clear) and `telar withdraw` (protocol-level withdraw with cleanup effects and descendant cancellation).

2026-12-12, [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md): extends `telar.config.ts` seating with per-role `profile` and `mode` (`turn` default) validated by `telar check` against declared `RuntimePlugin` runtimes alongside legacy runners.

2026-12-12, [ADR 0072](0072-telar-ask-amends-the-verb-set.md): adds Seat verb `telar ask <question>` (or `--file <path>`), recording the question on the trail so the host cancels any active ACP turn as `asked` and surfaces the question in the User's inbox.

2026-12-12, [ADR 0072](0072-telar-ask-amends-the-verb-set.md) §§4–6 (telar#544): adds Operator verb `telar reply <question> <answer>`, which resolves one open question and delivers its answer to the asking seat. `telar read` also consumes that answer. A question stays open until its reply or its seat's close, whatever turns the seat finishes in between.

2026-12-12, [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md): adds Operator verb `telar attach <seat> [--now] [--surface <id>]`, the surface plugin port with the terminal surface as its default, trail-recorded held state with automatic release on exit, and `surfaces` validation in `telar check`.

2026-12-13, [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md): adds the `--surface <id> [--watch]` Operator mode of `telar status`, which prints one instance's inbox through the installation's surface plugin and never falls back to `--all`.

2026-12-13, [ADR 0087](0087-native-conversation-surface-contract.md): `telar attach` refuses a conversation surface with `ATTACH_UNSUPPORTED` before any hold, with or without `--now`, until the capability is active. No verb or flag is added.

2026-12-14, [ADR 0089](0089-the-operator-provisions-conversation-keys-and-the-host-authenticates-each-connection.md): a process also takes `TELAR_CONVERSATION_CREDENTIALS`, the directory of the conversation keys the operator provisioned for it. It adds no verb or flag, and a seat context never opens it.
