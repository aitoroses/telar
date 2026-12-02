import { mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { ensureTelarBin, resolveCargoTargetDir, resolveTelarBin } from "./global-setup.js";
import { withScratchDir } from "./telar-bin.js";

describe("resolveTelarBin", () => {
  const repoRoot = "/workspace/telar";

  it("prefers an existing TELAR binary over CARGO_TARGET_DIR and cargo metadata", () => {
    const readCargoMetadata = vi.fn(() => JSON.stringify({ target_directory: "/meta/target" }));
    const bin = resolveTelarBin({
      repoRoot,
      env: { TELAR: "/custom/bin/telar", CARGO_TARGET_DIR: "/env/target" },
      exists: (path) => path === "/custom/bin/telar",
      readCargoMetadata,
    });
    expect(bin).toBe("/custom/bin/telar");
    expect(readCargoMetadata).not.toHaveBeenCalled();
  });

  it("falls through when TELAR is empty or does not exist", () => {
    const bin = resolveTelarBin({
      repoRoot,
      env: { TELAR: "/missing/telar", CARGO_TARGET_DIR: "/env/target" },
      platform: "linux",
      exists: () => false,
      readCargoMetadata: () => JSON.stringify({ target_directory: "/meta/target" }),
    });
    expect(bin).toBe(join("/env/target", "debug", "telar"));
  });

  it("uses CARGO_TARGET_DIR before cargo metadata and resolves relative paths against repoRoot", () => {
    const readCargoMetadata = vi.fn(() => JSON.stringify({ target_directory: "/meta/target" }));
    expect(
      resolveTelarBin({
        repoRoot,
        env: { CARGO_TARGET_DIR: "/shared/cargo-target" },
        platform: "darwin",
        exists: () => false,
        readCargoMetadata,
      }),
    ).toBe(join("/shared/cargo-target", "debug", "telar"));
    expect(
      resolveCargoTargetDir({
        repoRoot,
        env: { CARGO_TARGET_DIR: "../shared-target" },
        readCargoMetadata,
      }),
    ).toBe("/workspace/shared-target");
    expect(readCargoMetadata).not.toHaveBeenCalled();
  });

  it("uses cargo metadata target_directory when CARGO_TARGET_DIR is unset or empty", () => {
    const readCargoMetadata = vi.fn(() => JSON.stringify({ target_directory: "/meta/target" }));
    expect(
      resolveTelarBin({
        repoRoot,
        env: { CARGO_TARGET_DIR: "" },
        platform: "linux",
        exists: () => false,
        readCargoMetadata,
      }),
    ).toBe(join("/meta/target", "debug", "telar"));
    expect(
      resolveTelarBin({
        repoRoot,
        env: {},
        platform: "win32",
        exists: () => false,
        readCargoMetadata,
      }),
    ).toBe(join("/meta/target", "debug", "telar.exe"));
    expect(readCargoMetadata).toHaveBeenCalledWith(repoRoot);
  });

  it("reads target-dir from an ancestor .cargo/config.toml via cargo metadata", () => {
    withScratchDir("telar-cargo-target-", (rawDir) => {
      const root = realpathSync(rawDir);
      const externalTarget = join(root, "shared-target");
      const crateDir = join(root, "worktree");
      mkdirSync(join(root, ".cargo"), { recursive: true });
      mkdirSync(join(crateDir, "src"), { recursive: true });
      writeFileSync(
        join(root, ".cargo", "config.toml"),
        `[build]\ntarget-dir = ${JSON.stringify(externalTarget)}\n`,
        "utf8",
      );
      writeFileSync(
        join(crateDir, "Cargo.toml"),
        '[package]\nname = "fixture"\nversion = "0.1.0"\nedition = "2024"\n',
        "utf8",
      );
      writeFileSync(
        join(crateDir, "Cargo.lock"),
        'version = 4\n\n[[package]]\nname = "fixture"\nversion = "0.1.0"\n',
        "utf8",
      );
      writeFileSync(join(crateDir, "src", "lib.rs"), "", "utf8");

      expect(resolveCargoTargetDir({ repoRoot: crateDir, env: {} })).toBe(externalTarget);
      expect(
        resolveTelarBin({
          repoRoot: crateDir,
          env: {},
          platform: "linux",
          exists: () => false,
        }),
      ).toBe(join(externalTarget, "debug", "telar"));
    });
  });

  it("falls back to repoRoot/target when cargo metadata fails or returns invalid data", () => {
    const expected = join(repoRoot, "target", "debug", "telar");
    expect(
      resolveTelarBin({
        repoRoot,
        env: {},
        platform: "linux",
        exists: () => false,
        readCargoMetadata: () => {
          throw new Error("cargo unavailable");
        },
      }),
    ).toBe(expected);
    expect(
      resolveTelarBin({
        repoRoot,
        env: {},
        platform: "linux",
        exists: () => false,
        readCargoMetadata: () => "not-json",
      }),
    ).toBe(expected);
    expect(
      resolveTelarBin({
        repoRoot,
        env: {},
        platform: "linux",
        exists: () => false,
        readCargoMetadata: () => JSON.stringify({ target_directory: "" }),
      }),
    ).toBe(expected);
  });
});

describe("ensureTelarBin", () => {
  const repoRoot = "/workspace/telar";

  it("strips empty CARGO_TARGET_DIR when building a missing binary", () => {
    const buildTelar = vi.fn<(repoRoot: string, env: NodeJS.ProcessEnv) => void>();
    const bin = ensureTelarBin({
      repoRoot,
      env: { PATH: "/usr/bin", CARGO_TARGET_DIR: "" },
      platform: "linux",
      exists: () => false,
      readCargoMetadata: () => JSON.stringify({ target_directory: "/meta/target" }),
      buildTelar,
    });
    expect(bin).toBe(join("/meta/target", "debug", "telar"));
    expect(buildTelar).toHaveBeenCalledTimes(1);
    const call = buildTelar.mock.calls[0];
    expect(call?.[0]).toBe(repoRoot);
    expect(call?.[1]).toEqual({ PATH: "/usr/bin" });
    expect(call?.[1] !== undefined && "CARGO_TARGET_DIR" in call[1]).toBe(false);
  });

  it("preserves non-empty CARGO_TARGET_DIR when building a missing binary", () => {
    const buildTelar = vi.fn();
    const bin = ensureTelarBin({
      repoRoot,
      env: { PATH: "/usr/bin", CARGO_TARGET_DIR: "/shared/target" },
      platform: "linux",
      exists: () => false,
      buildTelar,
    });
    expect(bin).toBe(join("/shared/target", "debug", "telar"));
    expect(buildTelar).toHaveBeenCalledWith(repoRoot, {
      PATH: "/usr/bin",
      CARGO_TARGET_DIR: "/shared/target",
    });
  });

  it("skips cargo build when the resolved binary already exists", () => {
    const buildTelar = vi.fn();
    const bin = ensureTelarBin({
      repoRoot,
      env: { CARGO_TARGET_DIR: "" },
      platform: "linux",
      exists: (path) => path === join("/meta/target", "debug", "telar"),
      readCargoMetadata: () => JSON.stringify({ target_directory: "/meta/target" }),
      buildTelar,
    });
    expect(bin).toBe(join("/meta/target", "debug", "telar"));
    expect(buildTelar).not.toHaveBeenCalled();
  });
});
