import type { ShowCase, ShowSeat } from "./show.js";

/** Which seats `read.seats` returns: by role, and eligible for one case. */
export interface ReadSeatsFilter {
  readonly role?: string | undefined;
  readonly eligibleFor?: string | undefined;
}

/**
 * The read-only view of the engine an extension gets, limited to its principal's view (ADR 0050).
 * A case out of view reads the same as a case that does not exist.
 */
export interface Read {
  readonly case: (id: string) => ShowCase | undefined;
  /** The case, then its parent, up to the first case out of view. */
  readonly lineage: (id: string) => readonly ShowCase[];
  /** Active seats eligible for a visible case, with their `holder`. */
  readonly seats: (filter?: ReadSeatsFilter) => readonly ShowSeat[];
}

/** A seat for `fakeRead`, with the cases it is eligible for. */
export interface FakeReadSeat extends ShowSeat {
  readonly eligibleFor: readonly string[];
}

/**
 * A `Read` over fixed data, for an installation's own unit tests. It enforces no view:
 * it returns what the test gives. telar's contract tests hold the view.
 */
export function fakeRead(
  input: { readonly cases?: readonly ShowCase[]; readonly seats?: readonly FakeReadSeat[] } = {},
): Read {
  const cases = new Map((input.cases ?? []).map((c) => [c.id, c]));
  const seats = input.seats ?? [];
  const lineage = (id: string): readonly ShowCase[] => {
    const chain: ShowCase[] = [];
    let next = cases.get(id);
    while (next !== undefined) {
      chain.push(next);
      next = next.parent === null ? undefined : cases.get(next.parent);
    }
    return chain;
  };
  return Object.freeze({
    case: (id: string) => cases.get(id),
    lineage,
    seats: (filter: ReadSeatsFilter = {}) =>
      seats
        .filter((s) => filter.role === undefined || s.role === filter.role)
        .filter(
          (s) => filter.eligibleFor === undefined || s.eligibleFor.includes(filter.eligibleFor),
        )
        .map(({ eligibleFor: _eligibleFor, ...seat }) => seat),
  });
}
