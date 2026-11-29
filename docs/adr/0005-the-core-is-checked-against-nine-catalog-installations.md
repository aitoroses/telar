# The core is checked against nine catalog installations

## Status

Accepted.

2026-11-27 · [telar-proto#2](https://github.com/aitoroses/telar-proto/issues/2), [telar-proto#19](https://github.com/aitoroses/telar-proto/issues/19); [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29), decision 33.

On 2026-11-27 the User (Aitor) chose nine installations the core must be able to express, and that every core decision is checked against them:

1. guild, the one full installation;
2. one person's desk, with dated rituals;
3. several people, each with their own seats;
4. a deterministic installation with a human gate and no agents, where silence is not a yes;
5. a conversation open for weeks, whose seat is relieved when its context is full;
6. a factory of factories, whose cases produce specs;
7. self-improvement while running: measure, propose, try, compare, then adopt or drop, with cases still open while a version is tested;
8. two installations exchanging messages;
9. an installation outside software, such as a course with an author, an editor and a reviewer, so the core has no software words.

Each is written as an executable spec, the minimum that proves its difference, with a fiche on top (roles, work, world, trail, human interface, measures), run by `just check`. One the core cannot express yet stays, with its gaps as tests that fail until the core gains the power. When the catalog closed (telar-proto#19), installation 04 ran whole and the others named 11 gaps as expected failures, the core's first work list. The catalog directory is `catalog/`, not `cases/`, because case is a core word.

The possible uses are also documented for adopters (decision 33): [What you can build with telar](../what-you-can-build.md).
