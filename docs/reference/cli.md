# CLI

The `telar` binary drives every [installation](../learn/01-why-telar.md#installation), its [trail](../learn/01-why-telar.md#trail), and its [seats](../learn/03-roles-seats-and-views.md#seat). One verb performs one act and exits ([ADR 0043](../adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). `@aitoroses/telar` also ships `telar-module` for bundling installation modules before `telar build`.

## Global flags

| Flag | Placement | Behavior |
| --- | --- | --- |
| `-i <instance>`, `--instance <instance>`, `--instance=<instance>` | Before or after the verb | Targets a registered instance from any directory without changing `context.json`. Refused with `--all`, with a positional instance on `pause`/`resume`, with no verb, and with `init`, `use`, `retire`, `upgrade` or `build`. |
| `--color <auto\|always\|never>` | Before or after the verb | Sets color for a verb's output. Help and usage errors are colored only on a terminal, and never when `NO_COLOR` is set or `CLICOLOR=0`. |
| `-V`, `-v`, `--version` | Alone | Prints `telar <version>` and exits `0`. |
| `-h`, `--help`, `help [<verb>]` | Anywhere | Prints usage, flags with their defaults and examples, for telar or for one verb, and exits `0`. |

Bare `telar` prints the case-centred [`telar status`](#telar-status) text view (`telar.status/2`) and exits `0`: the resolved instance ([Instance resolution](#instance-resolution)), every registered instance when none resolves, or a one-line onboarding message when no instance is registered. `telar --help` prints the help.

```text
acme · host ok · 5.0.0 · team-kit v0.24.0 · 12s ago

stuck       nothing
running
  c-000003  Ship P4  building · builder · 4m
waiting
  c-000004  Queued slice  waiting for slot build (2/2) · 2m

next: telar case <id>
```

## Output, refusals and exit codes

Every verb prints text on a terminal and on a pipe alike. `--json` selects JSON on the verbs that have it: `status`, `cases`, `case`, `show`, `check --all` and `query`.

A refusal goes to stdout in the verb's format. Text is the message and its code, then the fix when it has one:

```text
error: instance nosuch has no configuration directory on this machine (NO_CONFIG)
  try: Run telar where its telar.config.ts is, or run telar host there once.
```

A refusal that names a step guide adds a `  guide: <guide>` line. With `--json` the refusal is `{"error":{"code":...,"message":...,"fix":...}}`, with `guide` when present. Stderr carries only diagnostics, such as the `no instance chosen` line below.

| Exit code | Meaning |
| --- | --- |
| `0` | Success, including a no-op and an empty result. |
| `1` | A refusal. The code in the output says which. |
| `2` | Usage: an unknown verb (with a suggestion, such as `telar stauts` suggesting `status`), an unknown flag (with the verb's usage), or a missing argument. `explore` also exits `2` on a scenario that fails to seed. |

## Instance resolution

Every context-aware verb resolves its instance by the first match of:

1. `-i`/`--instance`;
2. `TELAR_SEAT`;
3. the nearest ancestor `telar.config.ts`;
4. the active instance written by `telar use`;
5. the only registered instance, when exactly one instance is registered and its `host.json` is valid.

Resolving by `telar.config.ts` (rule 3, and the check that a `TELAR_SEAT` instance matches the nearest one) evaluates the configuration. A configuration without a `name` refuses with `INVALID_CONFIG`; any other evaluation failure refuses with its own code, such as `INSTALLATION_RELEASE_UNCACHED` for a seat whose host has not cached the installation's release.

When nothing resolves and at least one instance is registered, `status` (except [`status --surface`](#telar-status---surface)), `query <name>` and `check` run as their `--all` form. Stdout and the exit code are those of `--all`, and stderr gets one line:

```text
no instance chosen; showing all 2 (home, telar). Pick one with telar use <instance>.
```

Every other verb refuses with `NO_INSTANCE` and writes nothing. The refusal names the registered instances and the fix `Pick one with telar use <instance>, or pass -i <instance>.`

With no instance registered, nothing falls back: every context-aware verb, `status`, `query <name>` and `check` included, refuses with `NO_INSTANCE` and the fix `Start one with telar init <installation>.`

## Registration

`telar init`, `telar check` (without `TELAR_SEAT`) and `telar host` register the instance in `$XDG_CONFIG_HOME/telar/<instance>/host.json`, with `configDir` set to the checkout ([ADR 0059](../adr/0059-a-registration-starts-paused-and-only-resume-lets-the-host-run-it.md)):

1. A new registration starts paused, and the verb prints one line on stderr:

   ```text
   REGISTERED alpha paused: run telar resume alpha to let telar host --all run it
   ```

2. [`telar resume <instance>`](#telar-resume) is the one way to let [`telar host --all`](host.md#multi-instance-supervision-pause-and-resume) run it. A scratch `telar init` or `telar check` never makes a running `telar host --all` run that installation.
3. An active registration is never repointed. When `configDir` names another directory and the instance is not paused, the verb refuses with `INSTANCE_ELSEWHERE` and leaves `host.json` unchanged. A symlink or another spelling of the same directory is the same checkout, and for the same checkout the verb writes nothing to `host.json`.
4. A paused registration moves to the new checkout and stays paused, and the verb prints the `REGISTERED` line.

Single-instance `telar host` runs its own checkout whether or not the registration is paused. To move a running instance to another checkout:

```sh
telar pause alpha
cd ../alpha-new && telar check
telar resume alpha
```

## Environment variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `TELAR_SEAT` | Unset (host view) | Acts as `<instance>/<seat>`. Limits cross-instance `status`, `check`, `query`, `pause`, and `resume` to active seats with `view: "all"` ([Multi-instance supervision, pause and resume](host.md#multi-instance-supervision-pause-and-resume)). |
| `TELAR_RELEASE_CACHE` | Set by the host for runtime seats | Under `TELAR_SEAT`, the absolute directory the release lookup reads `github:` release assets from, read-only, instead of `XDG_CACHE_HOME/telar/releases/` ([Seat workspace roots and shared caches](host.md#seat-workspace-roots-and-shared-caches)). Ignored without `TELAR_SEAT`. |
| `TELAR_HYPERLINKS` | Terminal detection | Controls OSC 8 clickable links on a TTY: `1` enables them, `0` disables them, and unset uses terminal hyperlink detection. Pipes never emit OSC 8 links regardless of `TELAR_HYPERLINKS` and always print full raw URLs; `NO_COLOR=1` strips color while keeping OSC 8 links on a TTY. |
| `TELAR_PAGER`, `PAGER` | `less -FRX` | Pager command used by [`telar case`](#telar-case) `--story` and `--data`, [`telar show`](#telar-show) `--full`, and [`telar query`](#telar-query) when `--fields` includes a `text` column, when stdout is a TTY taller than the screen height (`--no-pager` or `--watch` bypasses it). |
| `XDG_CONFIG_HOME` | `$HOME/.config` | Stores `telar/context.json` and per-instance `telar/<instance>/host.json`. |
| `XDG_DATA_HOME` | `$HOME/.local/share` | Stores each instance's `telar/<instance>/trail.sqlite` ([Trail](trail.md)). |
| `XDG_STATE_HOME` | `$HOME/.local/state` | Stores `telar/<instance>/host.lock`, `host.log`, `last-pass.json`, `last-error.json`, `check-errors.json`, `check-unobservable.json`, `seat-key-errors.json`, `runner-errors.json`, `seat-runners.json`, `holds/<seat>.json` ([Holds and `telar attach`](host.md#holds-and-telar-attach)), and granted roots. |
| `XDG_CACHE_HOME` | `$HOME/.cache` | Caches downloaded `github:<owner>/<repo>@<tag>` release assets under `telar/releases/`, and telar's own release assets under `telar/releases/telar/v<version>/`. A verb under `TELAR_SEAT` never downloads a release: when it is not cached it refuses with `INSTALLATION_RELEASE_UNCACHED`, whose fix is `telar check` run as the host. |

## Instance setup and supervision

### `telar init`

```sh
telar init <installation>
```

Creates `telar.config.ts`, `telar.lock` ([The lock](lock.md)), `tsconfig.json`, and editor types under `.telar/types/` for `<installation>` (a local file path or `github:<owner>/<repo>@<tag>`), registers the instance, paused ([Registration](#registration)), and prints `INITIALIZED telar.config.ts`. Does not accept `-i`/`--instance`. Refuses with `INIT_FAILED` (including when `telar.config.ts` already exists), `INSTANCE_ELSEWHERE`, `INSTALLATION_EXPORT_MISSING`, `INVALID_INSTALLATION`, or `INSTALLATION_RELEASE`. See [Installation](../learn/01-why-telar.md#installation).

### `telar use`

```sh
telar use <instance>
```

Writes `<instance>` to `$XDG_CONFIG_HOME/telar/context.json` (`telar.context/1`) as the fallback active instance and prints `USING <instance>`. Does not accept `-i`/`--instance`. Refuses with `UNKNOWN_INSTANCE` when the instance is not registered on this machine, `SEAT_VIEW_REFUSED` when `TELAR_SEAT` names another instance, `HOME_ERROR`, or `INVALID_CONTEXT`. See [Installation](../learn/01-why-telar.md#installation).

### `telar context`

```sh
telar context
```

Prints one JSON object naming the resolved `instance`, optional `seat`, resolution `rule` (`explicit`, `TELAR_SEAT`, `config`, `active`, or `only`; see [Instance resolution](#instance-resolution)), optional `configDir`, and `trail` path. Refuses with `NO_INSTANCE`, `INVALID_SEAT`, `INVALID_CONFIG`, `INVALID_CONTEXT`, `CONFIG_MISMATCH`, `SEAT_VIEW_REFUSED`, or `HOME_ERROR`. See [Trail](../learn/01-why-telar.md#trail) and [Seat](../learn/03-roles-seats-and-views.md#seat).

### `telar completion`

```sh
telar completion <zsh|bash|fish>
```

Prints a dynamic shell completion script for `zsh`, `bash`, or `fish` (with no hidden completion subcommand). Source the script in your shell (`source <(telar completion zsh)`, `source <(telar completion bash)`, or `telar completion fish | source`) to complete verbs, flags, live case ids with titles, declared views with summaries, view arguments, comma-separated `--fields`, roles, seats, protocols, states, and registered instances. Dynamic trail completions open the trail read-only at most once from the [engine checkpoint](host.md#engine-checkpoint) (replaying zero trail facts when warm and never writing locks, trails, or checkpoint files), listing open cases before closed or cancelled cases. When no instance resolves, dynamic trail completions silently return empty. Does not accept `-i`/`--instance`. See [Drive telar](../quickstart/drive-telar.md#1-enable-shell-completion) and [Case](../learn/01-why-telar.md#case).

### `telar pause`

```sh
telar pause [instance]
```

Pauses `[instance]` (or the resolved instance) from multi-instance supervision and prints `PAUSED <instance>`. Cannot combine `[instance]` with `-i`/`--instance`. Refuses with `UNKNOWN_INSTANCE`, `NO_INSTANCE`, `SEAT_VIEW_REFUSED`, or `HOME_ERROR`. See [Multi-instance supervision, pause and resume](host.md#multi-instance-supervision-pause-and-resume) for the `host.json` pause contract, [Installation](../learn/01-why-telar.md#installation), and [View](../learn/03-roles-seats-and-views.md#view).

### `telar resume`

```sh
telar resume [instance]
```

Resumes `[instance]` (or the resolved instance) for multi-instance supervision and prints `RESUMED <instance>`. It is the one way to let `telar host --all` run a new registration ([Registration](#registration)). Cannot combine `[instance]` with `-i`/`--instance`. Refuses with `UNKNOWN_INSTANCE`, `NO_INSTANCE`, `SEAT_VIEW_REFUSED`, or `HOME_ERROR`. See [Multi-instance supervision, pause and resume](host.md#multi-instance-supervision-pause-and-resume) for the `host.json` pause contract, [Installation](../learn/01-why-telar.md#installation), and [View](../learn/03-roles-seats-and-views.md#view).

### `telar retire`

```sh
telar retire <instance>
```

Ends `<instance>` on this machine and keeps its trail ([ADR 0055](../adr/0055-telar-retire-ends-an-installation-and-keeps-its-trail.md)). It holds `host.lock` for the whole run, pauses the instance and prints `PAUSED <instance>`. It then ends every active seat the way `telar host` ends an ended seat (bypassing any runner backoff window; see [Stuck seats](host.md#stuck-seats)): the runner's `end`, then the cleared runner ref, then `seat-closed` on the trail. A manual seat is only closed. It prints `CLOSED <seat>` for each seat it closes. Last, it moves `<config root>/<instance>` to `<config root>/_archive/<instance>-<YYYY-MM-DD>` (with `-2`, `-3` and so on when taken), removes `context.json` if it names the instance, and prints `RETIRED <instance> <archive path>`.

The trail, the state directory and the configuration checkout stay. `telar -i <instance> replay` still reads the trail, and `telar check` or `telar host` in the checkout registers the instance again, paused ([Registration](#registration)). A run after success prints `RETIRED <instance> (already)` and exits `0`. The instance is always the argument, and `-i`/`--instance` is refused. Refuses with `RETIRE_SEATS_OPEN` when a runner's `end` fails, leaving the instance paused and registered so that a second run resumes, with `RETIRE_HOME_OVERLAP`, before it pauses anything, when the instance's config home is a symlink or lies on the way to its share directory, trail, state directory or config checkout, by any spelling (a symlink, `..` or a case variant), because it compares filesystem identity and not paths, and with `SEAT_VIEW_REFUSED`, `UNKNOWN_INSTANCE`, `HOST_RUNNING`, or `HOME_ERROR`. See [Multi-instance supervision, pause and resume](host.md#multi-instance-supervision-pause-and-resume), [Seat](../learn/03-roles-seats-and-views.md#seat), and [Trail](../learn/01-why-telar.md#trail).

### `telar upgrade`

```sh
telar upgrade <version>
```

Installs telar release `<version>` (`x.y.z` or `vx.y.z`) over the running binary ([ADR 0058](../adr/0058-telar-send-and-telar-upgrade-amend-the-verb-set.md)). When `<version>` is the running version it prints `telar <version> is already installed`, exits `0` and writes nothing. Otherwise it downloads `telar-<target>.tar.gz` and its `.sha256` from the release into `XDG_CACHE_HOME`, checks the sha256, unpacks the binary and requires its `--version` to exit `0` and print `telar <version>`. With the new binary it runs `check --all`, then `-i <instance> replay` for every registered instance that has a trail, paused or not. Then it writes the new binary beside the real path of the running one, renames it over that path, and prints `INSTALLED telar <version> at <path>`. Last, it waits up to 2 minutes for every host that held `host.lock` at the swap to record a pass by `<version>` after the rename ([Upgrading telar](host.md#upgrading-telar)) and prints `UPGRADED <old> -> <version>`, with `; no host is running` when none is. Every refusal before the swap leaves the installed binary byte-identical. `-i`/`--instance` is refused. Refuses with `UPGRADE_INVALID_VERSION`, `UPGRADE_UNSUPPORTED_TARGET`, `UPGRADE_DOWNLOAD`, `UPGRADE_CHECKSUM`, `UPGRADE_UNPACK`, `UPGRADE_VERSION_MISMATCH`, `UPGRADE_CHECK_FAILED` or `UPGRADE_REPLAY_FAILED` (naming the instance), `UPGRADE_SWAP` (also when it cannot tell whether an instance's host is running, naming the instance), `UPGRADE_NO_HOST_PASS` (the binary is installed), or `SEAT_VIEW_REFUSED`. See [Installation](../learn/01-why-telar.md#installation) and [Trail](../learn/01-why-telar.md#trail).

### `telar update`

```sh
telar update
```

Re-hashes every installation module imported by `telar.config.ts`, prints each source with its unchanged, changed (`<old> -> <new>`), or `new` SHA-256, rewrites `telar.lock`, refreshes `.telar/types/` if present, and prints `UPDATED telar.lock`. When the installation is registered to another checkout and either a trail exists or the registration is active, it refuses with `INSTANCE_ELSEWHERE` before writing `telar.lock`; a paused pre-trail registration at another checkout allows writing only `telar.lock` and `.telar/types/` ([Registration](#registration)). When this checkout is already registered under a different name, it refuses with `CONFIG_NAME_CHANGED` without modifying `telar.lock` or the trail. When no trail exists yet on this machine, it writes only the lockfile and types. When a trail already exists for this checkout, it admits the configuration and runs adoption preflight ([Live reload and auto-adoption](host.md#live-reload-and-auto-adoption)) before replacing `telar.lock` (so any refusal leaves both the trail and the lockfile untouched), then adopts the spec and moves every open case whose move is total to a fixed point in one trail transaction ([Case moves](trail.md#case-moves)), printing any version delta and `MOVE`/`PINNED` lines after `UPDATED telar.lock`. Refuses with `CONFIG_NOT_FOUND`, `INSTANCE_ELSEWHERE`, `CONFIG_NAME_CHANGED`, `ADOPTION_REFUSED`, `OBSERVER_BREAKS_OPEN_CASE`, `PLUGIN_REQUIRED`, `CHECK_FAILED`, `NO_INSTANCE`, `NO_CONFIG`, or `SEAT_VIEW_REFUSED`. See [The lock](lock.md), [Installation](../learn/01-why-telar.md#installation), and [Trail](../learn/01-why-telar.md#trail).

### `telar check`

```sh
telar check [--all] [--json]
```

Type-checks `telar.config.ts`, verifies [`telar.lock`](lock.md), admits the installation spec and world seams (seating, [surfaces](runners.md#surface-plugins), sources, observers, actions), runs `pack` scenarios, checks trail adoption readiness ([Live reload and auto-adoption](host.md#live-reload-and-auto-adoption)), invokes the installation's optional `install:warn` hook on a disposable transport only when `"install:warn"` is listed in `declare.fills` (with optional read-only `GET`/`HEAD` network power, including `bearerSecret: "github:token"` when granted in `roster.grants` and `capabilities: ["network"]` is declared), registers the instance (when run without `TELAR_SEAT`, see [Registration](#registration)), and prints `CHECKED <name> (<n> scenarios, replay ok, cases <hash>)`. Any warnings returned by `install:warn` print as `WARN <path>: <message> (fix: <fix>)` right after `CHECKED` and never fail the check; installations that do not declare `"install:warn"` in `declare.fills` are never called, and transient probe or network errors degrade to a non-blocking `WARN check.warn: ...` line. `install:warn` runs only in `telar check` and never in `telar host`, `telar update`, `telar test`, or `telar explore`. It then prints one `STUCK <case> <why>` line for each stranded open case that has a [broken gate](observers.md#contract) (unobservable or errored check) or a spent step, with those diagnostics joined by `; `. Runner incidents such as wake failures and ended-idle seats appear in [`telar status`](#telar-status) rather than `telar check`. Then it previews [case moves](trail.md#case-moves) against the checked spec: one `MOVE <case> <from> -> <to>` line for each open case the next host pass would move, ending in ` upcast <id>` when the move runs the protocol's [upcaster](trail.md#upcasts), and one `PINNED <case> <why>` line for each one that would stay on its version, including a case whose moved checks the installation's observers refuse. The exit code stays `0`. With `--json` (single instance), prints `{"instance":...,"ok":true,"scenarios":...,"cases":...,"warnings":[...]}` on success. With `--all`, checks every non-paused registered instance read-only in one shot (never writing `host.json`, type-check cache markers, or downloading uncached GitHub release assets into `XDG_CACHE_HOME`), skips paused instances cleanly, verifies each checkout still declares its registered name (`CONFIG_NAME_CHANGED`), surfaces trail probe errors (`TRAIL_ERROR`), isolates per-instance errors (missing `configDir`, bad config, check failures, invalid registration), prints an aligned table (noting warning counts in `STATUS` and printing `<instance>: WARN ...` lines below when warnings are emitted), or with `--json` `{"instances":[{"instance":...,"ok":...,"warnings"?:[...],"paused"?:true,"error"?:...}]}`, and exits `1` if any non-paused instance fails. Cross-instance `TELAR_SEAT` checks (`-i <other> check` and `check --all`) use the same read-only cache policy. Combining `-i`/`--instance` with `--all` is refused. Refuses with `LOCK_STALE`, `ADOPTION_REFUSED`, `PLUGIN_REQUIRED`, `CONFIG_NAME_CHANGED`, `INSTANCE_ELSEWHERE`, `CHECK_FAILED`, `INVALID_CONFIG`, `UNKNOWN_SURFACE` (a `surfaces` key the installation does not declare), `INVALID_SURFACE` (a surface `cfg` its plugin refuses), `NO_INSTANCE`, `NO_CONFIG`, `HOME_ERROR`, or `SEAT_VIEW_REFUSED`. See [Installation](../learn/01-why-telar.md#installation) and [Trail](../learn/01-why-telar.md#trail).

### `telar attach`

```sh
telar attach <seat-or-role> [--now] [--surface <id>]
```

Use `telar attach reviewer` when one active seat has that role. To choose the installation, use `telar attach acme/reviewer`. With several matches, `AMBIGUOUS_SEAT` lists each seat with its case, ancestor case or field value, such as `project=alpha`. Shell completion shows the same detail beside each active seat id. Retry with an id such as `telar attach acme/s-000001`. An exact seat id always wins, even if closed. With no match, the command returns `UNKNOWN_SEAT`. Selection happens before any hold or cancellation, including with `--now`.

The command hands the terminal to the active seat's native session and returns the seat to the host when that session exits ([ADR 0074](../adr/0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md)). It asks the installation's surface port to admit `--surface`; with no `--surface` it uses the role's `seating.roles.<role>.surface`, and with neither the port resolves to `telar.std/surface/terminal/1` ([Surface plugins](runners.md#surface-plugins)). On a [live seat](host.md#live-mode-runtime-seats) the host closes the open adapter before it marks the hold ready, and reopens it on the same session after the release. In the trail write that would take the hold, it first refuses with `ATTACH_BLOCKED` while a completion record exists for the seat ([Staged completion](host.md#staged-completion)), before it looks for a live holder, so the hold already on the seat stays as it was. Otherwise it takes the hold in that one write. If a host is running, it waits until that host has finished the seat's turn and marked the hold ready. It then checks that the seat's last turn proved its exit, passes the seat's workspace (the same `work` directory a background turn uses, see [Seat workspace roots](host.md#seat-workspace-roots-and-shared-caches)) to `runtime:resume-cmd` and `surface:attach`, with the held seat as the runtime's [resume `context`](runners.md#runtime-plugins), and runs the returned command with inherited stdin, stdout and stderr, `TELAR_SEAT=<instance>/<seat>`, and the surface's `cwd` (by default the seat's workspace). While the command runs, `telar attach` catches `SIGINT` and `SIGQUIT`, so Ctrl-C reaches the native tool, which runs with default dispositions. When the native process exits, it reads the transcript from `runtime:transcript-path`, calls [`runtime:since`](runners.md#runtime-plugins), records one `work-recorded` with outcome `done`, the profile, the session, the evidence readings and the seat's cases ([Work and its cost](trail.md#work-and-its-cost)), clears the seat's stale turn record, runner failure and stuck notice, and releases the hold. The `work-recorded` and the release are stamped with the time after the native process exits, never the time attach started. It exits `0` once it has recorded and released, whatever the native process's exit status. `--now` asks the host to cancel the running turn instead of waiting. There is no release verb: the hold, its liveness and `--now` live in [Holds and `telar attach`](host.md#holds-and-telar-attach). Refused under `TELAR_SEAT` with `SEAT_VIEW_REFUSED`. Refuses with `UNKNOWN_SEAT`, `SEAT_CLOSED`, `ATTACH_UNSUPPORTED` (the role has no runtime profile, its runtime has no resume command, or the surface is a [conversation surface](runners.md#conversation-surfaces), which is refused before any hold, so `--now` cancels nothing), `NO_SESSION` (the seat has no session to resume yet), `SEAT_HELD` (a live holder already holds the seat, or the hold was cleared while attach waited), `ATTACH_BLOCKED` (a completion record exists for the seat, checked before the hold and so ahead of `SEAT_HELD`; or the seat's last turn has an unresolved launch or a live ACP process group), `INVALID_SURFACE` (a surface `cfg` its plugin refuses), `UNKNOWN_SURFACE` (a `--surface` the installation does not declare), or `ATTACH_FAILED` (the command could not start, for example its executable or its interpreter is missing, or it is not executable; attach then records no work and releases the hold). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `telar interview`

Ask one question about the work of a [closed seat](../learn/03-roles-seats-and-views.md#seat).
Run from an operator
shell with the project's permission. Take the seat and the work fact from
the same recorded turn. Provide a UTF-8 question file or use standard input.

```sh
printf '%s\n' 'What told you the work was ready?' | telar interview s-000012 f-000345 - --json
```

Use the same pair for a follow-up. The work fact selects the **whole native
session**, including later work in it. The first call seeds a private copy.
Later questions and answers stay in that copy. The original remains intact.
Each call can send context to a provider and incur a charge. The service
limit is 100 seconds. Claude requests one Sonnet turn with a USD 1 client
budget. ACP uses the isolated client's model selection and has no dollar cap.

Text output is the answer. JSON returns `seat`, `work` and `recollection`.
For Claude Code, `usd` estimates the new reply using the recorded profile's
`pricing` entry for the exact model. The client’s session total includes
earlier work. Telar ignores it and counts one new message once, even when
several blocks repeat its token counts. The estimate excludes other calls.
Missing rates for used tokens, incomplete or conflicting counts, or multiple
message IDs leave `usd` absent. An absent value means unknown, including for ACP.
Keep that distinction when adding the interview to an analysis subtotal.
Verify the answer against independent evidence before recording a redacted
summary. Telar writes no question, answer or work charge to the trail.
Keep questions within 4,096 bytes and histories within 64 MiB.

Use a Linux account under `/home` with a systemd user manager, private
mounts and a working provider login. The recorded profile must still
exist. Telar chooses the client from that profile. No schedule is needed.

| Profile | Isolated continuation |
| --- | --- |
| Claude Code | `claude-project`, dedicated `CLAUDE_CONFIG_DIR` and `["claude", "--resume", "{session}"]`. The native client under `~/.local/share/claude/versions/` runs with tools and hooks disabled. Its read-only profile has the projects tree replaced by a private copy. |
| Codex | `npx -y @agentclientprotocol/codex-acp@<version>` with one matching cached package, the bundled Linux Codex binary and Node LTS under mise. Telar copies the unique dated rollout from `~/.codex/sessions` and requests read-only mode with shell, web search and apps disabled. |
| Antigravity | `~/.local/bin/agy acp` from the standard installation. Telar copies a settled database from `~/.gemini/antigravity-cli/conversations` and requests sandbox mode without default customizations. |
| Standalone ACP | An absolute executable under the user's home, no arguments and an absolute `transcriptDir` under that home. The adapter must work with a clean environment and load and update only `<session>.jsonl` in the mounted directory. |

ACP requires `session/load`. Only use trusted clients that store continuation
state locally and can answer without tools. The client has network access.
Telar grants no filesystem, terminal or permission requests over ACP. It
rejects reported tool use during the answer. These checks cannot constrain
a provider that updates a remote session by ID. Work environment settings
are omitted. Codex and Antigravity use read-only native login mounts.

On `INTERVIEW_REFUSED`, check the seat, source, login and isolation support.
Claude Code can report a budget or turn limit, an authentication failure
or a rate limit. An unsuccessful exit alone does not establish a cause.
If unavailable, use recorded evidence and document the gap. A failed
client may have incurred a charge. Telar discards the working copy on
failure. Private histories stay under
`$XDG_STATE_HOME/telar/<instance>/interviews/` until removed by the operator
while idle. Claude uses the session directory. ACP uses a directory keyed
by the profile and session and refuses a changed original.
See [ADR 0095](../adr/0095-isolated-interviews.md).

### `telar host`

```sh
telar host [--all] [--once]
```

Runs one installation continuously or one pass with `--once`, after it registers the instance ([Registration](#registration)); pass `--all` to supervise every non-paused registered installation (or `--all --once` for one pass across unlocked instances). Locking, multi-instance supervision, and live reload live in [Running the host](host.md). Combining `-i`/`--instance` with `--all` is refused. Under `TELAR_SEAT`, both `telar host --all` (with or without `--once`) and `-i`/`--instance <instance> host` are refused with `SEAT_VIEW_REFUSED`, while plain single-instance `telar host` (including `--once`) without `-i`/`--instance` does not apply that refusal and instead resolves the `TELAR_SEAT` instance's config directory; unset `TELAR_SEAT` before running a host. Refuses with `HOST_RUNNING`, `INSTANCE_ELSEWHERE`, `ADOPTION_REFUSED`, `LOCK_STALE`, `SEAT_VIEW_REFUSED`, `NO_INSTANCE`, or `NO_CONFIG`. See [Running the host](host.md), [Installation](../learn/01-why-telar.md#installation), and [Trail](../learn/01-why-telar.md#trail).

### `telar status`

```sh
telar status [--all] [--all-cases] [--since <dur|date>] [--check] [--watch] [--json]
telar [-i <instance>] status --surface <id> [--watch]
```

Opens each trail read-only at most once from the [engine checkpoint](host.md#engine-checkpoint) (replaying zero trail facts when warm, including `--since` counts and active [`telar ask`](#telar-ask) inbox items; writing no locks, cache files, or trails) and reads its persisted [disk budget](host.md#disk-budget) from `host.json`, then renders the case-centred `telar.status/2` view ([schema](../design/telar.status.v2.schema.json)), both as text and with `--json`. With `--all`, it inspects every registered instance read-only. Open questions recorded by active seats via [`telar ask`](#telar-ask) appear under each instance's `inbox` list (`instances[].inbox` in JSON, omitted when empty). Each text `inbox` line starts with the question's fact id, which [`telar reply`](#telar-reply) takes. A question stays listed with its original id and text until the User replies to it or its seat closes. Seat and thread identifiers never appear in text `telar status`, except that an ask row of [`telar status --surface`](#telar-status---surface) names the asking `<instance>/<seat>`; inspect one case with [`telar case <id>`](#telar-case) to see seat and thread details. See [Liveness in telar status](host.md#liveness-in-telar-status) for host liveness fields.

```text
acme · host ok · 5.0.0 · team-kit v0.24.0 · 12s ago
  imports  acme/team-kit@v0.24.0
  disk  12.4 MiB / 50.0 GiB (share 2.1 MiB, state 10.3 MiB)

your turn
  Approve release?  https://chat.example/t/release
stuck
  c-000005  Ship release  merge-requested · waits on github.merged {"repo":"api"}: no pull request · 4m
running
  c-000003  Build feature  open · worker · 4m
waiting     9 cases
  6 cases depend on c-000003
  2 cases depend on c-000003 + c-000005
  c-000004  Queued work  waiting for slot build (2/2) · 2m
idle        3 cases
details: telar status --all-cases

next: telar case <id>
```

The text summary counts each waiting case once. In this example, eight cases depend on other cases and one needs a free slot. Follow a listed prerequisite with `telar case <id>`. Use `telar status --all-cases` to see each case, its immediate wait and its age. Add `--all` to inspect every instance.

When a case waits for several others, the summary drops each closed prerequisite from the group label. If the remaining prerequisite is itself waiting for a check or a free slot, its own line stays visible alongside the count of cases that depend on it.

In both one-shot and `--watch` output, two or more cases form a group when their dependencies lead to the same set of up to four visible prerequisites in the same instance. A question number refers to its position under `your turn`. Checks, messages, retry notes, mixed waits, cycles and incomplete chains keep their own lines. JSON always includes the full lists.

Several waiting cases can lead to a single idle case. The summary shows its ID, an `(idle)` label, a short title and the case's recorded state. When the idle list is collapsed, even a single dependent shows that destination. For example, `3 cases depend on c-000005 (idle) Confirm the rollout  observing · last step 4m ago` means there are three dependent cases and no current action recorded on their common prerequisite, which sits in the recorded state `observing`. The age is the time since that destination's last recorded step, the same value as the detail view and `/idle/N/ageMs`. It does not date when the wait began or say who acts. The state is a recorded value only: it does not say who acts next or whether the work should close. Inspect `telar case c-000005` for ownership, the last decision and available steps. An old title alone cannot tell you whether the work is obsolete.

When one group covers every waiting case and its only prerequisite is a single idle case, the text footer reads `next: telar case c-000005` (`telar case acme/c-000005` under `--all`) so you can run it as printed. The footer stays `telar case <id>` unless all of these hold: nothing is under `your turn`, `stuck` or `running`; the case ID appears once in the summary; the instance reports no hint, error, unobservable check, check error, seat-key error or runner error; the command does not use `--check`; and, without `--all`, you did not pick the instance with `-i`, because the printed command would not carry that choice. `--all-cases` and the JSON `next` always keep `telar case <id>`.

Each status document carries:

- `instances`: one entry per inspected instance with `name`, `host` (`ok`, `stale`, `stopped`, `paused`, or `error`), `telarVersion`, `cliVersion` (when the binary version differs), `installName`, `installVersion`, `imports`, `lastPassAt`, `lastPassAgeMs`, optional `hint` (when stopped with waiting work), optional `error`, optional `disk` (`totalBytes`, `shareBytes`, `stateBytes`, `budgetBytes`, `overBudget`; rendered with `[over budget]` when exceeded) or mutually exclusive `diskLowerBound` (`totalBytesAtLeast`, `shareBytes`, `stateBytesAtLeast`, `budgetBytes`, `overBudget`, `reason`; rendered with `at least` and `[incomplete]` when a managed seat temp descendant is unreadable, see [Disk budget](host.md#disk-budget)), and non-empty `unobservable`, `checkErrors`, `seatKeyErrors`, `runnerErrors` (`role`, `operation`, `code`, `message`, `consecutiveFailures`, `sinceMs`, `nextRetryAtMs`; no seat or thread IDs), `pinned`, `rotatedSeats` (`role`, optional `case`, `rotations`), `heldSeats` (`role`, optional `case`, `surface`; seats held by [`telar attach`](#telar-attach), rendered as one `held` line each; see [Holds and `telar attach`](host.md#holds-and-telar-attach)), and `checks` (under `--check`).
- Open-case groups rendered in order (`stuck`, `running`, `waiting` show `nothing` when empty; `your turn` and `idle` render only when non-empty):
  - `your turn` (`yourTurn`): open cases where a manual role owes an answer: a waiting, blocking state debt, or an ack whose message declares an answer schema (telar#544). An unread message, a built-in `ack` or a standing debt of a manual role never puts a case here; `roles` lists only the manual roles that owe the answer. Rendered as one plain line showing `question` and `link` (clickable OSC 8 anchor using `linkLabel` on a TTY, raw URL in plain text; no case/seat/message IDs, state names, role names, or debt kinds) and omitted completely when empty. `question` resolves purely from the trail via `display.prompt`, else the first non-empty line of an unread delivered message for the manual seat, else `display.title`; `link` resolves via `display.link`, else an active manual seat's `holder["url"]` or a case-data `url` ref (absolute `http://` or `https://` URLs with a host). `--json` includes `question`, optional `link`/`linkLabel`, and machine fields (`case`, `instance`, `protocol`, `state`, `title`, `roles`, `sinceMs`, `ageMs`).
  - `stuck`: open cases whose actionable seat ended idle without acting (with `; host retries at <time>` while a [host retry](host.md#stuck-seats) is pending), failed wake, or hit repeated runner failures (`runner failed (<op>): <message>`, see [Stuck seats](host.md#stuck-seats); with optional `lastReply`), or cases stranded on a [broken gate](observers.md#contract) (rendered with `[gate broken]`) or deadlock.
  - `running` includes cases actionable by an automated role. After an agent reads the last message, an otherwise idle case stays here while the active turn and the working seat both name it. An unrelated manual seat with the same role does not move that case to `your turn`. Age starts at the woken turn when recorded and falls back to the last step time.
  - `waiting`: open cases where no role can act yet, each stating its exact missing need (`waiting on <case> (<state>)`, with `cancelled` in place of the state for a cancelled case, `waiting for slot <name> (<used>/<limit>)`, `waiting on check <id>`, `waiting on child <protocol>`, etc.), or, when only manual roles have messages to read or built-in acks to give, `<role> to read <message-kind>` or `<role> to ack <message>` (comma-separated), annotated with `(retrying after <SAFE_CODE>)` after a first-pass observer error ([Contract](observers.md#contract)).
  - `idle`: open cases with no waiting debt, open unread message, active wait, or open receipt deadline (such as optional-only, reserved-authorization, exhausted-bound, or standing-only cases), rendered as `idle · last step <age> ago` using the last step time (reset by same-state steps).
- `--since <dur|date>`: adds a `since` block counting cases `opened`, `closed`, and `cancelled` at or after the duration (`1h`, `7d`) or ISO-8601 date.
- `--check`: populates per-instance health `checks` (`trail`, `host`, `stuck`, `unobservable`, `runner`, `disk`) and exits `1` when any case is stuck or any check fails, including when an installation exceeds its [disk budget](host.md#disk-budget), its disk measurement is incomplete (`diskLowerBound`), or its configured budget cannot be verified (`0` when healthy). Nothing is pruned automatically.
- `--watch`: watches each inspected instance's trail (including SQLite WAL updates) and measured share and state directory trees with no polling loop, redrawing on a TTY or emitting one NDJSON line per change with `--json` (quiet when idle; ordinary byte-count changes within the same `budgetBytes`, completeness, and `overBudget` state are suppressed, while completeness or budget transitions wake and emit immediately; see [Disk budget](host.md#disk-budget) for scoped seat-temp watch recovery and failure behavior).
- `next`: follow-up command (`telar case <id>`).

#### `telar status --surface`

`--surface <id>` prints one instance's inbox as the installation's [surface plugin](runners.md#surface-plugins) `<id>` projects it ([ADR 0079](../adr/0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md)). It is an Operator mode:

- It resolves exactly one instance by the normal rules and keeps it for the whole command. It never falls back to `--all`: with no instance chosen it refuses with `NO_INSTANCE`, and its fix never suggests `--all`: an unregistered or ambiguous configuration directory gets `Pass -i <instance>, run telar use <instance>, or register this directory's instance with telar check.` It cannot be combined with `--all`, `--all-cases`, `--json`, `--since` or `--check` (a usage error, exit `2`), and any `TELAR_SEAT` refuses with `STATUS_NEEDS_HOST`, even with `-i` or a `view: "all"` seat.
- It builds the instance's `telar.status/2` document, loads the locked installation read-only (no lock, cache, release download or trail write), admits the surface with its `surfaces` cfg from `telar.config.ts` (or `{}`), and calls `surface:inbox` once with `{ surface, cfg, status }`. The surface gets no seat, no powers and no other instance's data. Every installation has `telar.std/surface/terminal/1`.
- It prints a heading line, then one row per item in the order the surface returns them, or `Inbox empty`. An open question row starts with its fact id, which [`telar reply`](#telar-reply) takes. Control characters (CR, LF, ESC, DEL, C1) in any field, and in any refusal this mode prints, appear as visible escapes such as `\u{1b}`.
- `--watch` redraws on the same trail and state changes as `telar status --watch`, only when the projected items change. A refresh that fails prints the refusal and exits `1`.

```text
acme inbox · telar.std/surface/terminal/1
  yourTurn  worker  c-000003  open  Review  Approve the review?
  stuck  bot  c-000002  open  Build
  f-000015  ask  bot  acme/s-000001  Which branch?  asked 2026-12-13T09:00:00Z  cases c-000001
```

It refuses rather than print an empty inbox when anything fails: `NO_TRAIL` (the instance has no trail on this machine, also when `--watch` starts), `INSTANCE_ERROR` (the instance's status carries an error, such as an unreadable trail), `UNKNOWN_SURFACE` (the installation declares no such surface), `INVALID_SURFACE` (a cfg the surface refuses, or an item that is not a valid `SurfaceInboxItem` for this instance, including an explicit `null` in an optional field), `LOCK_STALE` (`telar.lock` does not pin the installation imports as [`telar check`](#telar-check) requires), or `INSTALLATION_ERROR` (the installation cannot load, its configuration names another instance, or the surface throws).

Refuses with `STATUS_NEEDS_HOST` (single-instance under `TELAR_SEAT`), `SEAT_VIEW_REFUSED`, `INVALID_SINCE`, `INVALID_CONFIG`, `NO_INSTANCE`, `NO_CONFIG`, or `HOME_ERROR`. See [Debt](../learn/03-roles-seats-and-views.md#debt), [Seat](../learn/03-roles-seats-and-views.md#seat), and [View](../learn/03-roles-seats-and-views.md#view).

### `telar cases`

```sh
telar cases [--closed | --all] [--since <dur|date>] [--protocol <p>] [--state <s>] [--waiting-on <role|seat|me>] [--under <case>] [--stuck] [--limit <n>] [--flat] [--match <words>] [--fields <a,b>] [--wide] [--watch] [--json]
```

Opens each trail read-only at most once from the [engine checkpoint](host.md#engine-checkpoint) (replaying zero trail facts when warm, falling back to full replay when cold) and lists [cases](../learn/01-why-telar.md#case) as a tree or table, rendered from `telar.cases/1` ([schema](../design/telar.cases.v1.schema.json)). By default it shows open cases as a tree (newest roots first) with four columns (`CASE`, `STATE` with inline age computed by the same age rule as `telar status` and `telar case` — woken turn start for running cases, last step including same-state steps for other open cases, and total lifetime for closed/cancelled cases, showing `cancelled <when> ago (was <state>)` from `rows[].cancelled.at` for a withdrawn or cancelled case, followed by a `reason: <reason>` line under the row, cut only to the terminal width; a width-fitted table keeps the cancellation time even when it drops inline ages and counting it under `cancelled` in a folded-children summary, rendering idle open cases as `<state> · idle · last step <age> ago` while preserving `rows[].waitingOn` without altering the `telar.cases/1` row schema, `WAITS ON` driven by the same `CaseProgress` as `telar status` and `telar case` using role-only `rows[].waitingOn` when actionable and `rows[].missing` when waiting with leading `waiting on ` / `waiting for ` prefixes stripped in text, `TITLE`) bounded to `--limit 50`. Under `TELAR_SEAT`, telar scopes the output through the seat's view ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)) so cases outside the view never appear and `--under` on an out-of-view case refuses with `NOT_FOUND`. When no instance resolves, telar lists every registered instance read-only with per-instance headers, qualified `<instance>/<case>` ids, and a diagnostic on stderr.

- `--closed`: list only closed or cancelled cases (conflicts with `--all`).
- `--all`: list open and closed cases, open first then newest.
- `--since <dur|date>`: keep cases whose latest lifecycle event (`case-opened`, `step-taken`, `case-closed`, `case-cancelled`) is at or after a duration (`1h`, `7d`, `2w`) or ISO-8601 date/timestamp (`2026-01-01`).
- `--protocol <p>`, `--state <s>`, `--waiting-on <role|seat|me>`: filter by protocol, current state, or waiting role, seat id, or `me` (requires `TELAR_SEAT`). Unknown names refuse on stdout at exit `1` with a suggestion.
- `--under <case>`: restrict to the subtree rooted at `<id>` or `<instance>/<id>` (disagreeing with `-i` refuses with exit `2`; an unqualified `<id>` matching multiple instances refuses with `AMBIGUOUS_CASE`). Direct children of the `--under` root are not folded.
- `--stuck`: keep only open cases that are stranded or blocked by a [broken gate](observers.md#contract) (`rows[].gateBroken: true`, rendered as `[gate broken]` while `rows[].waitingOn` keeps role names only).
- `--match <words>`: match titles case-insensitively (all words must appear); searches open and closed cases unless `--closed` is set.
- `--flat`: flat list without tree prefixes or closed-child folding.
- `--limit <n>`: cap shown rows (default `50`, `0` for unlimited) and print a counted overflow marker with the runnable command that shows all (keeping `-i <instance>` in single-instance mode).
- `--fields <a,b>`: choose row or case-data columns for both text and JSON (`instance`, `case`, `protocol`, `state`, `phase`, `parent`, `depth`, `openedAt`, `stateSince`, `age`/`ageMs`, `waitingOn`, `title`, `cost`, or any declared/visible case data field key, validated before filtering).
- `--wide`: disable terminal-width column drops (`COST`, `PROTOCOL`, `AGE`), title ellipsis truncation, and continuation wrapping of long escape commands (pipes never drop columns, truncate, or wrap).
- `--watch`: watch the trail for changes and redraw on a TTY or emit one NDJSON line per change with `--json` (quiet when idle).
- `--json`: print the full `telar.cases/1` JSON document (each row's `state` stays the last protocol state, `phase` is `open`, `final-pending-effects`, `closed` or `cancelled`, and a cancelled row adds `cancelled: {at, reason}`; cost follows the same per-turn `readingsScope`, attribution, and shared-turn split rules as [`telar case`](#telar-case) and [Work and its cost](trail.md#work-and-its-cost)). With `--fields <a,b>`, prints a projected `{"fields":[...],"rows":[...]}` object without `format` (see `$defs/projection` in the [schema](../design/telar.cases.v1.schema.json)).

In tree mode, direct sibling groups of one protocol whose matched subtrees are all ended fold into one counted line with a runnable `telar cases [-i <instance>] --under <parent> --all` escape command. Empty results exit `0` with `No matching cases.` and no table header. Refuses with `UNKNOWN_PROTOCOL`, `UNKNOWN_STATE`, `UNKNOWN_WAITING_ON`, `UNKNOWN_FIELD`, `INVALID_SINCE`, `NOT_FOUND`, `AMBIGUOUS_CASE`, `NO_SEAT`, `NO_TRAIL`, `REPLAY_ERROR`, `NO_INSTANCE`, `NO_CONFIG`, `INVALID_SEAT`, or `SEAT_VIEW_REFUSED`.

### `telar case`

```sh
telar case <query...> [--story [--all]] [--data] [--fields <a,b>] [--no-pager] [--watch] [--json]
```

Replays the trail read-only and prints one case: what it is, where it stands, what it waits on, its next steps and need statuses, its cost, the links its checks recorded, the time it spent in each state, the steps it took more than once, its children, its spec version and its data fields. `<query...>` accepts a case id (`c-000001`), a qualified id (`<instance>/c-000001`), or case-insensitive title words. When no instance resolves and `<query...>` is unqualified, telar searches every registered instance read-only without guessing; multiple matches refuse with `AMBIGUOUS_CASE` and exit `1`, and a qualifier that disagrees with `-i` refuses with exit `2`. Under `TELAR_SEAT`, telar replays through the seat's view ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)) so cases outside the view read identically to absent cases.

```text
c-000001 outcome checked since 4m ago · opened 9m ago
outcome
waiting on   owner unseated owes verdict since 4m ago
next steps   finish → done needs answer owner verdict pending
cost         unknown no work recorded
time         open 5m checked 4m+
children     c-000002 reading asked reader
             c-000003 reading asked reader
spec         28e0228aa82c
fields       head
```

- The first line: case, protocol, state, when the case last acted (or started its active woken turn when running, matching `telar status` and `telar cases`; when it ended for a closed or cancelled case), when it opened, and its parent when it has one. A withdrawn or cancelled case reads `<case> <protocol> cancelled <age> ago (was <state>)`, and a `cancelled` line under the title gives the reason: the withdraw reason for a withdrawn case.
- The title: the protocol's declared `display.title` rendered against case data (`titleSource: "declared"`), or fallback `<protocol> of <parent>` / `<protocol>` (`titleSource: "fallback"`).
- `waiting on` / `status`: each waiting [debt](../learn/03-roles-seats-and-views.md#debt) and open unread message with its role, seat (`unseated` when none does) and shape. When no debt or unread message is open on an open case, `waiting on` names the exact structured missing need (stripping leading `waiting on ` / `waiting for ` in text while keeping `status.missing` intact in JSON, with any free-text wait reason in `status.reason` rendered on a follow-up `note` line) or `idle · last step <age> ago` (`status.kind: "idle"`). When a case is stuck, `telar case` prints `stuck on <role> (<seat>, thread <thread>): <reason>` (and `last reply` when present) — `telar case` is the sole home of seat and thread identifiers. Closed or cancelled cases show `none`.
- `next steps`: each step leaving the current state with its target state, bound-block status, and each need's kind, detail and status (`met`, `pending`, `failed`, or `blocked`), or `none` when closed. When the step hits its own bound, `bound.used` and `bound.limit` show the count and effective limit. A pending bound can also block other steps. Check the needs even when `blockedByBound` is false. An unmet required need can include a `guide` that explains the condition.
- `cost`: exact USD sum (`known: true`) when every attributed `work-recorded` turn carries `readingsScope: "turn"`, lower-bound `≥ $X.XX (<reason>)` (`known: false` with non-null `usd`, `≥$X.XX` in `telar cases --fields cost`) when at least one attributed turn has per-turn readings and other turns lack them, and `unknown` when none does; turns attribute from case-bound seats, explicit `work-recorded.cases`, seat-authored case facts in the turn window, or ancestor bindings, and multi-case turns split evenly across their attributed cases so shares sum to the turn cost ([Work and its cost](trail.md#work-and-its-cost)).
- `links`, only when there are any: the `evidence.refs` of each check's latest `check-observed` fact with optional pass/fail `result` (`"ok"` or `"fail"`). Text folds links by check family into one line (`<check> <result> (<N> runs) <primary-link>` when multiple runs exist) while JSON preserves the full `links` array. On a hyperlink-capable TTY (see `TELAR_HYPERLINKS`), HTTP(S) URLs wrap the compact label in OSC 8 (case ids are never links); on pipes or when disabled, full raw URLs print as plain text.
- The `time` row starts with the opening state. Each batch that changes the state adds one visit. Intermediate states within a batch and steps that keep the same state add no rows. Text groups visits in first-seen order and sums their durations. JSON preserves each visit.
  - `+` marks the group containing the last visit (`current: true`). The last visit runs until the time of the query, even for closed or cancelled cases. Check `phase` to see whether the case ended. A growing duration alone cannot tell you whether anyone is working.
  - For a closed or cancelled case, subtract `openedAt` from `stateSince` to get elapsed time through the end of the case. For a breakdown by state, use `--json`. Keep earlier visits’ `durationMs`, replace the last duration with the milliseconds from its `from` to `stateSince`, then sum by state.
  - For example, a case spent 2 minutes in review, left, then spent another 3 minutes in review before cancellation. If you query it 10 minutes later, `review 2× 15m+` includes those 10 minutes. The two visits through cancellation total 5 minutes.
- `repeated`, only when there are any: each step taken more than once, with its count, steps that keep the case in its state included.
- `children`: case, protocol, state (`cancelled (was <state>)` for a cancelled child) and the role of the first waiting debt of each child, or `none`.
- `spec`: the case's current spec version and, when moves occurred, the move count (`(<N> move)` or `(<N> moves)`); each move's hashes and timestamp remain in `--json` (`spec.moves`) and appear per-move under `--story` ([Case moves](trail.md#case-moves)).
- `fields`: the case's data keys (ordered with declared `display.fields` first), or `none`.
- `sections`, only when the protocol declares `display.sections`: embedded `telar.view/1` tables evaluated against the trail (the installation JS runtime is loaded only when sections are declared).
- `--data`: includes the full case data map (`data` in JSON and `data` rows in text, ordered with `display.fields` first).
- `--story`: prints `telar.story/1` ([schema](../design/telar.story.v1.schema.json)), folded to one event per batch with `HH:MM` UTC clock time, passed computed guards in brackets, first decision quoted at 80 characters, and seat updates hidden behind a counted marker. `--story --all` prints every fact on the case.
- `--fields <a,b>`: selects top-level fields in both text and JSON, refusing unknown fields with `UNKNOWN_FIELD` and a suggestion.
- `--no-pager`: bypasses the TTY pager (`$TELAR_PAGER`, then `$PAGER`, then `less -FRX`), which otherwise runs only for `--story` and `--data` when stdout is a TTY taller than the screen height.
- `--watch`: watches the trail (never paging), redrawing on a TTY or emitting one NDJSON line per change with `--json`, and exits `0` once the case closes or cancels.

Hashes and commit ids show their first 12 characters. Times show how long ago they were. `--json` prints the `telar.case/1` document ([schema](../design/telar.case.v1.schema.json)) or, with `--story`, `telar.story/1` ([schema](../design/telar.story.v1.schema.json)), where every value the text shows is whole: times are ISO-8601 UTC, durations are `durationMs`, and `titleSource` is `"declared"` or `"fallback"`. `state` is always the last protocol state; `phase` (`open`, `final-pending-effects`, `closed` or `cancelled`, also on each child) says whether the case is still open, and `cancelled` is `{"at", "reason"}` for a cancelled case or `null`.

```json
{"format":"telar.case/1","case":"c-000002","protocol":"reading","state":"asked","phase":"open","cancelled":null,"stateSince":"2026-01-01T00:00:00Z","openedAt":"2026-01-01T00:00:00Z","parent":"c-000001","title":"reading of c-000001","titleSource":"fallback","status":{"kind":"running","roles":["reader"]},"waitingOn":[{"role":"reader","seat":"s-000002","shape":"verdict","since":"2026-01-01T00:00:00Z"}],"nextSteps":[{"step":"decide","to":"done","blockedByBound":false,"needs":[{"kind":"answer","detail":"reader verdict","status":"pending"}]}],"cost":{"known":false,"usd":null,"reason":"no work recorded","turns":0,"unknownTurns":0,"sharedTurns":0},"links":[],"time":[{"state":"open","from":"2026-01-01T00:00:00Z","durationMs":0,"current":false},{"state":"asked","from":"2026-01-01T00:00:00Z","durationMs":240000,"current":true}],"repeated":[],"children":[],"spec":{"version":"28e0228aa82c0cca030de89a9faf81039be5bcbb723f7c26bcc613baacc07cc9","moves":[]},"fields":[]}
```

An unknown id refuses with `NOT_FOUND`. The fix names the nearest case id on the trail and the instance it read, or `telar status -i <instance>` when the trail has no case:

```text
error: no case c-00002 on this trail (case ids have 6 digits) (NOT_FOUND)
  try: telar case c-000002 -i acme
```

Refuses with `NOT_FOUND`, `AMBIGUOUS_CASE`, `UNKNOWN_FIELD`, `NO_TRAIL`, `TRAIL_ERROR`, `REPLAY_ERROR`, `NO_INSTANCE`, `NO_CONFIG`, `INVALID_SEAT`, or `SEAT_VIEW_REFUSED`.

### `telar query`

```sh
telar query
telar query <name> --help
telar query [--all] [--fields <cols>] [--match <text>] [--limit <n>] [--since <dur|date>] [--json] [--no-pager] <name> [<arg>...]
```

Lists declared views (with no `<name>`), prints per-view help (`<name> --help`), or runs a declared read-only SQL view `<name>` with positional `<arg>` values against the trail and read model. Renders `telar.view/1` ([schema](../design/telar.view.v1.schema.json)) text by default and JSON with `--json`. Column roles, filters, paging, `--all` handling, `TELAR_SEAT` view filtering, and refusal codes live in [Queries and views](queries.md) and [Refusal codes](queries.md#refusal-codes). Instance resolution and seat-guard refusals (`NO_INSTANCE`, `NO_CONFIG`, `SEAT_VIEW_REFUSED`, `HOME_ERROR`) follow [Multi-instance supervision, pause and resume](host.md#multi-instance-supervision-pause-and-resume). See [Trail](../learn/01-why-telar.md#trail) and [View](../learn/03-roles-seats-and-views.md#view).

## Seat acts

`telar show`, `telar read`, `telar answer`, `telar send`, `telar wait`, and `telar withdraw` accept `--seat <seat>` (resolved against the CLI instance context) or `--seat <instance>/<seat>` (naming both directly), refusing malformed values with `INVALID_SEAT`. `--seat` does not override `TELAR_SEAT`: when `TELAR_SEAT` is set, passing a `--seat` that resolves to a different seat or instance, or passing a foreign `-i`/`--instance`, is refused with `SEAT_VIEW_REFUSED`; unset `TELAR_SEAT` before selecting another seat with `--seat`. When `--seat` is omitted, the verb resolves from `TELAR_SEAT`, then a single active seat whose runner declared a matching `identity` environment variable, then a single matching active manual seat (refusing with `NO_SEAT` or `AMBIGUOUS_SEAT` otherwise), except `telar send`, `telar wait`, and `telar withdraw`, which take `--as <role>` in place of the manual-seat lookup.

### `telar show`

```sh
telar show [--seat <seat>] [--fields <a,b>] [--full] [--no-pager] [--watch] [--json]
```

Reads the trail read-only without marking messages read and renders the seat brief from `telar.show/2` ([schema](../design/telar.show.v2.schema.json)). By default it prints compact text grouped into `your turn` (each owed debt's declared brief `fields`, embedded `sections`, children, `answerFields`, and runnable `telar answer` / `--dry-run` commands, bounded to at most 8 KB per debt with `<head>… (<n> chars, telar case <id> --data)` truncation, plus `unread` messages on open cases with `telar read <id>`, plus `reply` lines for answers the User gave to this seat's questions with [`telar reply`](#telar-reply), each with its question, answer and `telar read <reply>`), `waiting (do nothing; you will be woken)` (open waiting cases for this seat with their exact missing need, capped to 10 lines by default, with stranded cases shown under `stuck` using a seat-scoped reason instead of instructing the seat to wait), and `you can also` (`optionalSteps`, folding multiple optional steps on the same case into one `<case>  <N> optional steps · telar show --full` line in compact mode and capped to 10 lines by default). When nothing waits on the seat, no open-case messages are unread and no reply is unread, it prints `nothing waits on <role> <seat> in <instance>` (at most 1 KB), followed by any waiting cases or optional steps. The `digest` hashes owed debts, open-case unread messages and unread reply ids only, excluding closed-case unread messages, `waiting`, and `optionalSteps` so closed-case asks, waiting cases, and optional transitions never wake a seat. When no brief or display sections are declared on the seat's debts, `telar show` skips loading the installation JS runtime.

Embedded sections query the same visible history in compact and full output, including closed cases.

- `--full`: include untruncated brief values, full role and case `guide` text, all visible `cases`, all `waiting` cases, and all `optionalSteps`. Paged on a TTY unless `--no-pager` is passed.
- `--fields <a,b>`: select top-level `telar.show/2` fields in both text and JSON, refusing unknown fields with `UNKNOWN_FIELD` and a suggestion. `replies` stays a known field while it is empty and omitted, so a `--watch --fields` feed that selects it keeps running after the seat reads its last reply.
- `--no-pager`: bypass the TTY pager under `--full`.
- `--watch`: watch the trail (never paging) and re-emit only when `digest` changes; `telar show --watch --json` streams one NDJSON line per digest change as the seat change feed.
- `--json`: print the `telar.show/2` JSON document ([schema](../design/telar.show.v2.schema.json)). Unread replies appear under `replies` (`id`, `askId`, `question`, `answer`), omitted when empty and shown only to the seat that asked.

Refuses with `NO_SEAT`, `UNKNOWN_SEAT`, `INVALID_SEAT`, `AMBIGUOUS_SEAT`, `SEAT_VIEW_REFUSED`, `UNKNOWN_FIELD`, or `NO_INSTANCE`. See [Seat](../learn/03-roles-seats-and-views.md#seat), [Debt](../learn/03-roles-seats-and-views.md#debt), and [View](../learn/03-roles-seats-and-views.md#view).

### `telar read`

```sh
telar read <message> [--seat <seat>]
```

For a delivered message, the first line is `READ_RECORDED <case> <seat> <message> (<n> entries)`. The full message follows. Each successful read records a `message-read` fact on the trail and satisfies a `read` acknowledgment if one is due. If you missed the text, run the same command with the same seat and message id. You can read it again after it leaves `telar show`.

When `<message>` is the id of an unread reply to this seat's own question ([`telar reply`](#telar-reply)), it instead records `extension-observed` at `input:telar.reply-read` and prints `READ_RECORDED <question> <seat> <reply> (1 entries)`. A second read of a reply, or a read from another seat, refuses with `UNKNOWN_MESSAGE` and writes nothing. A question id is never a receipt. Refuses with `INVALID_MESSAGE`, `UNKNOWN_MESSAGE`, `MESSAGE_NOT_DELIVERED`, `NO_SEAT`, `UNKNOWN_SEAT`, `AMBIGUOUS_SEAT`, `SEAT_VIEW_REFUSED`, or `TRAIL_ERROR`. See [Message](../learn/03-roles-seats-and-views.md#message) and [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `telar answer`

```sh
telar answer <case-or-message> [file] [--dry-run] [--seat <seat>]
```

Targets a case id (`c-...`) for a state debt or a message fact id (`f-...`) for a message acknowledgment debt.

- Without `[file]`: prints a `telar.draft/1` JSON document with field instructions and an `answer` skeleton (read-only).
- With `[file]` (or `-` for stdin) and `--dry-run`: checks the payload against the debt contract and any declared send hook without writing, printing `{"ok":true,"fields":[]}` or `{"ok":false,"fields":[...]}` (exit `1` on field problems).
- With `[file]` and no `--dry-run`: checks and commits the answer, printing `ANSWER_RECORDED <case> <seat> (<n> entries)`.

Refuses with `DEBT_NOT_OPEN`, `INVALID_DRAFT`, `INVALID_CASE`, `INVALID_MESSAGE`, `SEND_DENIED`, `PLUGIN_REQUIRED`, `BOUND_REACHED` (records `bound-limit-reached` on first live submission), `WRONG_ROLE`, `WRONG_SEAT_LABEL`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED`, `CASE_NOT_OPEN`, `UNSATISFIED_NEED`, `OPEN_CHILDREN_REMAIN`, `UNAUTHORIZED_CLASS`, `MISSING_AUTHORIZATION_EVIDENCE`, `READ_ERROR`, or `TRAIL_ERROR`. See [Answer](../learn/02-protocols-and-needs.md#answer), [Debt](../learn/03-roles-seats-and-views.md#debt), and [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `telar send`

```sh
telar send <case> <file> [--dry-run] [--seat <seat>] [--as <role>]
```

Sends a message to a role on case `<case>`. `<file>` (or `-` for stdin) is `{"to": <role>, "kind": <message kind>, "payload": {...}}` and nothing else. The engine checks the role, the kind and the payload against the spec, the [send hook](../learn/03-roles-seats-and-views.md#send-hook) gates each delivery, and the message reaches every seat that holds the role on the case, now or when a seat binds, through every rotation of the seat's runner thread.

The sender is the seat that resolves from `TELAR_SEAT`, a runner's identity, or `--seat`, and the case must admit it. With no seat, `--as <role>` sends as a role that `seating` marks `manual: true`, reusing that role's active seat for the case or binding one as the host does.

- Without `--dry-run`: records the message and prints `SENT <message> to <role> on <case>`, then `DELIVERED <seat>` for each seat that received it and `WITHHELD <seat>` for each seat the send hook declined, or `PENDING` when no seat holds the role yet.
- With `--dry-run`: runs the same checks, binding and send hook, prints the same lines with `DRY_RUN` in place of `SENT`, and writes nothing.

```sh
echo '{"to":"writer","kind":"brief","payload":{"text":"hello"}}' > brief.json
telar send c-000001 brief.json --as chief
# SENT f-000005 to writer on c-000001
# DELIVERED s-000001
```

Refuses with `SENDER_REQUIRED` (no seat and no `--as`), `NOT_A_MANUAL_ROLE` (`--as` names a role a runner seats), `SENDER_CONFLICT` (`--as` beside a seat), `INVALID_DRAFT`, `INVALID_CASE`, `UNKNOWN_ROLE`, `INVALID_MESSAGE`, `UNKNOWN_CASE`, `CASE_NOT_OPEN`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED`, `PLUGIN_REQUIRED`, `NO_CONFIG`, `NO_SEAT`, `UNKNOWN_SEAT`, `INVALID_SEAT`, `SEAT_VIEW_REFUSED`, `READ_ERROR`, or `TRAIL_ERROR`. A refusal writes nothing. See [Message](../learn/03-roles-seats-and-views.md#message) and [Seat](../learn/03-roles-seats-and-views.md#seat).

### `telar wait`

```sh
telar wait <case> [--on <case>...] [--check <id> [--args <json>]] [--reason <text>] [--seat <seat>] [--as <role>] [--dry-run]
```

Declares that open case `<case>` waits until every named target settles: each `--on <case>` (repeatable) ends (`closed` or `cancelled`), or `--check <id>` (with optional JSON object `--args`, defaulting to `{}`) is observed `ok: true` ([ADR 0068](../adr/0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)). Sender resolution matches [`telar send`](#telar-send). The seat must hold an open waiting state debt on `<case>` (or replace its own active wait). Each target case must be open, each target check must be an observed check that has not yet passed in this visit, and any cycle across wait targets, `casesEnded`, or `parent` needs is refused with `WAIT_CYCLE`.

- Without `--dry-run`: writes `case-wait-recorded` (preceded by `case-wait-cleared` with `cause: "replaced"` when replacing an active wait) and prints `WAITING <case>`. Active waits survive a spec move unless the new spec invalidates a waited check target; when the last target settles, or when `<case>` takes a step, hits a bound limit, or moves to a spec that invalidates a wait target, the engine writes `case-wait-cleared` automatically in the same batch ([ADR 0069](../adr/0069-active-waits-survive-spec-moves-and-record-true-clear-causes.md)).
- With `--dry-run`: runs the same checks and prints `DRY_RUN <case>` without writing.

Refuses with `WAIT_CYCLE`, `INVALID_WAIT`, `INVALID_CASE`, `UNKNOWN_CASE`, `CASE_NOT_OPEN`, `UNKNOWN_CHECK`, `INVALID_CHECK`, `INVALID_CHECK_ARGS`, `COMPUTED_CHECK_NOT_OBSERVABLE`, `SENDER_REQUIRED`, `NOT_A_MANUAL_ROLE`, `SENDER_CONFLICT`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED`, `NO_CONFIG`, `NO_SEAT`, `UNKNOWN_SEAT`, `INVALID_SEAT`, `SEAT_VIEW_REFUSED`, or `TRAIL_ERROR`. See [Wait](../learn/03-roles-seats-and-views.md#wait) and [Trail](trail.md#fact-kinds).

### `telar withdraw`

```sh
telar withdraw <case> [--reason <text>] [--seat <seat>] [--as <role>] [--dry-run]
```

Withdraws open case `<case>` under the protocol's `withdraw` rule ([ADR 0068](../adr/0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)). Sender resolution matches [`telar send`](#telar-send). The protocol must declare `withdraw`, the seat's role must be listed in `withdraw.roles`, and `<case>`'s current state must be allowed by `withdraw.states` (any non-final state when `states` is omitted). `--reason` defaults to `"withdrawn"`.

- Without `--dry-run`: writes `case-withdrawn`, runs declared `withdraw.then` effects (`record-data`, `emit-message`, `call-action`), cancels all open descendants in post-order, ends `<case>` with `case-cancelled` (and `child-ended` when it has a parent) in one batch, and prints `WITHDRAWN <case>`. Any cleanup `call-action` stays pending for the host to run after cancellation.
- With `--dry-run`: runs the same checks and prints `DRY_RUN <case>` without writing.

Refuses with `WITHDRAW_NOT_ALLOWED`, `WITHDRAW_NOT_ALLOWED_IN_STATE` (carrying `withdraw.guide` when declared), `WRONG_ROLE`, `INVALID_CASE`, `INVALID_CANCEL`, `UNKNOWN_CASE`, `CASE_NOT_OPEN`, `SENDER_REQUIRED`, `NOT_A_MANUAL_ROLE`, `SENDER_CONFLICT`, `SEAT_NOT_ELIGIBLE`, `SEAT_CLOSED`, `NO_CONFIG`, `NO_SEAT`, `UNKNOWN_SEAT`, `INVALID_SEAT`, `SEAT_VIEW_REFUSED`, or `TRAIL_ERROR`. See [Withdraw](../learn/02-protocols-and-needs.md#withdraw) and [Trail](trail.md#fact-kinds).

### `telar ask`

```sh
telar ask <question> [--json]
telar ask --file <path> [--json]
```

Records a question from the active seat on the [trail](../learn/01-why-telar.md#trail) (`extension-observed` at `input:telar.ask`) and surfaces it in the User's inbox ([ADR 0072](../adr/0072-telar-ask-amends-the-verb-set.md)). Requires `TELAR_SEAT` pointing to an active seat and non-empty trimmed question text (from `<question>` or `--file <path>`, `-` for stdin). Prints `ASK_RECORDED <seat> <id>` in text mode, or the question object (`id`, `seat`, `role`, `cases`, `question`, `askedAtMs`) with `--json`. When called during a [turn-mode runtime seat](host.md#turn-mode-runtime-seats) turn, the host detects the trail entry, sends ACP `session/cancel`, records `work-recorded` with `outcome: "asked"`, usage, and cost, pauses re-waking on unchanged work, and surfaces the open question in [`telar status`](#telar-status) until the User answers it with [`telar reply`](#telar-reply) or the seat closes. Later turns of any outcome, messages, reads and host restarts leave it open. An open question alone never wakes the seat.

Refuses with `NO_SEAT`, `EMPTY_QUESTION`, `INVALID_SEAT`, `UNKNOWN_SEAT`, `SEAT_CLOSED`, `SEAT_VIEW_REFUSED`, `READ_ERROR`, or `TRAIL_ERROR`. A refusal writes nothing. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Trail](trail.md#fact-kinds).

### `telar reply`

```sh
telar reply <question> <answer> [--json]
telar reply <question> --file <path> [--json]
```

Answers an open question that a seat asked with [`telar ask`](#telar-ask) ([ADR 0072](../adr/0072-telar-ask-amends-the-verb-set.md)). It is an Operator verb: run it without `TELAR_SEAT`, in the instance that `telar status` showed the question in (`-i <instance>` after `telar status --all`, because fact ids are local to a trail). `<question>` is the fact id at the start of the question's `inbox` line. The trimmed answer comes from `<answer>` or `--file <path>` (`-` for stdin) and must be non-empty.

Under the trail's write lock it appends one `extension-observed` fact at `input:telar.reply` with `askId`, `seat` and `answer`. That one fact resolves exactly this question and delivers the answer to the seat that asked it. Other open questions, on this seat or others, stay open. It prints `REPLY_RECORDED <question> <reply>` after the commit, or `{"id", "askId", "seat", "answer"}` with `--json`. The asking seat sees the answer under `replies` in [`telar show`](#telar-show) until it runs [`telar read <reply>`](#telar-read). When the seat still owes work, the reply changes its work digest and the host wakes it with the reply id in the prompt. A seat that owes only standing debts keeps their idle rule: ending that turn without acting does not make it stuck. By default a seat with no other work waits. Set `seating.roles[role].wakeOnReply` to `true` for a role that should act on a reply alone. The turn has no case debt. Unchanged unread replies cannot wake it repeatedly.

```sh
telar status
telar reply f-000012 'Target main.'
```

Refuses with `SEAT_VIEW_REFUSED` (under `TELAR_SEAT`), `EMPTY_REPLY`, `INVALID_QUESTION` (not an `f-<digits>` id), `QUESTION_NOT_OPEN` (no active seat has that open question, including one already answered), `READ_ERROR`, `NO_INSTANCE`, or `TRAIL_ERROR`. A refusal writes nothing, so a retry after lost output cannot deliver an answer twice. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Trail](trail.md#fact-kinds).

## Authoring and verification

### `telar build`

```sh
telar build <module.mjs> <types.d.mts> [--out <dir>]
```

Verifies `<module.mjs>` carries the current [`SDK_STAMP`](build.md#sdk_stamp), verifies both `<module.mjs>` and `<types.d.mts>` import only `telar/spec`, `telar/std`, and `telar/scenario`, checks `<module.mjs>`'s `declare`/`call` exports and matching named export, type-checks `<types.d.mts>` against the embedded SDK types, writes canonical `<name>.telar.json` (`telar.bundle/1`) into `<dir>` (default `.`), and prints `BUILT <path>`. Does not accept `-i`/`--instance`. Refuses with `BUILD_INPUT`, `BUILD_SDK`, `BUILD_IMPORT`, `BUILD_MODULE`, `BUILD_TYPES`, `BUILD_WRITE`, or `INSTALLATION_EXPORT_MISSING`. See [Installation](../learn/01-why-telar.md#installation) and [Build](build.md#buildmodule).

### `telar test`

```sh
telar test
```

Runs every scenario and trail proof declared by the installation in `telar.config.ts`, replays every produced trail, and prints `TESTED <name> (<n> scenarios, <p> trail proofs)` or `FAILED <name> (...)`. Exits `0` on pass, `1` on failure, or `2` on unsupported scenario features. Refuses with `LOCK_STALE`, `NO_INSTANCE`, `NO_CONFIG`, or `SEAT_VIEW_REFUSED`. See [Protocol](../learn/01-why-telar.md#protocol) and [Trail](../learn/01-why-telar.md#trail).

### `telar replay`

```sh
telar replay
```

Replays the resolved instance's `trail.sqlite` read-only from entry `1` with no external tools or plugins and prints `REPLAY_OK <instance> (<trail>): <n> cases, <n> entries`. Works with or without `TELAR_SEAT`. Refuses with `NO_TRAIL`, `REPLAY_FAILED`, `NO_INSTANCE`, or `SEAT_VIEW_REFUSED`. See [Trail](../learn/01-why-telar.md#trail).

### `telar explore`

```sh
telar explore --depth <n> [--max-states <m>]
```

Seeds each passing scenario in the installation and explores reachable worlds up to required `--depth <n>` and `--max-states <m>` (default `10000`). It starts from every committed batch of each scenario, measures depth from that batch, and counts each distinct world once ([ADR 0054](../adr/0054-explore-starts-from-every-batch-of-the-seed.md)). It explores scenarios on one worker per available core and prints their reports in test order ([ADR 0057](../adr/0057-explore-runs-scenarios-on-parallel-workers.md)). The report's `roots` is the number of batches it started from, and each violation's `root` is the batch id its `path` starts after. Only explored scenarios emit a `telar.explore.v1` JSON report line on stdout; `failsWith` tests are skipped and write a plain-text `SKIPPED test <index> (<id>): must fail` line to stdout, so stdout is a mixed stream rather than pure JSON Lines when expected-failure scenarios are present. Exits `0` with zero violations, `1` when a violation is found, or `2` on bad usage or a scenario that fails to seed. Refuses with `NO_INSTANCE`, `NO_CONFIG`, `LOCK_MISSING`, `LOCK_STALE`, or `SEAT_VIEW_REFUSED`, and exits `1`. See [Protocol](../learn/01-why-telar.md#protocol) and [Bound](../learn/02-protocols-and-needs.md#bound).

### `telar-module`

```sh
telar-module <entry> [--out <file>]
```

Node CLI exposed by `@aitoroses/telar`. Calls [`buildModule`](build.md#buildmodule) to bundle `<entry>` into a single minified ESM module stamped with [`SDK_STAMP`](build.md#sdk_stamp), keeping `telar/spec`, `telar/std`, and `telar/scenario` external. Writes the module to stdout or to `<file>` when `--out <file>` is passed. Exits `0` on success, `1` on bundle or write errors (including `TELAR_MODULE_NO_ROLLDOWN`), or `2` on invalid arguments. See [Installation](../learn/01-why-telar.md#installation).
