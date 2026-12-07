# ADR 0058: telar send and telar upgrade amend the verb set

## Status

Amended. Accepted 2026-12-05, the lane-mistakes design (telar outcomes T1 and T2). Amends the verb table of [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and resolves the sender as [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §3 resolves a seat. §1 is built by T1 and §2 by T2.

## Context

The engine records a direct message to a role on a case and delivers it to every seat that holds that role, now or when a seat binds (`Engine::send_message`). Only scenarios call it. A person or an outside agent that has something to tell a seat has no verb, so it reaches the seat through a stored runner thread id, and that id breaks when the runner rotates the thread.

Every telar release is installed by hand, and the host keeps running the old binary until someone restarts it.

## Decision

### 1. `telar send <case> <file>` is a Seat verb

`telar send <case> <file> [--dry-run] [--seat <seat>] [--as <role>]` sits beside `telar answer`.

1. **The file** is `{ "to": <role>, "kind": <message kind>, "payload": { ... } }`, and nothing else. The target is always a role on a case, never a seat or a thread.
2. **The engine decides.** The verb calls `Engine::send_message` and nothing else writes the message. The engine checks the role, the kind and the payload, the send hook gates each delivery, and a role with no seat yet gets the message when a seat binds.
3. **The sender** is the seat that resolves as ADR 0051 §3 says: `TELAR_SEAT`, then the identity a runner declared, then `--seat`. The case must admit that seat. A seat sends as itself, so `--as` beside a seat is refused with `SENDER_CONFLICT`.
4. **With no seat, `--as <role>` names a manual role.** The role must be `manual: true` in the configuration's seating, or the verb refuses with `NOT_A_MANUAL_ROLE`. With no seat and no `--as`, it refuses with `SENDER_REQUIRED`. Both fixes name the manual roles. A role that a runner seats is never sent as from outside. The verb reuses the role's active seat for that case's binding, or binds one with the host's own function (`bind_configured_seat`), which the host's pass also calls.
5. **Output.** `SENT <message> to <role> on <case>`, then `DELIVERED <seat>` for each seat that received it and `WITHHELD <seat>` for each seat the send hook declined, or `PENDING` when none holds the role yet.
6. **`--dry-run`** runs the same checks, binding and send hook, prints `DRY_RUN` in place of `SENT`, and writes nothing to the trail.

### 2. `telar upgrade <version>` is an Operator verb

`telar upgrade <version>` takes `x.y.z` or `vx.y.z` and refuses under `TELAR_SEAT`.

1. **The running version is a no-op.** It prints `telar <version> is already installed`, exits 0 and writes nothing.
2. **It verifies before it changes anything.** It takes `telar-<target>.tar.gz` and its `.sha256` from release `v<version>` of the binary's own repository (`CARGO_PKG_REPOSITORY`), through the cache under `XDG_CACHE_HOME`. It checks the sha256, unpacks the binary and requires its `--version` to exit 0 and print `telar <version>`.
3. **The new binary checks and replays every instance.** It runs `check --all`, then `-i <instance> replay` for every registered instance that has a trail, paused or not. A pause stops supervision, not the trail's need to replay on the new binary. Any failure stops before the swap and names the instance.
4. **The swap is one rename.** It writes the new binary beside the real path of the running one and renames it over that path. A reader sees the old or the new binary, never a partial file. Until the swap nothing at that path changes.
5. **It waits for the hosts.** Just before the swap it records the instances whose `host.lock` is held, so a lock released by a host's exec still counts as a running host. When it cannot tell whether an instance's host is running, it stops before the swap and names the instance. Right after the rename it records the time. It then waits at most 2 minutes for each of those instances to record a pass by the new version after that time. A record from before the rename never confirms. With no host running it says so and exits 0.
6. **A host re-executes its own binary when the file changes.** At the top of each loop, `telar host` and `telar host --all` compare their executable's (device, inode) with the one they started with. When it changed, the host executes the same path with the same arguments. `host.lock` closes on exec and the new image takes it again. A failed exec is logged and the old image keeps running. telar has no supervisor-specific code.
7. **`last-pass.json` records the host's version.** `telar status --all` shows it as `lastPassVersion` and a `VERSION` column. A record without a version still parses.
8. **The network power reads byte bodies.** A response holds bytes, and a request carries its own body limit (4 MiB by default). `telar upgrade` raises it to 256 MiB for the release tarball.

## Consequences

- A message reaches whichever seat holds the role, through every rotation of its thread, because the host wakes a seat's current thread for its unread messages.
- No role or script needs a stored thread id to reach a seat. `telar status` keeps showing the holder's thread for diagnosis.
- `telar-core` does not change. The verb names engine code that had no verb.
- One install path remains: `telar upgrade <version>`. The release that first carries it is installed by hand.

## Amended

[ADR 0064](0064-telar-status-prints-text-by-default.md) replaces the `VERSION` column of §7 with the text view's header, which shows the last pass's version; `lastPassVersion` stays in `telar status --all --json`. The holder's thread for diagnosis is in `telar status --all --json`, and the text view shows it only for a stuck seat.
