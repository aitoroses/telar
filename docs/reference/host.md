# Running the host

`telar host` drives an installation in a loop (`telar host --once` runs one pass and exits). It holds an exclusive lock at `$XDG_STATE_HOME/telar/<name>/host.lock` so only one host runs per installation.

## Live reload and auto-adoption

Before each pass, `telar host` checks whether `telar.config.ts` or `telar.lock` changed on disk. When either changes, it re-admits the configuration and lock, then adopts any change to `(cases, roster, rules)` onto `trail.sqlite` automatically when compatible with open cases.

- Open cases keep the `cases` version they started on ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)).
- Incompatible changes (such as changing `hooks.send` or an incompatible role binding while open cases exist) are refused with `ADOPTION_REFUSED` and a fix, leaving the trail unchanged.
- Before adopting a binding change that displaces active runner-backed seats, `telar check` and `telar host` require each displaced live `holder.ref` to have a recorded cleanup route in `seat-runners.json` whose runner and options remain declared and valid. A displaced live ref with no recorded cleanup route (such as a pre-route upgraded seat) or an unavailable runner refuses with `ADOPTION_REFUSED` and leaves the trail unchanged.
- Displaced and ended seats are settled per seat: the host calls `runner.end`, then immediately commits clearing `holder.ref` (`hold_ref(None)`) and closing the seat (`close_seat`) in SQLite. Because `runner.end` runs before that commit, delivery is at-least-once: if the host stops or the SQLite commit fails in that window, the next host pass retries `runner.end` with the same `ref`, so every runner's `end` must be idempotent on an already-ended `ref` ([Seat runners](runners.md#when-the-host-calls-wake-poll-and-end)).
- Run `telar check` before editing or updating a live installation to preview the `(cases, roster, rules)` version delta and verify open-case compatibility against the existing trail.

## Liveness in `telar status`

At the end of each pass, `telar host` records the UTC millisecond timestamp in `$XDG_STATE_HOME/telar/<name>/last-pass.json`. `telar status` reads the trail read-only and reports:

- `hostRunning`: `true` while `host.lock` is held, `false` otherwise.
- `lastPassAt`: UTC ms timestamp of the last completed pass, or `null` if none is recorded.
- `hint`: present when `hostRunning` is `false` and work is waiting.

## Running outside a terminal

`telar` installs no background service. Run `telar host` in a terminal, or supervise it with your host OS.

### macOS (`launchd`)

Save a LaunchAgent under `~/Library/LaunchAgents/dev.telar.<name>.plist` with `WorkingDirectory` set to the configuration directory and `ProgramArguments` set to `["/path/to/telar", "host"]` with `KeepAlive` enabled, then load it with `launchctl load`.

### Linux (`systemd` user service)

Create `~/.config/systemd/user/telar-<name>.service` with `WorkingDirectory=/path/to/config`, `ExecStart=/path/to/telar host`, and `Restart=on-failure`, then enable it with `systemctl --user enable --now telar-<name>.service`.

### Periodic pass (`cron`)

For low-frequency installations, schedule `cd /path/to/config && /path/to/telar host --once` on a cron interval. `host.lock` prevents overlapping runs.
