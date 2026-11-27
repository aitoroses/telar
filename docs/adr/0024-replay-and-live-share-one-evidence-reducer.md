# Replay and live share one evidence reducer

2026-11-27 · build log, design decisions for the first engine slices (the reviewer's finding F18).

A step moves only when its needs are justified by recorded evidence, and replay must reach the same verdict as the live run did. The first design let a check's evidence count if it was recorded on the current visit of a state or earlier in the same batch. The reviewer's finding F18 asked to remove that exception and give live and replay one reducer.

On 2026-11-27 the first engine slice's builder applied the reviewer's exact fix, under the maintainer's decision to fix it in the design and its tests rather than in another design round:

- live execution and replay use one evidence reducer, scoped to the visit: a check need is met by the latest matching observation of the current visit of the state;
- the same-batch exception is removed;
- moving to the next state clears the visit's observations.

The engine slice for guild's first protocol reuses that reducer for check needs, and ties answer, authorization and message evidence to the causal batch of the transition ([ADR 0021](0021-a-spec-artifact-is-named-by-the-sha-256-of-its-canonical-json.md) gives each batch one `batch_id`).
