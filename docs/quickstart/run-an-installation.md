# Run an installation

Install `telar`, initialize a configuration from a published [installation](../learn/01-why-telar.md#installation), verify its lock and scenarios, run one host pass, and inspect host status.

## 1. Install `telar`

Download the release binary into `~/.local/bin` and ensure it is on `PATH`.

```sh
curl -fsSL https://github.com/aitoroses/telar/releases/latest/download/install.sh | sh
```

## 2. Initialize from a published release

Run [`telar init`](../reference/cli.md#telar-init) in an empty directory with a published GitHub Release tag (this guide uses `github:aitoroses/telar-guild@v0.15.0`).

```sh
telar init github:aitoroses/telar-guild@v0.15.0
```

[`telar init`](../reference/cli.md#telar-init) writes `telar.config.ts`, `telar.lock` ([The lock](../reference/lock.md)), and `tsconfig.json` with editor types in `.telar/types/`.

## 3. Configure your instance

Keep the `import` line that [`telar init`](../reference/cli.md#telar-init) wrote (`import { "guild" as installation } from "github:aitoroses/telar-guild@v0.15.0";`), and edit `installation.config(...)` in `telar.config.ts` to set the instance name and seating for any [role](../learn/02-protocols-and-needs.md#role) you want to override (here, `guild`'s `reviewer` role).

```ts
// fold-start
import type { Seating } from "telar/spec";
declare const installation: {
  config(settings: { readonly name: string; readonly seating?: Seating }): unknown;
};
// fold-end
export default installation.config({
  name: "my-team",
  seating: {
    roles: {
      reviewer: { manual: true },
    },
  },
});
```

## 4. Check the configuration

Verify the lock, check types, admit the spec, run the scenario pack, and replay the [trail](../learn/01-why-telar.md#trail).

```sh
telar check
```

```text
CHECKED my-team (2 scenarios, replay ok, cases a1d3e1eda21d2cdfdf035546dee5cb0effea1daa130c1010a956053e7b43af38)
```

[`telar check`](../reference/cli.md#telar-check) never modifies `telar.lock`. After changing an installation import, run [`telar update`](../reference/cli.md#telar-update) to refresh the lock, then run [`telar check`](../reference/cli.md#telar-check) again.

## 5. Run one host pass and check status

Run one pass to create the instance's home and trail, then inspect the host view read-only ([Running the host](../reference/host.md)).

```sh
telar host --once
telar status
```

```text
my-team · host paused · 5.0.0 · guild v0.15.0 · 0s ago
  imports  aitoroses/telar-guild@v0.15.0

your turn   nothing
stuck       nothing
running     nothing
waiting     nothing

next: telar case <id>
```

The host is `paused` because [`telar check`](../reference/cli.md#telar-check) registers a new instance paused. [`telar resume my-team`](../reference/cli.md#telar-resume) lets [`telar host --all`](../reference/cli.md#telar-host) run it. Pass `--json` for the `telar.status/2` JSON document ([`telar status`](../reference/cli.md#telar-status)).

Run [`telar host`](../reference/cli.md#telar-host) without `--once` to keep a continuous loop running, or supervise it with `launchd`, `systemd`, or `cron` ([Running outside a terminal](../reference/host.md#running-outside-a-terminal)).

## Complete result

```sh
telar init github:aitoroses/telar-guild@v0.15.0
cat <<'EOF' > telar.config.ts
import { "guild" as installation } from "github:aitoroses/telar-guild@v0.15.0";

export default installation.config({
  name: "my-team",
  seating: {
    roles: {
      reviewer: { manual: true },
    },
  },
});
EOF
telar check
telar host --once
telar status
```
