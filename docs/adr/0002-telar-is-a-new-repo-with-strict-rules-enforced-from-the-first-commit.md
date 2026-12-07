# telar is a new repo, with strict rules enforced from the first commit

## Status

Accepted.

2026-11-27 · [telar-proto#25](https://github.com/aitoroses/telar-proto/issues/25), [telar-proto#27](https://github.com/aitoroses/telar-proto/issues/27) and [telar-proto#26](https://github.com/aitoroses/telar-proto/issues/26).

On 2026-11-27 the User (Aitor) chose to write telar in a new repository, a clean Rust workspace, over porting inside op, the earlier engine. It starts from op's strict setup, with the architecture rules enforced from the first commit. op is frozen (fixes only); guild migrates to telar, and then op is archived.

The workspace starts as skeletons only: four engine crates (core, powers, js, std) and two tooling crates (`telar-scratch` and `telar-source-check`), with op's lints and seven architecture rules, each with a test that fails on a planted violation:

- **A1:** `telar-core` speaks only core words from `GLOSSARY.md`.
- **A2:** `telar-core` is pure and synchronous: no OS I/O, clock, thread, environment or async.
- **A3:** the four powers (process, files, network, clock) live only in `telar-powers`, and a plugin gets each only through a grant.
- **A4:** dependencies point one way, from distributions to std, powers and js, to core, with no import cycles.
- **A5:** one public surface per module, with a private `lib`. It carries over telar-proto#26, where the TypeScript prototypes got one public `index.ts` per module, a private `lib/` and tests beside it, held by oxlint (telar-proto as `core/`, `std/` and `viz/`; guild as `modules/`). That prototype layout is history, not the Rust layout.
- **A6:** QuickJS lives in `telar-js`, and the core builds and tests without it.
- **A7:** values from the trail are trusted only through checked constructors.

When it was set up, a planted function that read the file system inside `telar-core` was caught by A1 and A2.

[docs/structure.md](../structure.md) states each rule's pressure, question and ideal.

## Amended

2026-12-07, [ADR 0066](0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md): A4 gains telar-core ← telar-view ← telar-cli, and telar-view has no powers. The allow-lists gain clap, clap_complete (pinned with `=`), anstream, anstyle, terminal_size and supports-hyperlinks in telar-cli, notify in telar-powers only, and jiff in telar-view.
