# Running the host

[`telar host`](cli.md#telar-host) drives one [installation](../learn/01-why-telar.md#installation) in a loop (`telar host --once` runs one pass and exits). `telar host --all` supervises every non-paused registered installation in one process (`telar host --all --once` runs one pass across every non-paused unlocked installation and exits). Each installation holds an exclusive lock at `$XDG_STATE_HOME/telar/<name>/host.lock` so only one host runs per installation.

## Multi-instance supervision, pause and resume

[`telar init`](cli.md#telar-init), [`telar check`](cli.md#telar-check) and `telar host` register an [installation](../learn/01-why-telar.md#installation) in `$XDG_CONFIG_HOME/telar/<name>/host.json` (`format: "telar.home/1"`). A new registration starts paused, and an active one is never repointed ([Registration](cli.md#registration)). Concurrent `host.json` updates (registration, `pause`, `resume`) serialize on `$XDG_CONFIG_HOME/telar/<name>/host.json.lock`, and registration skips rewriting `host.json` when `configDir` is unchanged. `telar host --all` rescans registered instances on each scheduler tick:

- **Dynamic discovery and isolation:** resumed instances start automatically. A new registration waits for [`telar resume`](cli.md#telar-resume). A malformed or unreadable `<name>/host.json` is isolated as `INVALID_REGISTRATION` (recorded in `last-error.json` / `host.log` for `host --all`, reported as `error` in `status --all`, and skipped in `query --all`) without blocking healthy sibling instances.
- **Pause and resume:** [`telar pause`](cli.md#telar-pause) writes `"paused": true` into `host.json` (preserving `configDir`); [`telar resume`](cli.md#telar-resume) clears it. `telar host --all` drops `host.lock` on sync and re-checks pause immediately before starting each due instance's pass. An already-running synchronous pass finishes before pause takes effect.
- **Fault isolation:** each instance maintains its own loaded config, `pollIntervalMs` schedule, `host.lock`, and `$XDG_STATE_HOME/telar/<name>/host.log`. Supervisor-level config, load, or pass errors write `$XDG_STATE_HOME/telar/<name>/last-error.json` and trigger exponential backoff for that instance without affecting sibling instances; a healthy pass clears `last-error.json`. Observer errors go to `check-errors.json`, unobservable answers ([Contract](observers.md#contract)) go to `check-unobservable.json`, seat-key lookup errors go to `seat-key-errors.json`, and runner errors go to the pass log ([`host.log`](#the-host-log)) without stalling healthy [checks](../learn/02-protocols-and-needs.md#check) or [seats](../learn/03-roles-seats-and-views.md#seat).
- **Lock cooperation and shared probing:** [`telar status`](cli.md#telar-status) and `telar status --all` probe `host.lock` read-only with a non-blocking shared `flock` (never creating `host.lock`). `telar host` and `telar host --all` briefly retry (15 ms) when acquiring the exclusive `host.lock` so a concurrent shared probe does not cause a spurious skip; if another host holds `host.lock`, `telar host --all` skips that instance cleanly without contention.
- **Explicit targeting:** pass `-i <instance>` or `--instance <instance>` before a verb to target a registered instance from any directory ([Global flags](cli.md#global-flags)).
- **Cross-instance seat guard (`TELAR_SEAT`):** under [ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md), `TELAR_SEAT` enforces the cooperative CLI [seat](../learn/03-roles-seats-and-views.md#seat)-[view](../learn/03-roles-seats-and-views.md#view) convention of the local host model, not OS process authentication. Without `TELAR_SEAT`, all multi-instance operations are allowed. With `TELAR_SEAT` set, only an active seat whose [role](../learn/02-protocols-and-needs.md#role) declares `view: "all"` may run cross-instance `status`, `check`, `query`, `pause`, and `resume` (`--all` or `-i <other>`). All other verbs on a foreign instance (`update`, `use`, `replay`, `test`, `explore`, `context`, `host`, and seat verbs `show`/`read`/`answer`, including foreign `--seat <other>/<id>` selectors), `-i <instance> host`, `host --all`, and all cross-instance access from `blind`, `lineage`, closed, or unverifiable seats fail closed with `SEAT_VIEW_REFUSED`.

## The host log

`telar host --all` appends each instance's pass output and errors to `$XDG_STATE_HOME/telar/<name>/host.log`. Every line starts with the UTC time it was written, in ISO 8601 with milliseconds, then one space:

```text
2026-12-06T10:15:00.123Z RUNNER_ERROR: runner:wake: process_error: process timed out after 10000ms; ran: bb thread show 0.3s, bb thread turns 9.7s (running at deadline)
```

A call into the installation (a runner point, source, observer or action) has 10 s. When the call times out, its error ends with `ran:` and every child process the call started through its [process power](../learn/04-world-and-powers.md#powers-and-grants), in order. Each child shows its executable, its first two arguments (each cut to 40 characters) and how long it ran. `(running at deadline)` marks a child that ended after the call's deadline. `ran: nothing` means the call started no child. Other errors keep their text.

## Live reload and auto-adoption

Before each pass, `telar host` checks whether `telar.config.ts`, `telar.lock`, or any imported local module changed on disk. When any changes, it re-admits the configuration and lock, then adopts any change to `(cases, roster, rules)` onto `trail.sqlite` automatically when compatible with open [cases](../learn/01-why-telar.md#case). After acquiring the trail write lock, `telar host` re-checks the configuration fingerprint and skips the pass if files changed meanwhile so a stale loaded configuration never reverts a concurrent [`telar update`](cli.md#telar-update).

- Adoption and all total open-case moves (iterated to a fixed point, including chained parent and child moves) commit atomically in one trail transaction; remaining open cases stay on their version with the reason and are retried on later passes ([Case moves](trail.md#case-moves), [ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).
- Incompatible changes (such as changing `hooks.send` ([Send hook](../learn/03-roles-seats-and-views.md#send-hook)) or an incompatible role binding while open cases exist) are refused with `ADOPTION_REFUSED` and a fix, leaving the [trail](../learn/01-why-telar.md#trail) unchanged.
- Before adopting a binding change that displaces active runner-backed seats, `telar check`, [`telar update`](cli.md#telar-update), and `telar host` require each displaced live `holder.ref` to have a recorded cleanup route in `seat-runners.json` whose runner and options remain declared and valid. A displaced live ref with no recorded cleanup route (such as a pre-route upgraded seat) or an unavailable runner refuses with `ADOPTION_REFUSED` and leaves the trail unchanged.
- Displaced and ended seats are settled per seat: the host calls `runner.end`, then immediately commits clearing `holder.ref` (`hold_ref(None)`) and closing the seat (`close_seat`) in SQLite. Because `runner.end` runs before that commit, delivery is at-least-once: if the host stops or the SQLite commit fails in that window, the next host pass retries `runner.end` with the same `ref`, so every runner's `end` must be idempotent on an already-ended `ref` ([Seat runners](runners.md#when-the-host-calls-wake-poll-and-end)).
- Run [`telar check`](cli.md#telar-check) before editing or updating a live installation to verify open-case compatibility and displaced runner cleanup routes against the existing trail and preview any `(cases, roster, rules)` version delta.

## Upgrading telar

[`telar upgrade <version>`](cli.md#telar-upgrade) is the one install path for a telar release ([ADR 0058](../adr/0058-telar-send-and-telar-upgrade-amend-the-verb-set.md)). It checks and replays every instance with the new binary before it renames that binary over the installed one. At the top of each loop, `telar host` and `telar host --all` compare their executable's file identity (device and inode) with the one they started with. When it changed, the host executes the same path with the same arguments, under any supervisor, and the new image takes `host.lock` again. A failed exec is written to stderr and the old image keeps running. `telar upgrade` then waits, for each host that held `host.lock` at the swap, for a pass after the rename whose `last-pass.json` names the new version.

## Stuck seats

The host marks an active [seat](../learn/03-roles-seats-and-views.md#seat) stuck in `$XDG_STATE_HOME/telar/<name>/told/<seat>.json` in two cases ([ADR 0067](../adr/0067-stuck-seats-re-wake-with-backoff-and-notify-a-configured-role.md)):

- **Turn stalled:** its turn ended with identical work still owed after its single re-wake.
- **Repeated wake failure:** `runner.wake` failed with the same error on 3 consecutive passes for the same work digest (initial or follow-up wake). Passes 1 and 2 log `seat <id> (tried again on the next pass): <error>`; pass 3 logs `seat <id> marked stuck after 3 identical wake failures: <error>` and records the error on the seat's told record.

Stuck is not terminal. Entering `Stuck` arms an elapsed-time re-wake schedule controlled by [`seating.stuck.backoffMs`](runners.md#stuckseating) (a non-empty, non-decreasing list of positive millisecond intervals; default `[600_000, 1_200_000, 2_400_000]` ms: 10, 20, 40 minutes, capped at the final interval):

- While the seat is busy, while a stuck re-wake turn is still in flight, or before the elapsed-time deadline arrives on the same host clock origin, the host does not wake it. If a persisted `Stuck` deadline comes from a different host clock origin (a restart or separate `telar host --once` invocation), the host re-arms the interval from the new origin rather than treating wall-clock UTC drift as elapsed time.
- Once idle, not in flight, and at or past its deadline, a turn-stalled seat gets a stuck re-wake (`continuing: true`), stays `Stuck`, and arms the next interval after that turn finishes unchanged; a wake-failure stuck seat retries its original wake kind and exits `Stuck` on success (or stays `Stuck` and arms the next interval on failure).
- A new work digest or clearing the seat's work exits `Stuck` immediately on the next pass, resetting its backoff counter, error, and notification flag. Legacy `told/<seat>.json` files already in `Stuck` from earlier releases schedule their first backoff re-wake and supervisor notice on the first idle pass after upgrade.

When [`seating.stuck.notifyRole`](runners.md#stuckseating) is configured (a declared, non-manual [role](../learn/02-protocols-and-needs.md#role) bound `by: "all"` with a valid runner, validated by [`telar check`](cli.md#telar-check)), the host collects active stuck seats not yet notified for their current digest after each pass's per-seat loop (excluding `notifyRole` itself and seats whose work cleared before delivery), skips while `notifyRole` is busy, lazily binds `(notifyRole, all)` if unseated, and sends one batched wake (`continuing: true` when a ref exists) with each stuck seat's id, role, thread, reason or error, waiting debts, unread messages, cached [`lastReply`](runners.md#shape), and next backoff interval. Each stuck episode notifies `notifyRole` at most once per stuck work digest, and repeated notification wake failures stop retrying after 3 attempts.

[`telar status`](cli.md#telar-status) lists each stuck seat under `stuck seats` (showing `-` when initial wake failed before any runner thread existed, followed by the wake error when present) and excludes stuck seats from `working now`. In JSON (`telar status --json` and `telar status --all --json`), each `stuckSeats` entry carries `seat`, nullable `thread`, `digest`, and optional `error`.

## Liveness in telar status

At the end of each pass, `telar host` records the UTC millisecond timestamp and its own version in `$XDG_STATE_HOME/telar/<name>/last-pass.json` and clears `last-error.json`. [`telar status --json`](cli.md#telar-status) reads the [trail](../learn/01-why-telar.md#trail) read-only and reports:

- `hostRunning`: `true` while `host.lock` is held, `false` otherwise.
- `lastPassAt`: UTC ms timestamp of the last completed pass, or `null` if none is recorded.
- `hint`: present when `hostRunning` is `false` and work is waiting.

`telar status --all` inspects every registered instance read-only (never creating locks or trails). Without `--json` it prints the text view described in [`telar status`](cli.md#telar-status). With `--json` it prints `{ "instances": [...] }`. Each entry includes `instance`, `configDir`, `hostStatus` (`running`, `paused`, `stopped`, or `error`), `lastPassAt`, `lastPassVersion` (`null` for a record written before telar recorded it), optional `lastError`, `actionableDebts` (waiting non-standing [debts](../learn/03-roles-seats-and-views.md#debt)), `standingDebts` (waiting standing debts), `waitingDebts` (total waiting debts), `stuckSeats`, and active `seats` with their `holder`. Genuine `NotFound` on `host.lock` reports `stopped`, while real I/O or permission errors on `host.lock`, `last-pass.json`, `last-error.json`, `host.json`, or `trail.sqlite` surface as `hostStatus: "error"` with `lastError`.

## Running outside a terminal

`telar` installs no background service. Run `telar host` in a terminal, or supervise it with your host OS.

### macOS (launchd)

Save a LaunchAgent under `~/Library/LaunchAgents/dev.telar.<name>.plist` with `WorkingDirectory` set to the configuration directory and `ProgramArguments` set to `["/path/to/telar", "host"]` with `KeepAlive` enabled, then load it with `launchctl load`.

### Linux (systemd user service)

Create `~/.config/systemd/user/telar-<name>.service` with `WorkingDirectory=/path/to/config`, `ExecStart=/path/to/telar host`, and `Restart=on-failure`, then enable it with `systemctl --user enable --now telar-<name>.service`.

### Periodic pass (cron)

For low-frequency installations, schedule `cd /path/to/config && /path/to/telar host --once` on a cron interval. `host.lock` prevents overlapping runs.
