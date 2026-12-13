# ADR 0083. A split parent counts a cancelled part only through a named, closed replacement

## Status

Accepted. 2026-12-13, outcome c-000632 for #544. Amends [ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md).

## Context

[ADR 0027](0027-a-case-closes-only-when-its-children-have-ended.md) sets the rules for children needs. A `childrenEndedIn` need holds only when every matching child has closed in a required state, so a cancelled child keeps it unmet forever. A split parent whose part was withdrawn and re-ordered as an outcome elsewhere could therefore end only as abandoned, though the work it split was done. The host operator decided, for the User, that such a split parent closes as done once the re-ordered outcome has closed. [ADR 0039](0039-decisions-live-in-adrs-and-work-lives-in-issues.md) asks for that decision to be written here before work relies on it.

## Decision

1. **A `childrenEndedIn` need may name a `replacements` field.** The field is in the parent's data and holds `{ part, by }` pairs of `CaseRef`s. Admission refuses `replacements` on every other children condition, and refuses a field that is not an array of structs whose required `part` and `by` are strings branded `CaseRef` (`CHILDREN_REPLACEMENTS_FIELD_NOT_PAIRS`).
2. **A cancelled child counts as ended in a required state only through a pair.** The pair names the child as `part`, and its `by` case exists, has the need's protocol (the part's protocol when the need names none), and is closed in one of the need's states. `by` need not be a child of the parent.
3. **Replacements never chain.** Only the pair for the child is read. A `by` that was cancelled does not count, even when another pair names it as a `part`. The need's truth depends on the parent's data and the named cases, never on data in other cases.
4. **Without `replacements`, nothing changes.** A cancelled child never meets the need, and every trail replays as before.
5. **The parent follows its replacements.** When a `by` case ends, the engine re-evaluates the parents whose open steps name it, in the same batch, as for `casesEnded`. While each cancelled part without a closed replacement has an open `by` that could still count (the need's protocol, or the part's when the need names none), the parent's other debts carry `waiting: false`, because another mover can advance the case, as for an open `casesEnded` case. An open `by` of another protocol never counts, so it leaves those debts at `waiting: true`. A refused step names the cancelled children that have no closed replacement in every unmet need, including one inside an `any` whose alternatives all fail. The parent's status names them too.

## Consequences

- A split parent ends as done when a withdrawn part's re-ordered outcome closes, once the parent records the pair.
- Recording the pair is the installation's act, through a step that writes the field. telar never infers a replacement.
- The other children conditions (`ended`, `state`, `any-ended-in`) are unchanged and take no replacements.
