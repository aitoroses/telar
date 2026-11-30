import { rolldown } from "rolldown";

export const SDK_SPECIFIERS: readonly string[] = ["telar/spec", "telar/std", "telar/scenario"];

export async function buildModule(entry: string): Promise<string> {
  const bundle = await rolldown({
    input: entry,
    platform: "neutral",
    external: [...SDK_SPECIFIERS],
  });
  try {
    const { output } = await bundle.generate({ format: "esm", minify: true });
    const [chunk, ...rest] = output;
    if (chunk === undefined || chunk.type !== "chunk" || rest.length > 0) {
      throw new Error(`${entry} must bundle into one module`);
    }
    const foreign = [...chunk.imports, ...chunk.dynamicImports].filter(
      (specifier) => !SDK_SPECIFIERS.includes(specifier),
    );
    if (foreign.length > 0) {
      throw new Error(
        `${entry} imports ${foreign.join(", ")}; an installation module may import only ${SDK_SPECIFIERS.join(", ")}`,
      );
    }
    return chunk.code;
  } finally {
    await bundle.close();
  }
}
