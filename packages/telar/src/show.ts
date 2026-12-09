/** A case projection returned by `powers.read` (`read.case` and `read.lineage`). */
export interface ShowCase {
  readonly id: string;
  readonly protocol: string;
  readonly parent: string | null;
  readonly scope: string | null;
  readonly state: string;
  readonly phase: "open" | "final-pending-effects" | "closed" | "cancelled";
  readonly data: Readonly<Record<string, unknown>>;
}

/** The key a seat is bound by, as `telar.show/1` renders it. */
export type ShowSeatBinding =
  | { readonly kind: "case"; readonly case: string }
  | { readonly kind: "all" }
  | { readonly kind: "field"; readonly field: string; readonly value: string }
  | { readonly kind: "ancestor"; readonly protocol: string; readonly case: string };

/** A seat as `telar.show/1` renders it, and as `read` returns it. `holder` is what its runner last reported. */
export interface ShowSeat {
  readonly id: string;
  readonly role: string;
  readonly binding: ShowSeatBinding;
  readonly labels: Readonly<Record<string, string>>;
  readonly phase: "active" | "closed";
  readonly holder?: Readonly<Record<string, string>> | undefined;
}
