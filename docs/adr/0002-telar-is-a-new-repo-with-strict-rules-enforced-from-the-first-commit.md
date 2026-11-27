# telar is a new repo, with strict rules enforced from the first commit

2026-11-27 · [telar-proto#25](https://github.com/aitoroses/telar-proto/issues/25), [telar-proto#27](https://github.com/aitoroses/telar-proto/issues/27) and [telar-proto#26](https://github.com/aitoroses/telar-proto/issues/26).

On 2026-11-27 the User (Aitor) chose to write telar in a new repository, a clean Rust workspace, over porting inside op, the earlier engine. It starts from op's strict setup, with the architecture rules enforced from the first commit. op is frozen (fixes only); guild migrates to telar, and then op is archived.

The workspace has four crates (core, powers, js, std), op's lints, and seven architecture rules, each with a test that fails on a planted violation:

- **A1:** `telar-core` speaks only core words from `GLOSSARY.md`.
- **A2:** `telar-core` is pure and synchronous: no OS I/O, clock, thread, environment or async.
- **A3:** the four powers (process, files, network, clock) live only in `telar-powers`, and a plugin gets each only through a grant.
- **A4:** dependencies point one way, from distributions to std, powers and js, to core, with no import cycles.
- **A5:** one public surface per module, with a private `lib` (the module layout chosen for the prototypes in telar-proto#26).
- **A6:** QuickJS lives in `telar-js`, and the core builds and tests without it.
- **A7:** values from the trail are trusted only through checked constructors.

When it was set up, a planted function that read the file system inside `telar-core` was caught by A1 and A2.

## Why

Rules added after the code exists start with a table of exceptions. A clean repo starts with every rule at zero, so any failure is a new one. [docs/structure.md](../structure.md) states each rule's pressure, question and ideal.
