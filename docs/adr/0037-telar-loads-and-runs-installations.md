# ADR 0037: Telar loads and runs installations

## Status

Accepted. User, 2026-11-29.

## Decision

An installation is a specification. Telar loads the installation named in
`telar.json` and is its only CLI and runtime. A team writes only `telar.json`
and its own configuration. It needs neither telar's source nor the
installation's source. Guild is the first installation.

Telar runs installation plugins in QuickJS in `telar-js`.
[ADR 0003](0003-js-plugins-require-effect-and-stdio-stays-free.md) governs
Effect and stdio support. This amends the choice of stdio for guild's
configuration code in
[ADR 0023](0023-an-installation-extends-a-scenario-run-through-a-stdio-hook.md).

## Verification

- `examples/score` runs outside telar's workspace without extra flags
  ([telar#120](https://github.com/aitoroses/telar/issues/120) and
  [telar#128](https://github.com/aitoroses/telar/issues/128)).
- [`telar-guild-config` CI](https://github.com/aitoroses/telar-guild-config/actions)
  uses only telar commands to run the team's configuration against guild's
  published pack and a fake world.
