import { rolldown } from "rolldown";

const SDK_SPECIFIERS: readonly string[] = ["telar/spec", "telar/std", "telar/scenario"];

export async function buildModule(entry: string): Promise<string> {
  const bundle = await rolldown({
    input: entry,
    platform: "neutral",
    external: [...SDK_SPECIFIERS],
    treeshake: { moduleSideEffects: false },
    checks: { unresolvedImport: false },
  });
  try {
    const { output } = await bundle.generate({ format: "esm", minify: true });
    const [chunk, ...rest] = output;
    if (chunk === undefined || chunk.type !== "chunk" || rest.length > 0) {
      throw new Error(`${entry} must bundle into one module`);
    }
    return chunk.code;
  } finally {
    await bundle.close();
  }
}
