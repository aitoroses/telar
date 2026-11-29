# An installation extends a scenario run through a stdio hook

## Status

Amended.

2026-11-27 · build log, design decisions for the first milestone; [ADR 0003](0003-js-plugins-require-effect-and-stdio-stays-free.md) and [ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md).

guild's configuration scenarios must run guild's real configuration code, while the first milestone runs no embedded JavaScript. One proposal resolved the configuration at compile time into spec data and checked only that data. It was rejected because it could not prove an invalid configuration's errors without faking them.

On 2026-11-27 the maintainer, running the build on the User's (Aitor) handover, chose a stdio extension hook on the protocol already decided for stdio plugins ([telar-proto#5](https://github.com/aitoroses/telar-proto/issues/5)):

- each call and its answer or error is correlated by id, and the answer's id must match the active call; guild's configuration validator, being pure, declares no capabilities (`capabilities: []`);
- the runner launches it through the process power with an explicit executable and argument list, never a shell string;
- extension points and keys are validated against the installation's namespace;
- every answer is recorded in the trail with its step, extension point and input digest, so a replay needs no plugin.

stdio is language-neutral and keeps QuickJS out of the first milestone (rule A6). It belongs to its own engine slice, apart from the first engine slice. For guild's side, see [telar-guild ADR 0048](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0048-guilds-configuration-code-runs-in-scenarios-as-a-stdio-plugin.md).

## Amended

[ADR 0037](0037-telar-loads-installations-and-runs-guild.md) replaces stdio for
guild's configuration code. The stdio hook remains available to installations.
