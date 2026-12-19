# An interview continues a closed session in isolation

## Status

Accepted. 2026-12-19. Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md).

## Decision

An operator can ask one question with `telar interview SEAT WORK QUESTION`.
The recorded work identifies the native session and profile. The seat must
be closed. Telar seeds a private continuation from that session once and
resumes it for follow-up questions. The original conversation remains
unchanged. The work fact identifies a session, not a point-in-time excerpt.

The client runs without seat authority or a project mount. Interviews
require trusted clients that can answer without tools.
An unsupported runtime or missing isolation must stop the interview.
There is no unrestricted retry. The first implementation supports the
Claude project transcript layout and Linux user services. The trusted
client still uses its provider connection and read-only login.

The operator receives a recollection. The installation decides how to
verify, record and route it. An interview cannot submit a verdict, change
the case or create a new work turn.

## ACP continuations

The operator supplies the same seat and work references for every adapter.
The CLI resolves the profile, isolates one native history and calls
`session/load` followed by one `session/prompt`. A new session cannot
substitute for a missing memory. Only fresh answer text from the requested
session counts. Permission requests are denied, tool use during the answer
invalidates it and the observed Antigravity quota notice is refused.

The adapter owns its storage format. The standard file contract uses
`transcriptDir/<session>.jsonl` with a standalone adapter. Codex rollouts
and Antigravity conversation databases need their native layouts. The
Claude client keeps its stricter tool-free print mode and existing history.
Any client must support a local private continuation. A remote session ID
alone does not establish isolation. No periodic trigger is required.
