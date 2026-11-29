# An unsupported scenario fails the run

## Status

Accepted.

2026-11-27 · build log, a design decision for the first engine slice; [ADR 0016](0016-scenarios-are-written-in-code-and-run-as-data.md).

A runner reports a scenario it cannot run as unsupported, never as passed ([ADR 0016](0016-scenarios-are-written-in-code-and-run-as-data.md)). A run in which most scenarios are unsupported and none fail would still read as green.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose that the runner exits non-zero when any scenario is unsupported, by default. The flag `--allow-unsupported` exists only for sweeps across milestones, where scenarios of later milestones are expected to be unsupported. Before running, the runner also checks each scenario and reports it as unsupported or invalid, so an unimplemented feature fails loudly.
