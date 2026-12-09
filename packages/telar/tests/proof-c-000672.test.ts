import { describe, expect, it } from "vitest";
import { defineView, fakeRead, type ViewRowSchema } from "../src/spec.js";

const row: ViewRowSchema<{ readonly id: string; readonly title: string }> = {
  "~standard": {
    version: 1,
    vendor: "proof",
    validate: (value) => ({ value: value as { readonly id: string; readonly title: string } }),
  },
};

const items = defineView({
  name: "items",
  summary: "Proof items",
  sql: "SELECT 'i1' AS id, 'First' AS title",
  row,
  columns: { id: "id", title: "title" },
  show: ["id", "title"],
});

describe("a view declared with defineView", () => {
  it("keeps its name and summary", () => {
    expect(items.name).toBe("items");
    expect(items.summary).toBe("Proof items");
  });

  it("is read through Read.query by name", () => {
    const read = fakeRead({ rows: { items: [{ id: "i1", title: "First" }] } });
    expect(read.query(items, {})).toEqual([{ id: "i1", title: "First" }]);
  });
});
