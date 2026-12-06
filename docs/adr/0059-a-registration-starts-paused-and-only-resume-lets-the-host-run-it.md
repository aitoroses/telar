# ADR 0059: A registration starts paused and only resume lets the host run it

## Status

Accepted. 2026-12-06, outcome case c-000383 (a scratch `telar init` or `telar check` never makes the production host run that installation). Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and [ADR 0055](0055-telar-retire-ends-an-installation-and-keeps-its-trail.md). The verb set does not change.

## Context

`telar init`, `telar check` and `telar host` write `host.json` in `<config root>/<instance>`. Seat verbs, `-i`, `telar use` and instance resolution need that registration, so these verbs must keep writing it. A new registration was active, and `telar host --all` starts every active registration on its next tick. A scratch `telar init` or `telar check` under the same `XDG_CONFIG_HOME` as a production host therefore made that host run the scratch installation.

A worse case was silent. When the name was already registered, the write repointed `configDir` at the new checkout, and `telar host --all` follows a `configDir` change live. A scratch checkout that declared a production name took over the running instance.

## Decision

1. **A new registration starts paused.** When `telar init`, `telar check` or `telar host` writes a new `host.json`, it writes `"paused": true` and prints one line on stderr:

   ```text
   REGISTERED <instance> paused: run telar resume <instance> to let telar host --all run it
   ```

2. **`telar resume <instance>` is the one way to let `telar host --all` run a registration.** No other verb clears `paused`.
3. **An active registration is never repointed.** When the instance is registered, not paused, and `configDir` names another directory, `telar init`, `telar check` and `telar host` refuse with `INSTANCE_ELSEWHERE` and leave `host.json` unchanged. Two paths are the same directory when they have the same filesystem identity (device, inode). A symlink or another spelling of the same directory is not another directory, and for the same directory the verbs write nothing to `host.json`, in any pause state.
4. **A paused registration moves and stays paused.** When the instance is paused, the same verbs point `configDir` at the new checkout, keep `"paused": true`, and print the `REGISTERED` line.

Single-instance `telar host` runs its own checkout whether or not the registration is paused. Existing registrations keep their state. No migration runs.

## Consequences

- A team that starts an installation runs `telar resume <instance>` once before `telar host --all` runs it.
- To move a running instance to another checkout, run `telar pause <instance>`, then `telar check` in the new checkout, then `telar resume <instance>`.
- After `telar retire`, `telar check` or `telar host` in the checkout registers the instance again, paused.
