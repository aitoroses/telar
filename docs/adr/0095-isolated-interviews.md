# An interview continues a closed session in isolation

## Status

Accepted. 2026-12-19. Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md).

## Decision

An operator can ask one question with `telar interview SEAT WORK QUESTION`.
The recorded work identifies the native session and profile. The seat must
be closed. Telar seeds a private continuation from that session once and
resumes it for follow-up questions. The original conversation remains
unchanged. The work fact identifies a session, not a point-in-time excerpt.

The client runs without seat authority, project access or model tools.
An unsupported runtime or missing isolation must stop the interview.
There is no unrestricted retry. The first implementation supports the
Claude project transcript layout and Linux user services. The trusted
client still uses its provider connection and read-only login.

The operator receives a recollection. The installation decides how to
verify, record and route it. An interview cannot submit a verdict, change
the case or create a new work turn.
