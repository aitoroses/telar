# std is user land, and that is checked

## Status

Accepted.

2026-11-27 · [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29), decision 29.

On 2026-11-27 the User (Aitor) chose that telar's std is built like any third-party plugin: it compiles against the core's public surface only, and a rule holds this. std ships `judgment`, `ladder`, `reaction`, `Brief` and the panel contract, and none of them has a back door into the core.

An example outside the workspace, such as `examples/score`, implements another kind of answer with the public API, and CI runs it. A plugin that needs more than the core gives is a signal of a missing core point, never a reason for a back door.
