# The core has few words, and an answer has a declared shape

## Status

Accepted.

2026-11-27 · [telar-proto#3](https://github.com/aitoroses/telar-proto/issues/3).

On 2026-11-27 the User (Aitor) chose the words of the core: case, protocol, step, bound, role, debt, answer, message, seat, view, effect (check and action), class, revert, release, world, trail and installation. [GLOSSARY.md](../../GLOSSARY.md) defines them.

- **Answer, not verdict.** A debt declares the shape of its answer. A verdict, a fixed set of answers, moves to std as one such shape.
- **Reading and plan go to std.** A reading is a child case whose seat has a blind view, so the core gains view, what a seat sees of the trail.
- **No human, turn or runtime in the core.** Whoever holds a seat's credential answers, and telar does not tell a person, an agent and a program apart. Turn, runtime, desk, factory, lane and User are installation words.
- **Message is core.** It is a fact of the trail addressed to a role on a case, and it is what travels between installations.

Rule A1 keeps installation words out of `telar-core` ([ADR 0002](0002-telar-is-a-new-repo-with-strict-rules-enforced-from-the-first-commit.md)).
