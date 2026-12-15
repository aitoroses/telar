# ADR 0090: The repository checks its own build outputs

## Status

Accepted. 2026-12-14. Follows [ADR 0088](0088-declared-disposable-caches-are-reclaimed-within-the-disk-budget.md).

## Context

A worker can move compiler output outside measured storage by changing a command, a build directory or a fixture. A cache reservation alone does not tell Cargo where to write. A shared role prompt cannot check the command this checkout runs.

## Decision

Keep the Cargo procedure in this repository. For a seat, check both effective output directories against the installation cache before the repository's build steps. Use the same settings for child processes. Give isolated probes their own output below the allocation. If an allocation is busy, wait for the build lock. If the paths cannot be verified, stop and report what needs provisioning.

Ordinary checkouts retain Cargo defaults. The check is a repository safeguard for cooperative contributors. It neither intercepts arbitrary processes nor changes the engine's grants, cache lifecycle or public configuration.
