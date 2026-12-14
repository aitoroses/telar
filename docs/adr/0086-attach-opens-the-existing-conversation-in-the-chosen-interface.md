# ADR 0086. Attach opens the existing conversation in the chosen interface

## Status

Accepted by the User, 2026-12-13, for [#544](https://github.com/aitoroses/telar/issues/544). Amends the surface contract in [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md). Amended 2026-12-13 by [ADR 0087](0087-native-conversation-surface-contract.md). Native bb support is pending.

## Context

The User wants to start in a bb thread, continue in a terminal and return to the same thread. The first bb plugin runs the terminal inbox and resume command in a bb terminal. That proves terminal handoff. It leaves the User without a chat thread.

## Decision

**Start in the terminal.** The User chose the terminal as the primary route on 2026-12-14. An operator can name a seat or a role in the selected installation. An exact seat id takes precedence, including a closed seat. A role must resolve to one active seat before a hold or interruption. If several match, list the seat ids and their cases for the operator to choose. The same selection applies to every surface. Native bb remains optional and subject to [ADR 0087](0087-native-conversation-surface-contract.md).

**One attach action.** The selected surface opens the seat's existing conversation in its own interface. A terminal such as Rex runs the runtime's native CLI. In bb, attach opens or focuses a native thread with the conversation history and a working composer. Repeating attach finds the same thread for the same installation, seat and session. A missing session or unavailable surface gives a visible error. Opening a terminal inside bb cannot satisfy a bb attach.

**One writer.** Reading history, following activity and leaving a thread open never take a hold, start a model turn or interrupt work. Several surfaces may observe at once. The host serializes interaction with work on the seat. A request to intervene waits for the current turn by default. Only an explicit interruption can cancel it. A terminal handoff keeps the exclusive hold and release rules of ADR 0074. A chat window's lifetime never determines who controls the seat.

**One conversation.** The runtime owns the native session. Both surfaces show the same user-visible messages and replies in order, including work done while a surface was away. Reconnecting neither sends old input again nor records old work again. The host records each new turn and its cost once. If a runtime changes sessions, the surface must identify the change before accepting input for the replacement.

**Two runtime modes.** [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) governs adapter lifetime. A `live` seat keeps its adapter between turns. A `turn` seat reloads its session when needed. Both support the same interactions. Losing bb leaves the host able to run the team.

## Consequences

The [inbox](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md) is a projection. bb can present a question on its thread using its own controls. An answer resolves the identified question once. A chat message alone grants no protocol authority.

The current `inherited-tty` result describes the terminal handoff. The surface port must also support a native chat interaction. bb-specific behavior stays outside the core. This decision adds no user command, runtime mode or bb runner.

The [bb probe](../design/bb-native-thread-probe.md) establishes which events the bridge can carry. Delivery requires a visible round trip in both interfaces as specified in #544.

## Amended

2026-12-13, [ADR 0087](0087-native-conversation-surface-contract.md) specifies the native interaction: the declared conversation mode, the `telar.conversation/1` frames between the host and a client, the pure runtime history projection, operator authority and the lifetime of an intervention. It stays inactive until the lead verifies a shipped bb client.
