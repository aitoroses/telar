# The core fixes each interface's shape, and the installation fills it

## Status

Accepted.

2026-11-27 · [telar-proto#4](https://github.com/aitoroses/telar-proto/issues/4).

On 2026-11-27 the User (Aitor) drew the line at each interface. The core fixes the shape, the installation fills it, and std ships the defaults named below:

- **Spec:** the core models protocols, roles, classes and bounds as data with a schema; the installation writes its spec in any language that produces that data. Default: a TypeScript builder.
- **World:** the core models an effect's signature. A check takes input and gives evidence; an action takes input, gives a result, and says its revert, release and class. Effects run as plugins that get only the powers the installation grants. Defaults: git, GitHub, process.
- **Trail:** the core models a fact (id, case, kind, when, by the seat, data) and a store (append, read from a position, watch); the installation picks the store. Default: one local file per installation.
- **Seat:** the core models what a seat's holder does: read its debts and view, send answers and messages. It is the one way to talk to an installation. The installation decides who holds each seat and when it is woken. Defaults: a Claude Code runner, the bb projection, the CLI.
- **Measures:** the core models a measure (name, value, unit, when, and the ids it links to) in its own store; the installation decides what it measures and its dimensions. Default: spend and time.

The installation also brings the types of what it works with: each protocol's case data, each debt's answer, each effect's input and output, each measure's name and dimensions. They are part of the spec as data, so views and measures read them typed.

"When" is part of a fact from the start, because without it there are no measures of time.
