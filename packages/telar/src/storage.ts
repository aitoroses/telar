export interface DisposableCache {
  readonly grantee: string;
  readonly root: string;
  readonly path: string;
  readonly owner: "shared" | "ended-seat";
}

export interface StorageConfig {
  readonly diskBudgetBytes?: number | undefined;
  readonly sharedCaches?: Readonly<Record<string, { readonly maxBytes: number }>> | undefined;
  readonly disposableCaches?: readonly DisposableCache[] | undefined;
}
