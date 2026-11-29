# T8 follow-up: a blind case admits only its case-bound seat (`telar`)

## Ticket

**An all-seeing seat cannot answer a reading it was not seated for.** telar-guild T8 F1 declares `roleViews: { architect: blind }` on its reading protocols and needs the engine to refuse an `all`-bound architect there. The rule is [ADR 0033](../adr/0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md).

## Shape

- `seat::SeatingCase { id, scope, case_bound_roles }` is what eligibility reads of a case. `seat_eligible_for_case(seat, case)` admits a `case` binding to `id`; a `scope` or `all` binding is admitted only when the seat's role is not in `case_bound_roles`.
- `CaseRecord::case_bound_roles` is filled once, by `open_rules`: the roles whose view in the case's pinned spec is `blind` (the protocol's `roleViews`, else the role default), or none when the `case-opened` fact lacks `blind_case_bound`. `CaseRecord::seating()` hands it to every call site.
- `ViewCaseNode` carries the same set, and `compute_seat_view` anchors the nodes the same private `binding_admits` admits.
- `Fact::CaseOpened` gains `blind_case_bound`, written only when true and parsed with the true-when-present rule. `StagedBatch::recorded_opens` holds both markers of each recorded open, so a re-staged open adopts them.

## Tests

- `crates/telar-core/tests/blind_seats.rs`: `all_seat_is_not_eligible_on_blind_override` (the guild architect shape: answer and send refused, no debt, no delivery, the reading still visible through the `all` parent), `scope_seat_is_not_eligible_on_blind_case`, `case_seat_on_blind_case_sees_own_and_parent_and_answers`, and `pre_blind_rule_trail_replays_and_appends`. Its fixture, `tests/fixtures/pre-blind-rule-trail.json`, is written by `1d33441`, where an `all` architect answered a blind reading.
- `crates/telar-core/tests/explore.rs` adds a blind world (E14): `conv` is blind for `owner`, beside an `all` owner seat and one bound to the root case. After every call, each recorded answer and each seat debt on a case blind for the seat's role belongs to a seat bound to that case. The seeded bug `e14-blind-ignores-the-policy.patch` drops the policy from the predicate.
