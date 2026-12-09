import { decodeQueryRows, type Query, type QueryArgInput, type QueryArgs } from "./query.js";
import type { ShowCase, ShowSeat } from "./show.js";
import { decodeViewRows, isViewDeclaration } from "./view.js";

/** Which seats `read.seats` returns: by role, and eligible for one case. */
export interface ReadSeatsFilter {
  readonly role?: string | undefined;
  readonly eligibleFor?: string | undefined;
}

/** Read-only metadata snapshot of a case in another registered instance (never leaks case data). */
export interface InstanceCaseStatus {
  readonly exists: boolean;
  readonly phase?: "open" | "closed" | "cancelled";
  readonly state?: string;
  readonly waitingOn?: readonly string[];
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
  /**
   * A declared view's (or deprecated query's) rows, run on this principal's view of the trail: the
   * read-model tables and `facts` hold only what the view shows (ADR 0050 D2). The rows are decoded
   * with the view's `row`.
   */
  readonly query: <Row, A extends QueryArgs>(
    query: Query<Row, A>,
    args: QueryArgInput<A>,
  ) => readonly Row[];
  /** The adopted live rules object from the trail (ADR 0009); not filtered by view. */
  readonly rules: () => unknown;
  /** Read-only metadata for a case in another registered instance, gated by `roster.grants[<namespace>].instances`. */
  readonly instanceCase: (instance: string, caseId: string) => InstanceCaseStatus;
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
  input: {
    readonly cases?: readonly ShowCase[];
    readonly seats?: readonly FakeReadSeat[];
    /** Raw rows per query name; `read.query` decodes them with the query's `row`. */
    readonly rows?: Readonly<Record<string, readonly unknown[]>>;
    /** Adopted rules object returned by `read.rules()`. Defaults to `{}`. */
    readonly rules?: unknown;
    /** Remote instance case metadata keyed by instance name, then case id. */
    readonly instanceCases?: Readonly<Record<string, Readonly<Record<string, InstanceCaseStatus>>>>;
  } = {},
): Read {
  const cases = new Map((input.cases ?? []).map((c) => [c.id, c]));
  const seats = input.seats ?? [];
  const rules = input.rules ?? Object.freeze({});
  const instanceCases = input.instanceCases ?? {};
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
    query: <Row, A extends QueryArgs>(query: Query<Row, A>, _args: QueryArgInput<A>) => {
      const raw = input.rows?.[query.name] ?? [];
      return isViewDeclaration(query) ? decodeViewRows(query, raw) : decodeQueryRows(query, raw);
    },
    rules: () => rules,
    instanceCase: (instance: string, caseId: string): InstanceCaseStatus =>
      instanceCases[instance]?.[caseId] ?? { exists: false },
  });
}
