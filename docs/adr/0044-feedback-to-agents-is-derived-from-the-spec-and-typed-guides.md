# ADR 0044: Feedback to agents is derived from the spec and the trail, plus typed guides

## Status

Accepted. User, 2026-11-26, in the protocol grilling (section "feedback to agents (settled)" and the programmable-briefs line under "protocol").

## Context

When seat procedure or judgment lives in skills outside the spec, instructions drift from the rules telar enforces and are not pinned to a case's spec version ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)). A seat acting on a case started on an earlier version reads whatever skill happens to be installed instead of the procedure of that version, and a refusal gives no guidance on what an unmet condition requires next.

## Decision

Feedback to agents has two layers, and seat procedure and judgment leave skills.

1. **Derived layer.** telar always derives from the spec and the trail what a seat owes, what is missing, why a refusal happened, and the contract to answer with.
2. **Typed guides.** The installation writes typed guides on each role, step, condition, class, and contract. A role's guide holds judgment, and the other guides hold procedure. A guide is a typed template whose holes are case or effect data. Nothing runs at run time ([ADR 0010](0010-the-spec-is-data-with-no-expression-language.md)). Spec admission checks every hole against the case or effect schema, so a guide cannot name a field that does not exist. Guides are part of the spec data and hash into its version ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)), so every case reads the guides of the version it started on.
3. **Programmable briefs.** Briefs are composed from the closed set of pieces (`you`, `owes`, `guide`, `asked`, `parentOrder`, `file`, `summary`), checked at admission and compiled at the spec's version. `telar show` ([ADR 0036](0036-a-trail-shows-each-seat-and-its-host-only-what-the-engine-queries-return.md), [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)) composes the brief for the seat. A lasting seat gets only the new debt's part.
4. **Refusals.** Every refusal returns `{code, message, fix}` ([ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)) together with the guide of the unmet condition.
5. **No seat procedure or judgment outside the spec.** No seat procedure or judgment lives outside the spec. Seats need no skill.
6. **Check feedback.** A check returns a value, its evidence and a hint.

## Consequences

- Seat feedback is versioned with the case and checked at spec admission rather than maintained in parallel prose.
- Built (`2026-11-30`):
  - `guide` fields on spec pieces (roles, steps, conditions, bounds, checks, actions, classes, contracts) and hole checks during spec admission (`UNKNOWN_REFERENCE` with exact path)
  - `brief` / `roleBriefs` from the closed set of pieces (`you`, `owes`, `guide`, `asked`, `parentOrder`, `file`, `summary`), composed by `seat_brief` and printed by `telar show` at each case's pinned spec version
  - refusals returning `{code, message, fix, guide?}` with the guide of the unmet condition or contract
- Remaining: deleting existing role skills once every installation moves its procedure and judgment into the spec ([ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md)).
