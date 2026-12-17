import { defineConfig, type ViteUserConfig } from "vitest/config";

const config: ViteUserConfig = defineConfig({
  test: {
    environment: "node",
    ...(process.platform === "darwin" ? { maxWorkers: 4 } : {}),
    globalSetup: ["./tests/global-setup.ts"],
    setupFiles: ["./tests/no-seat-env.ts", "./tests/host-zone.ts"],
  },
});

export default config;
