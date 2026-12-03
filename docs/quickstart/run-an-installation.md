# Run an installation

Install `telar`, initialize a configuration from a published [installation](../learn/01-why-telar.md#installation), verify its lock and scenarios, run one host pass, and inspect host status.

## 1. Install `telar`

Download the release binary into `~/.local/bin` and ensure it is on `PATH`.

```sh
curl -fsSL https://github.com/aitoroses/telar/releases/latest/download/install.sh | sh
```

## 2. Initialize from a published release

Run `telar init` in an empty directory, naming the installation's GitHub Release tag.

```sh
RELEASE="github:owner/repo@v1.0.0"
telar init "$RELEASE"
```

`telar init` writes `telar.config.ts`, `telar.lock` ([The lock](../reference/lock.md)), and `tsconfig.json` with editor types in `.telar/types/`.

## 3. Configure your instance

Edit `telar.config.ts` to set the instance name and seating for each [role](../learn/02-protocols-and-needs.md#role).

```text
import { "<name>" as installation } from "github:<owner>/<repo>@<tag>";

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
CHECKED my-team (1 scenarios, replay ok, cases <sha256>)
```

`telar check` never modifies `telar.lock`. After changing an installation import, run `telar update` to refresh the lock, then run `telar check` again.

## 5. Run one host pass and check status

Run one pass to create the instance's home and trail, then inspect the host view read-only ([Running the host](../reference/host.md)).

```sh
telar host --once
telar status
```

```json
{"awaitedChecks":[],"endedSeats":[],"format":"telar.show/1","hostRunning":false,"lastPassAt":1700000000000,"nextDeadline":null,"openReceipts":[],"seats":[],"stuckSeats":[],"unreadSeats":[],"unseatedDebts":[],"view":"host"}
```

Run `telar host` without `--once` to keep a continuous loop running, or supervise it with `launchd`, `systemd`, or `cron` ([Running outside a terminal](../reference/host.md#running-outside-a-terminal)).

## Complete result

```sh
RELEASE="github:owner/repo@v1.0.0"
telar init "$RELEASE"
telar check
telar host --once
telar status
```
