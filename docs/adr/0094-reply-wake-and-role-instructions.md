# A role can wake for an answer alone

## Status

Accepted. 2026-12-17. Amends [ADR 0072](0072-telar-ask-amends-the-verb-set.md). Refs #832.

## Decision

An installation can set `seating.roles[role].wakeOnReply` to true. A fresh
unread reply then supplies work even when the seat has no other debt or message.
The default remains false. Both the pass and the in-turn refresh use the same
work digest. Reading a reply drains it. Leaving the same reply unread cannot
start a paid loop. Manual control, admission and closed seats retain their rules.

An automated wake carries the current role guide from the installed specification.
An agent must be able to act without loading all visible cases to find its role.
The host supplies this context at dispatch. A runtime with a dedicated instruction
channel may carry it there instead. Opening a native terminal never sends a prompt.
