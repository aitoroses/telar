import { readFileSync } from "node:fs";
import type { rolldown as Rolldown } from "rolldown";

const SDK_SPECIFIERS: readonly string[] = ["telar/spec", "telar/std", "telar/scenario"];
const ROLLDOWN_PEER = "rolldown@^1.3.4";
const SDK_PACKAGE = "@aitoroses/telar";
export const SDK_STAMP = "// telar-sdk ";

function sdkVersion(): string {
  for (const candidate of ["../package.json", "../../package.json"]) {
    try {
      const manifest: unknown = JSON.parse(
        readFileSync(new URL(candidate, import.meta.url), "utf8"),
      );
      if (
        typeof manifest === "object" &&
        manifest !== null &&
        "name" in manifest &&
        manifest.name === SDK_PACKAGE &&
        "version" in manifest &&
        typeof manifest.version === "string"
      ) {
        return manifest.version;
      }
    } catch {
      continue;
    }
  }
  throw new Error(`telar-module cannot find its own ${SDK_PACKAGE} package.json`);
}

async function loadRolldown(): Promise<typeof Rolldown> {
  try {
    return (await import("rolldown")).rolldown;
  } catch (error) {
    if (error instanceof Error && "code" in error && error.code === "ERR_MODULE_NOT_FOUND") {
      throw new Error(
        `TELAR_MODULE_NO_ROLLDOWN: telar-module bundles with rolldown, an optional peer of telar that is not installed. Fix: pnpm add -D ${ROLLDOWN_PEER}`,
        { cause: error },
      );
    }
    throw error;
  }
}

export async function buildModule(entry: string): Promise<string> {
  const rolldown = await loadRolldown();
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
    return `${SDK_STAMP}${SDK_PACKAGE}@${sdkVersion()}\n${chunk.code}`;
  } finally {
    await bundle.close();
  }
}
