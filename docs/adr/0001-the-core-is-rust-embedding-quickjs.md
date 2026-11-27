# The core is Rust, embedding QuickJS

2026-11-27 · [telar-proto#25](https://github.com/aitoroses/telar-proto/issues/25).

On 2026-11-27 the User (Aitor) chose a Rust core that embeds QuickJS (through `rquickjs`) over a TypeScript core running on Deno. The prototype measured a cold start of 3.5 ms against 33 ms on Deno, replay 8 to 11 times faster, and a 2.1 MB binary. The architect's five seams from the prototype are applied in the port.

JavaScript plugins run inside the embedded engine, and the core itself stays small and fast.

## Consequences

- QuickJS lives in its own crate, `telar-js`, and `telar-core` builds and tests without it (rule A6, [ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)).
- The TypeScript prototype's async effects on Effect 4 ([telar-proto#5](https://github.com/aitoroses/telar-proto/issues/5)) do not carry over to the core. The core is synchronous (rule A2).
