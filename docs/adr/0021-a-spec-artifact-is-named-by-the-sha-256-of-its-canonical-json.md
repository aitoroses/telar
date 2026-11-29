# A spec artifact is named by the SHA-256 of its canonical JSON

## Status

Accepted.

2026-11-27 · build log, design decisions for the first engine slice; [ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md).

A version is a content hash ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)), so the same content must give the same hash on every machine.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose:

- the bytes hashed are the spec's canonical JSON, as RFC 8785 (JSON Canonicalization Scheme) defines it;
- the hash is the full SHA-256, written as 64 hex characters, never shortened, for the cases part, the roster part and the whole spec;
- every spec artifact is kept in the store, in its own table that facts reference, so an installation can replay its trail after a restart without the spec inline;
- replay pins each case to the version it started on, and replays a batch's evidence atomically: facts written together carry one `batch_id` and are checked together.
