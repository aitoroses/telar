# There is one telar binary, and the runner is a library

2026-11-27 · build log, a design decision for the first engine slice.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose that telar ships one `telar` binary from the first engine slice, with commands such as `telar scenario run` and `telar check scenario`, and that the scenario runner is a library the binary calls. Installations call a pinned version of the binary and never re-implement its checks (for guild, [telar-guild ADR 0041](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0041-guild-calls-the-pinned-telar-binary-and-never-re-implements-a-check.md)).

Each rule then has one home.
