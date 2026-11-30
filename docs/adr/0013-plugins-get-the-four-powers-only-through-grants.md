# Plugins get the four powers only through grants

## Status

Accepted. The Superseded section covers the prototype.

2026-11-27 · [telar-proto#5](https://github.com/aitoroses/telar-proto/issues/5).

On 2026-11-27 the User (Aitor) chose, on a prototype, how telar is extended:

- **Four core powers:** process, files, network and clock, each a named capability. A plugin declares what it needs, and the installation grants it, scoped (commands, roots, hosts). An ungranted call is refused with a reason.
- **Extension points** are filled, wrapped or opened by plugins. They carry schemas and live in the cases part of the version.
- **Grants** live in the roster part, so revoking one applies to every case at once ([ADR 0009](0009-a-version-has-a-cases-part-and-a-roster-part.md)).
- **Isolation** is trust plus grants for now. A sandbox for code shared by others comes with publishing.
- **stdio plugins** speak line-delimited JSON as `op/ext/PROTOCOL.md` describes, and are started lazily and kept alive while the installation's process lives ([ADR 0003](0003-js-plugins-require-effect-and-stdio-stays-free.md)).

Rule A3 holds the powers in `telar-powers` ([ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)).

## Amended

[ADR 0050](0050-extensions-read-the-engine-through-their-principals-view.md) adds one engine power, `read`, beside the four. It touches no world, and it is granted like them.

## Superseded

The prototype ran async effects in a TypeScript core on Effect 4. The core is now Rust and synchronous ([ADR 0001](0001-the-core-is-rust-embedding-quickjs.md)). The prototype also made `telar check` refuse an action with a result on a step into a final state. The Rust design instead separates entering a final state from closing, so such a return still lands; no decision keeps the refusal.
