# ADR 0050: Extensions read the engine through their principal's view

## Status

Accepted. 2026-11-30, the User's decision on what an extension may read (interfaces.md §3.6, option B). Amends the list of powers in [ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md) and the Seat line of [ADR 0007](0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md). Keeps the views of [ADR 0014](0014-a-seats-view-is-declared-by-the-installation.md) and [ADR 0033](0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md).

Built: the read model in `telar-core`, `telar show` rendered through it, the `read` power for runners (`powers.read`, granted by `roster.grants[<ns>].read`), the send gate reading the staged table at the send, a seat's query reading its view (D4; ADR 0038 amended), `read.query` for runners on the same view, and the `Principal::Case` read view for `action:run` (D3) in `telar host`, `telar test`, and `telar explore` seed playback. `read.query` reads the state of the call's snapshot, the trail up to its last fact and no newer facts, as D5 requires. Next: observers and sources.

## Context

When telar calls an installation's code (a runner, an observer, an action, the send hook, a source), the code needs to know something of the trail. guild's bb runner must hang a builder's thread under its lead's thread. An area's architect must read the area's decisions. Pushing a fixed bundle into each call (`SeatContext`, `CaseContext`) gives a seat bound to a field or to all nothing to read, and each extension point would need a bundle of its own.

## Decision

1. **One read power for every extension.** The User chose option B: an extension reads through the same read model as any client, writes only through what it returns, and touches the world only with granted powers. Every extension gets a read-only `read` power with `telar.show/1` types: `read.case(id)`, `read.lineage(id)`, `read.seats(filter)` and `read.query(query, args)`.
2. **It amends ADR 0013's list.** `read` is not a world power, since it touches no world. It is the one engine power beside the four, and it is granted like them (`roster.grants[<ns>].read`).
3. **It amends ADR 0007's runner line.** A runner's wake input shrinks to `{installation, seat, role, binding}`. What else it needs, it reads.
4. **The view is one rule, in one place.** `ReadScope` computes the visible cases from a `Principal` and every read filters by it:
   - `Seat(seat)`: the seat's view, as `compute_seat_view` gives it.
   - `Case(case)`: the view a case-bound lineage seat on that case would have. Blind children are included, because blind limits the reader, not who reads the reading.
   - `Installation`: every case. It is the view `telar show` gives the host without `TELAR_SEAT`. The word is core's, since rule A1 keeps `host` out of `telar-core`.

## Decisions

- **D1.** `read.query` takes the query value, not its name. `defineQuery` returns a typed `Query<Row>`, and an undeclared query cannot be written.
- **D2.** Out of view and absent read the same. `case` gives nothing, `lineage` stops at the first case out of view, and `seats` omits. An extension cannot learn that a hidden case exists.
- **D3.** An observer and an action read as their case, and a source reads as the installation. A source has no case and no seat, and an alert is a condition on the whole trail. A view chosen in the grant would put a second rule in the roster.
- **D4.** `telar show <query>` under `TELAR_SEAT` reads the same view-limited rows, so the CLI has one read model for seats. This deletes `QUERY_NEEDS_HOST` and amends [ADR 0038](0038-telar-runs-the-queries-an-installation-declares.md) when PR 4 lands.
- **D5.** Reads are not recorded and not added to the send hook's input digest. The view is a pure function of the trail prefix and the facts staged so far, so a record would store a second copy of the trail. The send hook reads the engine as it stands at the send, and replay replays the recorded verdict.

## Consequences

- A seat bound to a field or to all reads what it needs, and `telar show` and `read` cannot drift, because both render `CaseDoc` and `SeatDoc`.
- `SeatContext` and `CaseContext` are not built. guild's bb runner derives each thread's parent from the trail with `read.lineage` and `read.seats`, and its `parentThread` option is deleted.
- A condition that needs case-less facts other than seat facts is installation-only. From a seat principal it reads empty rows, and PR 4 lists any measure that does so.
