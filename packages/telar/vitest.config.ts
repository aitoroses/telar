import { defineConfig, type ViteUserConfig } from "vitest/config";

export function parseWorkerBudget(
  env: Readonly<Record<string, string | undefined>>,
): number | undefined {
  for (const key of ["TELAR_WORKERS", "TELAR_EXPLORE_WORKERS"]) {
    const raw = env[key];
    if (raw !== undefined && /^[1-9]\d*$/.test(raw)) {
      const parsed = Number(raw);
      if (Number.isSafeInteger(parsed) && parsed > 0) {
        return parsed;
      }
    }
  }
  return undefined;
}

const maxWorkers = parseWorkerBudget(process.env);

const config: ViteUserConfig = defineConfig({
  test: {
    environment: "node",
    globalSetup: ["./tests/global-setup.ts"],
    setupFiles: ["./tests/host-zone.ts"],
    ...(maxWorkers !== undefined ? { maxWorkers } : {}),
  },
});

export default config;
