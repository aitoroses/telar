# A seat label is a source of authority

## Status

Accepted.

2026-11-28 · [telar#53](https://github.com/aitoroses/telar/issues/53) (T7a); extends [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md).

A judgment is a ladder of rungs. The cheap classifier and the strong model can hold seats of the same role, yet only the cheap one may answer rung 0. If the role were the only authority, any seat of the role could answer any rung, and a rung's answer would claim a source it never had.

On 2026-11-28 the maintainer, running the T7a build on the User's (Aitor) handover, chose that a seat carries labels, and that a label is a source of authority beside the role.

- **The role declares the labels.** `roles[r].seatLabels` maps a key to the values a seat of that role may carry. A seat is bound with `labels`, and binding a key or a value the role does not declare is refused. A label that matches nothing is a typo, so it cannot be bound.
- **An answer need names the labels that pay it.** `seatLabel { key, values }` on an answer need admits a seat whose label for `key` is any listed value. A seat with no such label, or another value, is refused with `WRONG_SEAT_LABEL`.
- **The refusal comes right after `WRONG_ROLE`.** The order of [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md) gains one entry: shape, wrong role, wrong seat label, bound reached, class.
- **One check serves the debt and the answer.** A seat is shown a debt only if it could pay it, so it is never shown a debt it is refused.
- **Replay holds the same line.** The seat's labels are in its `seat-bound` fact. An answer from a seat without the label is not a step the trail can justify, so replay refuses it.

The payload still carries no authority. A label comes from how the seat was bound, never from the answer.
