# The core knows three kinds of need

## Status

Accepted.

Code does not hold this yet: [telar#134](https://github.com/aitoroses/telar/issues/134).
`NeedSpec` still accepts five additional kinds.
The fifth, the parent need ([ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md#amended)), was added on 2026-12-06, and telar#134 must cover it too.

2026-11-27 · [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29), decisions 23 and 29.

On 2026-11-27 the User (Aitor) chose that the core knows exactly three kinds of need for a step: a **check** (a program reads the world), an **answer of a given shape**, and an **authorization** (a class).

Judgment, score, vote, ranking, auction and estimate are not core kinds. Each is an answer of some shape, written in user land ([ADR 0012](0012-std-is-user-land-and-that-is-checked.md)). A judgment, for example, is an answer whose shape is a closed question, with a ladder of seats in std.
