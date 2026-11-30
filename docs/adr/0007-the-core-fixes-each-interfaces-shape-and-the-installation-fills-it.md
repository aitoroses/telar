# The core fixes each interface's shape, and the installation fills it

## Status

Amended.

2026-11-27 · [telar-proto#4](https://github.com/aitoroses/telar-proto/issues/4).

On 2026-11-27 the User (Aitor) drew the line at each interface. The core fixes the shape, the installation fills it, and std ships the defaults named below:

- **Spec:** the core models protocols, roles, classes and bounds as data with a schema; the installation writes its spec in any language that produces that data. Default: a TypeScript builder.
- **World:** the core models an effect's signature. A check takes input and gives evidence; an action takes input, gives a result, and says its revert, release and class. Effects run as plugins that get only the powers the installation grants. Defaults: git, GitHub, process.
- **Trail:** the core models a fact (id, case, kind, when, by the seat, data) and a store (append, read from a position, watch); the installation picks the store. Default: one local file per installation.
- **Seat:** the core models what a seat's holder does: read its debts and view, send answers and messages. It is the one way to talk to an installation. The installation decides who holds each seat and when it is woken. Defaults: a Claude Code runner, the CLI.
- **Measures:** in the trail, as readings on facts; measures are queries over it. Default: spend and time.

The installation also brings the types of what it works with: each protocol's case data, each debt's answer, each effect's input and output, each measure's name and dimensions. They are part of the spec as data, so views and measures read them typed.

"When" is part of a fact from the start, because without it there are no measures of time.

## Amended

[ADR 0046](0046-seat-runners-are-world.md) amends the Seat and Measures lines and states the four-home separation and seam rule: seat runners are world (`telar.std/runner/claude-code/1` is the std default; `bb` moves to guild), and readings live in the trail as facts queried by named measures.

[ADR 0047](0047-a-world-event-opens-a-case.md) adds the fourth seam, sources: a world event opens a case.

[ADR 0050](0050-extensions-read-the-engine-through-their-principals-view.md) amends the Seat line: a runner reads what it needs through the `read` power, and its wake input shrinks to the seat, role and binding.
