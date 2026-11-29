# The core is Rust, embedding QuickJS

## Status

Accepted.

2026-11-27 · [telar-proto#25](https://github.com/aitoroses/telar-proto/issues/25).

On 2026-11-27 the User (Aitor) chose a Rust core that embeds QuickJS (through `rquickjs`) over a TypeScript core running on Deno. The prototype measured a cold start of 3.5 ms against 33 ms on Deno, replay 8 to 11 times faster, and a 2.1 MB binary.

The architect's five seams from the prototype review are applied in the port:

1. the core's modules match the glossary (case, protocol, seat, trail, world), and QuickJS sits in a sibling crate so the core builds without it;
2. the spec is parsed in its named `telar.spec/1` format;
3. three prototype bugs are fixed: a return dropped on entering a final state, power boundaries that could be escaped, and an incomplete JavaScript bridge;
4. the core stays synchronous and pure;
5. the port is a clean crate proven by the conformance suite, not edits on the old engine.

The review also advised plain JavaScript without Effect in embedded plugins. The resolution chose the opposite ([ADR 0003](0003-js-plugins-require-effect-and-stdio-stays-free.md)), and the resolution wins. JavaScript plugins run in the embedded engine or over stdio.

## Consequences

- QuickJS lives in its own crate, `telar-js`, and `telar-core` builds and tests without it (rule A6, [ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)).
- The TypeScript prototype's async effects on Effect 4 ([telar-proto#5](https://github.com/aitoroses/telar-proto/issues/5)) do not carry over to the core. The core is synchronous (rule A2).
