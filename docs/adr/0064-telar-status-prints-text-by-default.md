# ADR 0064: telar status prints text by default

## Status

Accepted. 2026-12-07, outcome c-000510 (design f-018399, accepted by the lead in f-018416). Amends the output rule of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) for `telar status`, and §7 and the holder-thread consequence of [ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md).

## Context

On 2026-12-07 the User ran `telar status` through a pipe and got about 20 KB of JSON with every seat holder's internals. With no instance chosen it fell back to `--all`, and on a pipe `--all` printed JSON. The User could not tell what waited on them, nor which guild version each installation ran. The counts mixed kinds: a `waitingDebts` of 11 was 5 standing debts of one seat, the same 5 of another, and 1 real debt.

## Decision

1. **Text is the default on a TTY and on a pipe.** `telar status` and `telar status --all` print a text view unless `--json` is given. `--json` prints exactly the documents they printed before: the `telar.show/1` host view, and `{ "instances": [...] }` for `--all`. The `--all` table is deleted; `--all` prints the same text view, one block per instance, blocks separated by a blank line.
2. **One block per instance, in a fixed order.** The header names the instance, its host state and the telar version of its last pass, and the CLI's own version when it differs. Then the `telar.lock` imports with `github:` dropped, the last host error when there is one, stuck seats and deadlocked cases (only when there are any), what waits on you, and what is working now. The text view shows no holder field except a stuck seat's thread. Awaited checks, open receipts and unread messages stay in `--json`.
3. **"Waiting on you" is decided by the seat's holder, not by a role.** It lists the waiting debts that are not standing and that seats held by the `manual` runner owe. Their standing debts appear only as a `+ N standing` count. telar does not name an installation's roles.
4. **A deadlocked case is `telar explore`'s stranded case.** telar-scenario exports `stranded_cases`, and both `telar explore` and `telar status` use that one rule.
5. **`telar status` stays read-only.** It takes no lock and writes nothing to the trail or the home.

## Consequences

- A consumer that parses `telar status` output passes `--json`. telar's own tests and packages do so in the same change. guild switches `verify-guide.sh` and `tests/host.test.ts` before it pins the release that carries this change.
- The `VERSION` and `WAITING` columns of the `--all` table are gone. `lastPassVersion` stays in `--all --json`, and the text header shows the same version.
- A seat holder's thread is shown in the text view only for a stuck seat. `telar status --all --json` keeps every active seat's `holder` for diagnosis.

## Amended

[ADR 0065](0065-a-check-with-nothing-to-observe-leaves-its-case-stuck.md) renames the deadlocked cases section to stuck cases, gives each case its reason, and lets `stranded_cases` take the checks an observer answered unobservable as no way to move (§2 and §4).

2026-12-07, [ADR 0066](0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md): `telar status --json` prints `telar.status/2` instead of the `telar.show/1` host view, and the text view is rendered from that document. §1's text-by-default and §3–§5 stand.

2026-12-08, outcome c-000632 ([PR #452](https://github.com/aitoroses/telar/pull/452)): the text view adds a `rotated seats` section after `working now`, with one row per active seat whose holder records `rotations` (role, seat, count), and no section when none does. `rotations` is the second holder field the text view shows, after a stuck seat's thread. The `telar.show/1` seat entries of `telar status --json` gain `rotations` as a number, only when it is recorded.

2026-12-13, [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md): `telar status --surface <id>` prints a surface's inbox frame instead of the status view. It conflicts with `--json`, `--all`, `--since` and `--check`, and stays read-only under §5.
