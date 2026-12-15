# ADR 0066: Each noun has a list, a describe and a story, all rendered from one versioned document

## Status

Accepted. 2026-12-07, outcome c-000601, from the CLI-experience design v3 (`~/operator/areas/telar/conformance/cli-experience.md`) the User approved on 2026-12-07. Amends [ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md) (dependencies), [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) (output rule and verbs) and [ADR 0064](0064-telar-status-prints-text-by-default.md) (the `telar status` document).

## Context

The design's §1 measured telar 1.3.0 on the `telar` instance. `telar show` for a seat with no debt is 2.45 MB, almost all of it every visible case's full data (F1). There is no view of one case: `query case-story` returns 151 rows for a case whose story is 19 events, because one event becomes 5–20 facts (F2, F3). Cost per case is untrue: it counts other cases' turns as unattributed, drops a case-keyed seat's own turn, and trusts a session total as one turn (F5–F7). `telar <verb> --help` is refused, a typo gets no suggestion, and every failure exits 1 (F8).

[ADR 0091](0091-status-summarizes-dependent-cases.md) amends the default status text and adds `--all-cases` for the complete list.

## Decision

Each point cites the design's D-number or section in `cli-experience.md`.

1. **A list, a describe and a story for one noun (D1, §4).** `telar cases` lists cases, with the filters of §4 (`--closed`, `--all`, `--since`, `--protocol`, `--state`, `--waiting-on`, `--under`, `--stuck`, `--limit`, `--flat`, `--match`). `telar case <id>` describes one case on one screen, `--story` gives its history folded per batch, and `--data` gives its full data. `telar case <words>` describes the one case whose title matches, and refuses with code `AMBIGUOUS_CASE` and exit 1 when several match, printing up to 10 candidates with their `telar case <id>` lines (D16, D13).
2. **One versioned document per view, and text is a pure render of it (D5, §14.4).** Each view is one serde type with a format name: `telar.cases/1`, `telar.case/1`, `telar.show/2` (the seat view, D15), `telar.status/2` (replaces the `telar.show/1` host view) and `telar.view/1` (an installation's view, point 13). A test proves it both ways: every text span equals the JSON value it points at, and every JSON value is shown, marked JSON-only, or counted under an overflow line. A format's version changes only on a breaking change, and its schema lands in `docs/design/` with the slice that ships it.
3. **One field flag (D6).** `--fields a,b` selects fields for text and JSON alike. `--json` only switches the format and prints the whole document, or only the selected keys with `--fields`.
4. **Text is the default on a terminal and on a pipe (D7, §15.1).** Color, width and OSC 8 links (D19) apply only on a TTY. `NO_COLOR`, `CLICOLOR=0` and `--color=never` are honored. There is no `TELAR_FORMAT`.
5. **Refusals go to stdout in the command's format (D7, D12).** A refusal is `{code,message,fix}`, as `{"error":{…}}` in JSON and `error: <message>` then `try: <command>` in text. `fix` holds a runnable command whenever one exists. stderr carries only diagnostics.
6. **Exit codes are 0, 1 and 2 (D13).** 0 is success, including no-ops and empty results. 1 is a refusal, and the document's `code` says which (`NOT_FOUND`, `AMBIGUOUS_CASE`, `TRAIL_ERROR` …). 2 is usage: an unknown verb or flag, with the valid flags printed. `telar status --check` exits 1 when something is stuck.
7. **Times and abbreviations (D8, D9).** Text prints relative times and JSON prints ISO-8601 UTC. Every hash prints as its first 12 hex in text. Text cut to fit ends with `…` and names the field and command that hold it in full. JSON always holds the full value.
8. **Every list is bounded (D4, D21).** A cut prints an overflow line with the count it hid and the command that shows it. At narrow widths columns drop in a fixed order and the last line names them.
9. **Help and suggestions (D10, D11).** Bare `telar` prints the home view. `telar --help` and `telar <verb> --help` print usage, flags with defaults and 2–3 checked examples. `-v`, `-V` and `--version` print the version. Unknown verbs, flags and names of cases, seats, roles and views get a did-you-mean.
10. **No guessed cost (D23).** A USD figure comes only from turns whose `work-recorded` readings say `readingsScope: "turn"`. Any other turn makes the cost `unknown` with its reason. A turn that answered several cases is listed as shared, not split.
11. **Qualified ids (D24, §12).** `<instance>/<case>` is accepted everywhere and printed whenever a view covers more than one instance. The context resolution of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) stays. An unqualified id with no instance resolved is searched read-only in every instance and never guessed: several hits refuse with `AMBIGUOUS_CASE`.
12. **Watch, pager and completion (D17, D18, D20).** `--watch` redraws on a file watch of the trail, never a sleep loop, and prints NDJSON with `--json`. Full-record views (`--story`, `--data`, `show --full`) page on a TTY, and so does a `telar query` view when `--fields` selects a `text` column (§16.1). Default views and pipes never page. `telar completion zsh|bash|fish` completes from the public verbs and adds no hidden verb.
13. **Installations declare views, telar renders them (§14.5, §16).** `defineView` replaces `defineQuery`: an installation declares a read with a role for every column, its default columns, bound, match fields, empty state, next commands and examples. telar admits, renders, completes and tests it. A protocol declares `display` (title, field order and sections) and a role declares `brief` (the fields and sections its seat sees). telar names no installation noun (D2).

## Consequences

- Later slices delete the hand-written argument parser and `HELP`, the std `cases`, `caseStory` and `caseSpend` queries, `telar.show/1`, `status_text.rs` and `defineQuery` ([ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md)).
- A new crate `telar-view` holds the documents and their rendering, with no powers. The CLI gains the libraries of design §13, as the amendment to ADR 0002 lists.
- guild migrates to `telar.show/2`, declares its views with `defineView`, and declares titles, `display` and `brief`. A consumer of `telar.show/1` or the std queries breaks when it upgrades.
- Work lands in the order of design §15.3: S1 through S5, then the guild PR.
