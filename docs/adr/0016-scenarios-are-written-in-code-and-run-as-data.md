# Scenarios are written in code and run as data

2026-11-27 · [telar-proto#16](https://github.com/aitoroses/telar-proto/issues/16); [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29), decision 81.

On 2026-11-27 the User (Aitor) chose the form of the conformance suite: `telar.scenario/1`. Two prototype runners, in TypeScript and Rust, were run on the same scenarios and never gave a false pass.

**Kept from `telar.scenario/0`:** a spec plus a declarative fake world; steps of input, bind and expect; exact comparison for case states, debts and replay, and subset and cardinality for the trail; symbolic bindings instead of ids; an automatic replay at the end; and an honest unsupported.

**Changed:**

- The core form uses only core inputs: open, message, answer, world event, clock and cancel. An installation's inputs are namespaced (for example `guild.turn-end`) and run only by a runner that loads that installation's plugins.
- Scenarios are written in code and run as data. Authoring is TypeScript: templates per pattern, a typed builder, and generators for variants. All of it compiles to `telar.scenario/1` JSON with a versioned schema, and `telar check scenario` reports errors field by field. Any engine runs the data.
- Each scenario names the user story it proves, and a check fails if a story of the spec has no scenario.

## Consequences

This is the testing contract of guild's spec and of the Rust core. The prototype runners' branches stay as reference and are not merged.
