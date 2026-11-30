# Structure

This guide explains the rules in [ADR 0002](adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md).

The structural ideal for `telar`, enforced by the type system, crate boundaries, `[workspace.metadata.dependencies]`, the ast-grep rules in `rules/`, and `scripts/rules.sh`.

Why these rules exist from the first commit: [ADR 0002](adr/0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md).

Two kinds of rule hold this ideal:

- **Structural.** A failure is a symptom, not a line to patch around. The error names the pressure seen, asks what type or API would make that knowledge unnecessary there, and points to the section below. Look for the smaller shape first; if it does not fit the current change, list the entry with its reason rather than working around the check.
- **Local.** One right way exists; the error names it.

What a type or crate boundary can hold moves there instead of staying a lint. A clean repo starts with no failure tables: every rule holds at zero, and any failure table added later only shrinks.

## A1

The core speaks only core words.

- **Pressure:** Installation concepts (`host`, `desk`, `factory`, `lane`, `turn`, `runtime`, `human`, `user`) leak into `telar-core` and couple the engine to one installation's vocabulary.
- **Question:** Which core word from `GLOSSARY.md` (`installation`, `case`, `protocol`, `step`, `bound`, `role`, `debt`, `answer`, `message`, `seat`, `view`, `effect`, `check`, `action`, `class`, `revert`, `release`, `world`, `trail`, `version`, `schema`, `migration`, `adoption`) names this concept instead?
- **Ideal:** No installation word appears as an identifier in `telar-core`'s non-test source (`rules/a1.yml`, `a1-core-words`).

## A2

The core is pure and synchronous.

- **Pressure:** `telar-core` reaches OS I/O (`std::fs`, `std::net`, `std::process`, `std::env`, `std::thread`), clocks (`std::time`, `SystemTime`, `Instant`), `async`/`.await`, or `tokio` directly instead of taking the world through ports.
- **Question:** Which port trait or pure value in `telar_core::world` lets an outer runner or `telar-powers` supply this effect while keeping `telar-core` synchronous and deterministic?
- **Ideal:** `telar-core` reaches no OS I/O, clock, thread, environment, `async`, or `tokio` (`[workspace.metadata.dependencies.telar-core]`, `rules/a2.yml`, `a2-core-io` and `a2-core-async`).

## A3

The four powers live in one place, and a plugin gets each one only through a grant.

- **Pressure:** Crates outside `telar-powers` invoke OS process, files, network, or clock primitives directly, or a plugin constructs a power without holding a `Grant` issued for that power.
- **Question:** Which power in `telar-powers` and which `Grant` in `telar_core::world` should mediate this access?
- **Ideal:** Process, files, network, and clock are reached only in `telar-powers` (`rules/a3.yml`, `a3-powers-boundary`), and every power is constructed only from a matching `Grant` whose fields are private (`crates/telar-powers/tests/suite/grants.rs`).

## A4

Dependencies point one way (`core <- std <- distributions/installations`) with no import cycles.

- **Pressure:** Lower layers depend on higher layers, or files inside a crate import each other in a cycle so no file can change alone.
- **Question:** Which type or port in a lower layer would let the dependency point one way and break the cycle?
- **Ideal:** Crate dependencies match `[workspace.metadata.dependencies]` (`telar-source-check`), and `telar-source-check --cycles` finds no file in an import cycle. Until then, `rules/cycles.failures` lists the files that are, and the list only shrinks (`scripts/rules.sh`, `cycles`).

An import is a private `use` that resolves to another file of the same crate. A `pub use` or `pub(..) use` is not an import, because it re-exports the module's public surface (A5).

## A5

One public surface per module.

- **Pressure:** Callers reach into another module's internal files or module roots accumulate implementation details alongside exports.
- **Question:** What is the smallest public surface in `<module>/mod.rs` that lets internals stay private under `mod lib;`?
- **Ideal:** Every module exposes one public surface in `<module>/mod.rs` with private `mod lib;` and `pub use` re-exports (`unreachable_pub = "deny"`, `self_named_module_files = "deny"`, `rules/a5.yml`, `crates/telar-core/tests/suite/compile_fail.rs`). `telar-core` modules match `GLOSSARY.md`: `case`, `protocol`, `seat`, `trail`, `world`.

## A6

QuickJS is a sibling crate, never inside `telar-core`.

- **Pressure:** QuickJS bindings (`rquickjs`) or the `telar-js` adapter enter `telar-core`, forcing deterministic installations and pure replay tests to link C/QuickJS.
- **Question:** Which port in `telar_core::world` lets `telar-js` adapt QuickJS from outside `telar-core`?
- **Ideal:** QuickJS lives in the sibling crate `telar-js`; `telar-core` builds and passes tests without it (`[workspace.metadata.dependencies.telar-core]`, `rules/a6.yml`, `just test`).

## A7

Values from the trail are trusted only through checked constructors.

- **Pressure:** Deserialized fields from the trail enter live state unchecked, letting stale, moved, or corrupted records pass as valid domain values.
- **Question:** Which `Stored*` raw type should own `Deserialize` and convert into the trusted live type through a checked constructor?
- **Ideal:** Live trail types never derive `Deserialize` (`rules/a7.yml`, `a7-trail-deserialize`), keep their fields private, and are constructed only through checked constructors on `Stored*` types (`crates/telar-core/tests/suite/compile_fail.rs`).
