import type { FieldRef } from "./values.js";

export interface Guide {
  readonly kind: "guide";
  readonly text: readonly string[];
  readonly holes: readonly FieldRef[];
  readonly template: string;
}

export function guide(text: TemplateStringsArray, ...holes: readonly FieldRef[]): Guide {
  const parts: string[] = [];
  for (let i = 0; i < text.length; i += 1) {
    parts.push(text[i] ?? "");
    const hole = holes[i];
    if (hole !== undefined) {
      parts.push(`{{${hole.name}}}`);
    }
  }
  return Object.freeze({
    kind: "guide",
    text: Object.freeze([...text]),
    holes: Object.freeze([...holes]),
    template: parts.join(""),
  });
}
