# The spec is data, with no expression language

## Status

Accepted.

2026-11-27 · [telar-proto#6](https://github.com/aitoroses/telar-proto/issues/6).

On 2026-11-27 the User (Aitor) chose, on a prototype, that the spec compiles to data the core runs, over a spec the core loads as code. guild's 63 scenarios and the catalog round-tripped through compile, JSON, parse and load, and malformed data was refused with reasons.

- **Schemas are in the data:** a small JSON Schema subset with brands (such as `PrNumber`) for case data, answers, and effect input and output. The TypeScript builder derives its types from them. They make "a change of type obliges a migration" checkable.
- **Engine-computed fields become data, with no expression language.** An entry names its key field, a delivery names its target field, opening children names their key, blockers and what they inherit, a protocol has a title guide, and a verdict's role may come from the case. Comparisons, when needed, are named world checks.
- Everything is named by name in the data, and paths are relative to the installation. The store keeps specs by hash, so `Protocol.version` and `retired` are dropped. Judgment files are content-addressed or counted as roster.
