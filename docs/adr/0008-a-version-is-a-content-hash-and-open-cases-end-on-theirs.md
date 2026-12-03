# A version is a content hash, and open cases end on theirs

## Status

Accepted.

2026-11-27 · [telar-proto#18](https://github.com/aitoroses/telar-proto/issues/18).

On 2026-11-27 the User (Aitor) chose how an installation changes while it runs. The trail is never rewritten, so a version change only decides how open cases go on.

- **Version.** The spec is data, and its version is its content hash, kept in the installation's store. Every fact carries its version, so any old case reads with its own.
- **Open cases.** New cases start on the adopted version, and open ones end on the version they started on. New child cases opened by an open parent (`open-child` or `ack.onMiss: open`) also start on the adopted version whenever compatible with the adopted spec; otherwise they fall back to the parent's pinned version so in-flight parents can still finish cleanly. For `ack.onMiss: open`, the miss rule is read from the acknowledgement owner's pinned spec while child-need compatibility is checked against the actual attachment parent (the open message owner or its nearest open ancestor). Because child version adoption adds no new wire marker, replay checks batches under current rules first and falls back to pre-adoption-child (`MissChild`) rules only when an entire batch replays cleanly as valid legacy history (a whole batch indistinguishable from valid legacy history remains accepted as legacy history). A version retires when no case is open on it.
- **Migration, bounded.** A version may bring one migration, from the previous version only: each old state to a new one, each case's data to its new shape. Adoption moves the open cases, each move a fact. `telar check` refuses a migration that is not total, and fails on one with no case left to move. The installation's code holds at most the current spec plus one migration.
- **World.** Effects declare their types, and a change of type obliges the open cases that use the effect to migrate.
- **Try, compare, revert.** A candidate runs the catalog and replays real closed cases on a fake world with their recorded answers and results, and is compared on measures such as spend, time and different answers. Reverting sends new cases back to the previous version. Cases begun on the new one end on it, so there is never a backward migration.
- **Auto-adoption from configuration (amended 2026-12-01, D2).** `telar host` reloads `telar.config.ts` and `telar.lock` when they change on disk and adopts changes to `(cases, roster, rules)` automatically when compatible with open cases, recording seatless `spec-adopted` and `rules-adopted` facts (`governedBy`, `telar adopt`, and `by_seat`/`class` on adoption facts are removed). Incompatible changes are refused by both `telar check` and `telar host`. Programmable "try, compare, adopt" stays governed by normal protocol classes whose outcome updates the configuration.

The version has two parts ([ADR 0009](0009-a-version-has-a-cases-part-and-a-roster-part.md)).
