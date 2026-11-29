# ADR 0037: Telar loads installations and runs guild

## Status

Accepted. User, 2026-11-29.

## Decision

Guild is a specification. Telar is the only CLI and runtime. Telar loads the
installation from `telar.json` and runs guild's plugin in QuickJS in
`telar-js`. [ADR 0003](0003-js-plugins-require-effect-and-stdio-stays-free.md)
governs Effect and stdio support.

This amends the choice of stdio for guild's configuration code in
[ADR 0023](0023-an-installation-extends-a-scenario-run-through-a-stdio-hook.md).

The installation loader is tracked in [telar#120](https://github.com/aitoroses/telar/issues/120).
