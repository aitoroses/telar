# A version is a content hash, and open cases end on theirs

## Status

Accepted.

2026-11-27 · [telar-proto#18](https://github.com/aitoroses/telar-proto/issues/18).

On 2026-11-27 the User (Aitor) chose how an installation changes while it runs. The trail is never rewritten, so a version change only decides how open cases go on.

- **Version.** The spec is data, and its version is its content hash, kept in the installation's store. Every fact carries its version, so any old case reads with its own.
- **Open cases.** New cases start on the adopted version, and open ones end on the version they started on. A version retires when no case is open on it.
- **Migration, bounded.** A version may bring one migration, from the previous version only: each old state to a new one, each case's data to its new shape. Adoption moves the open cases, each move a fact. `telar check` refuses a migration that is not total, and fails on one with no case left to move. The installation's code holds at most the current spec plus one migration.
- **World.** Effects declare their types, and a change of type obliges the open cases that use the effect to migrate.
- **Try, compare, revert.** A candidate runs the catalog and replays real closed cases on a fake world with their recorded answers and results, and is compared on measures such as spend, time and different answers. Adoption is an action of the class that governs the installation: the User's yes, or the maintainer within what the User delegates. Reverting sends new cases back to the previous version. Cases begun on the new one end on it, so there is never a backward migration.

The version has two parts ([ADR 0009](0009-a-version-has-a-cases-part-and-a-roster-part.md)).
