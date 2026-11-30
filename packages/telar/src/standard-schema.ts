export type StandardSchemaIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

export interface StandardSchemaIssue {
  readonly message: string;
  readonly path?: StandardSchemaIssuePath | undefined;
}

export type StandardSchemaResult<Output> =
  | { readonly value: Output; readonly issues?: undefined }
  | { readonly issues: readonly StandardSchemaIssue[] };

/** A Standard Schema (v1). An Effect schema becomes one through `Schema.toStandardSchemaV1`. */
export interface StandardSchema<Output = unknown> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (
      value: unknown,
    ) => StandardSchemaResult<Output> | PromiseLike<StandardSchemaResult<Output>>;
  };
}
