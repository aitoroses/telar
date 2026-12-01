import type { Seating } from "telar/spec";

export declare const score: {
  config(config: { readonly name: string; readonly seating?: Seating }): {
    readonly name: string;
    readonly seating?: Seating;
  };
};
