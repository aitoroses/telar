import { field, type FieldRef } from "./values.js";

export interface Guide {
  readonly kind: "guide";
  readonly text: readonly string[];
  readonly holes: readonly FieldRef[];
  readonly template: string;
}

export function guide(text: TemplateStringsArray, ...holes: readonly (FieldRef | string)[]): Guide {
  const normalized = holes.map((hole) => (typeof hole === "string" ? field(hole) : hole));
  const parts: string[] = [];
  for (let i = 0; i < text.length; i += 1) {
    parts.push(text[i] ?? "");
    const hole = normalized[i];
    if (hole !== undefined) {
      parts.push(`{{${hole.name}}}`);
    }
  }
  return Object.freeze({
    kind: "guide",
    text: Object.freeze([...text]),
    holes: Object.freeze(normalized),
    template: parts.join(""),
  });
}
