# ACP Runtime Cutover on the Installation (#544 Parts 2-6, Part 9 P4 and P11)

This record proves [telar#544](https://github.com/aitoroses/telar/issues/544) Parts 2, 3, 4, 5, 6a, 6b and 6c on the running installation, after its reviewer, builder, verifier and lead roles move from the bb runner (`guild/runner/bb/1`) to the guild ACP runtime (`guild/runtime/acp/1`). The cutover started on guild v0.49.0 and telar 6.26.0 and ended on guild v0.57.4 and telar 6.31.3, after the engine fixes it found. [Part 9 P4](#part-9-p4-every-automated-role-on-the-runtime-2026-12-13) then moved the architect and the chief of staff, and seated the dormant roles, on guild v0.58.0 to v0.58.2 and telar 6.35.1 to 6.35.3. It proves the bb surface with a real User exchange and attach. [Part 9 P11](#part-9-p11-the-installation-without-the-bb-runner-telar-6400-guild-v0624) repeats those proofs on guild v0.62.4 and telar 6.40.0, the first release with no bb runner. Every output in the sections before the [final verification](#final-verification-544-parts-0-9-2026-12-13) comes from the running installation, never a scenario; the final verification labels each output as installation, scenario or historical. The one exception is P4's staged config patches, which were checked on scratch copies before the operator applied them. `$HOME` is normalized to `~`, and no machine or account holder is named.

The installation config lives on the host, outside every repository. Seats never edit it: each change below was applied on the host by the User's conductor session, which ran the host-only checks and returned their output. Seats checked everything else with telar verbs (`telar case`, `telar status --json`, `telar replay`). Two exceptions are named where they happen: the rebound builder seat ran `telar check` once to fill its empty release cache, and it read two evidence logs the conductor session wrote on the host. In P4 the builder also read the trail, the host's pass log, seat files and native transcripts read-only, and the operator's logs.

The [final verification](#final-verification-544-parts-0-9-2026-12-13) checks every original Part 0 to 9 on telar 6.41.0 and guild v0.63.0, one clause at a time, and states which clauses stay open.

The [Part 0 adapter probe](acp-adapter-probe.md) chose the adapters and the table-priced accounting rule used here. [ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) defines the runtime port, and [Runners](../reference/runners.md#runtime-plugins) defines turn lifecycle, profile failover and pricing.

## Final verification: #544 Parts 0-9 (2026-12-13)

This section checks every original Part of [telar#544](https://github.com/aitoroses/telar/issues/544) against its done-when, on telar 6.41.0 and guild v0.63.0, for outcome c-000665. The operator confirmed that this pair is the release to cover. Part 7's attach cost and Part 9's bb attach were finished on telar 6.42.1 and guild v0.63.4, in their own window (see [Window and versions](#window-and-versions)). Each clause has its own row, and each row says what kind of evidence backs it:

- **Installation**: observed on the running installation in this window, by the builder seat with telar verbs or by the operator on the host.
- **Scenario**: a `telar-cli` test run at a named commit, with the fake ACP agent.
- **Historical**: an earlier section of this record or of the [Part 0 probe](acp-adapter-probe.md), with the reason it still applies to 6.41.0 and v0.63.0.

The builder ran the seat-side checks. Every host-only or User check went to the lead as one operator script, which the lead reviewed before relaying it. Session ids are aliased: B1 is this builder seat's session, R1, L1 and V1 are the reviewer's, the lead's and the verifier's, and CA and CC are the chief's sessions on its `astra` and `claude-primary` profiles.

### Window and versions

The builder's baseline, at 2026-12-13T15:55:48Z, with `TELAR_SEAT` unset (every verb here is read-only):

```sh
telar --version
telar status --json | jq -c '.instances[] | {name,host,telarVersion,installName,installVersion,lastPassAgeMs}'
telar check --all
telar replay -i telar
```

```text
telar 6.41.0
{"name":"telar","host":"ok","telarVersion":"6.41.0","installName":"guild","installVersion":"v0.63.0","lastPassAgeMs":2140}
INSTANCE  STATUS  ERROR
telar     ok      -
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 666 cases, 26435 entries
```

`telar.lock` imports `github:aitoroses/telar-guild@v0.63.0` with sha256 `ed051749…`, and the cached installation module the host loads has the same sha256. Since P11 (telar 6.40.0, guild v0.62.4):

- telar 6.40.0 to 6.41.0 changes no `telar-cli` source. Its one change on the process path is the launch gate in `crates/telar-powers/src/process/lib/run.rs` (#669), which every runtime start and every attach command passes through. So the P11 results that launch a process are rechecked here on 6.41.0, not reused.
- guild v0.62.4 to v0.63.0 (8 commits) changes protocols, queries and the telar pin, and nothing under `modules/world` (runtime, surface, workspace, findings) or `modules/config`.
- The installation config moved the chief of staff and the architect to the `astra` profile (`guild/runtime/acp/1` with `codex-acp`) first, ahead of `claude-primary` and `claude-seedtag`. The other roles keep the P11 profiles.

`main` has one later production change, 25283b14 (#675, c-000657, a live seat's profile switch). It is not released, and this record tracks it separately from #544.

The installation was upgraded twice during the run, so the evidence falls into three windows. Each observation belongs to the window in which it was made, even when it reads an earlier fact. Anything not listed below comes from the first window, on telar 6.41.0 and guild v0.63.0. That window runs from the baseline at 15:55 UTC until the host stopped for the 6.42.0 upgrade at 19:49:38 UTC. Operator session 1 ran inside it, from 15:55 to 16:46 UTC, and closed with block S at 16:46:08 UTC. The first window also holds three later observations on the same release: the chief's seat-file read at 16:48:00 UTC (Part 8), the verifier turn recorded at 17:04 UTC (seq 26753), and the builder's verifier-cost check at 17:17 UTC ([Closing window](#closing-window)).

**Second window: telar 6.42.0 and guild v0.63.3**, from the upgrade to the release that prices Claude terminal attaches (c-000687) until the next upgrade at 21:29 UTC. The upgrade log shows the host stopped at 19:49:38Z, `UPGRADED 6.41.0 -> 6.42.0`, and a fresh pass at 19:49:51Z. Observed in this window:

- The operator's opening block at 19:59:06Z. It printed telar 6.42.0, guild v0.63.3, `REPLAY_OK` with 697 cases and 27591 entries, and head 27591.
- Block V at 19:59 UTC. It reads the Part 6 verifier row, seq 26753, which was recorded at 17:04 UTC on 6.41.0 ([Closing window](#closing-window)).
- The [Part 7 rerun](#part-7-rerun-on-telar-6420), 20:10 to 20:14 UTC.
- The builder's version check at 2026-12-13T20:17:29Z, with `TELAR_SEAT` unset:

```text
telar 6.42.0
{"name":"telar","host":"ok","telarVersion":"6.42.0","installName":"guild","installVersion":"v0.63.3"}
```

**Third window: telar 6.42.1 and guild v0.63.4**, from the upgrade's fresh pass at 21:29:12 UTC through its closing block at 21:49:32 UTC, and on the same release after it. Observed in this window:

- [Part 7 on telar 6.42.1](#part-7-on-telar-6421), including the lead's read-only query for background rows at 21:42:58 UTC.
- The [bb attach on telar 6.42.1](#bb-attach-on-telar-6421).
- The window's closing block ([Closing window](#closing-window)).
- After the closing block, the builder's read-only story query at 21:57:15 UTC. It shows the chief's answers recorded at 16:26 and 16:27 UTC on 6.41.0 ([Part 8](#part-8-on-the-installation-the-chiefs-orderly-restart)).

### Checklist

| Part | Clause | Evidence | Verdict |
| --- | --- | --- | --- |
| 0 | Claude and Codex: a session created over ACP loads in a new process | Installation: [Part 0](#part-0-the-adapters-at-todays-versions) | met |
| 0 | Claude and Codex: usage or cost per turn, or in the native transcript | Installation: [Part 0](#part-0-the-adapters-at-todays-versions) | met |
| 0 | Claude and Codex: the native CLI resumes the same session | Installation: [Part 0](#part-0-the-adapters-at-todays-versions) | met |
| 0 | agy: the three questions | Historical: [probe §5](acp-adapter-probe.md#5-agy-agy-acp-1529--agy-1529), same `agy` 1.5.29, unused, account ruled out by the User | met, historical |
| 1 | Routing, pricing, pending findings and workspace preparation are modules | Historical: telar-guild#208; Installation: [Part 1](#part-1-subtract-first-guild) | met; "the bb runner calls" superseded by Part 9 |
| 1 | The cargo cache preset is gone | Installation: [Part 1](#part-1-subtract-first-guild) | met |
| 1 | Every existing scenario passes unchanged | Historical: telar-guild#208 (269 scenarios, 15 trail proofs) | met at #208 |
| 2 | A scenario proves session, outcome, usage and cost of a reviewer turn | Scenario: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release) | met |
| 2 | The reviewer runs on the ACP runtime and a real reading completes with its cost | Installation: [Parts 2 and 6](#parts-2-and-6-on-the-installation-priced-turns-since-the-upgrade), seq 26361 | met |
| 2 | No agent process for the seat between turns | Installation: [Parts 2 and 6](#parts-2-and-6-on-the-installation-priced-turns-since-the-upgrade) | met |
| 3 | A scenario proves `limited` on the first profile runs the turn on the second | Scenario: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release) | met |
| 3 | The core's types name no tool | Installation: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release), `git grep` at `v6.41.0` | met |
| 4 | A scenario proves ending a seat leaves nothing under its root | Scenario: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release); Installation: [Part 4](#part-4-on-the-installation-seat-roots), s-000615 | met |
| 4 | A scenario proves host start removes roots of ended seats | Scenario: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release); Installation: [Part 4](#part-4-on-the-installation-seat-roots) | met, with two bb-era worktrees left (deviation) |
| 5 | A scenario proves `telar ask` ends the turn as `asked` | Scenario: [Parts 2 to 5](#parts-2-to-5-scenarios-on-the-installed-release); Installation: [Part 5](#part-5-on-the-installation-an-ask-correlated-by-id), seq 26459 | met |
| 5 | The question reaches the User's inbox | Installation: [Part 5](#part-5-on-the-installation-an-ask-correlated-by-id), `f-026456` in status, bb and terminal inboxes, replied | met |
| 6 | The builder runs on the ACP runtime and its turns carry cost | Installation: [Parts 2 and 6](#parts-2-and-6-on-the-installation-priced-turns-since-the-upgrade), seq 26483 | met |
| 6 | The verifier runs on the ACP runtime and its turns carry cost | Installation: [Parts 2 and 6](#parts-2-and-6-on-the-installation-priced-turns-since-the-upgrade), seq 26753 | met |
| 6 | The lead runs on the ACP runtime and its turns carry cost | Installation: [Parts 2 and 6](#parts-2-and-6-on-the-installation-priced-turns-since-the-upgrade), seq 26472 | met |
| 7 | The User attaches from the terminal surface, waiting | Installation: [Part 7](#part-7-on-the-installation-terminal-attach-waiting-and---now), seqs 26631 to 26634 | met after the `resumeCmd` config fix |
| 7 | The User attaches from the terminal surface with `--now` | Installation: [Part 7](#part-7-on-the-installation-terminal-attach-waiting-and---now), seqs 26662 to 26665 | met |
| 7 | The User talks to the seat and closes it | Installation: [Part 7](#part-7-on-the-installation-terminal-attach-waiting-and---now), both markers, both exits 0 | met |
| 7 | The trail shows the attached turn with its cost | Installation: seqs 27912 and 27951 priced on 6.42.1; seqs 26633, 26664 and 27604 have no readings | met on 6.42.1: waiting (seq 27912) and `--now` (seq 27951) each record a priced row that matches its transcript ([Part 7 on telar 6.42.1](#part-7-on-telar-6421)). Earlier rows are unpriced ([Part 7 rerun](#part-7-rerun-on-telar-6420)) |
| 7 | The seat continues on the same session | Installation: seqs 26645 and 26673 on B1, both markers recalled | met |
| 8 | The chief runs in `live` mode on its configured surface | Installation: [Part 8](#part-8-on-the-installation-the-chiefs-orderly-restart), config and seat file | met |
| 8 | The chief survives a host restart | Installation: [Part 8](#part-8-on-the-installation-the-chiefs-orderly-restart); Historical: [P11 S1](#s1-guild-v0622-to-v0624-with-the-chiefs-orderly-restart-1322-utc) | met; the post-restart rows are shown through the seat file |
| 9 | bb shows the inbox through the surface port | Installation: [Part 5](#part-5-on-the-installation-an-ask-correlated-by-id) and [Part 9](#part-9-on-the-installation-the-runner-code-is-gone) | met |
| 9 | bb attaches through the surface port | Installation: [bb attach on telar 6.42.1](#bb-attach-on-telar-6421), seqs 27973 to 27977; Historical: [P11 S5](#s5-a-user-exchange-and-attach-from-bb-d5), on 6.40.0 and v0.62.4 | met on 6.42.1 |
| 9 | The bb runner's code is gone | Installation: [Part 9](#part-9-on-the-installation-the-runner-code-is-gone); Historical: telar-guild#316 | met |

### Part 0: the adapters at today's versions

Done-when: for the Claude, Codex and agy adapters, a session created over ACP loads again in a new process (`session/load`), a turn reports usage or cost or the native transcript has it, and the native CLI's resume opens the same session.

The installed CLIs had moved since the [probe](acp-adapter-probe.md): `claude` 2.1.346 (probed 2.1.345) and `codex` 0.177.1 (probed 0.174.0). The adapters were unchanged: `claude-agent-acp` 0.117.1 and `codex-acp` 2.14.0. The operator reran the probe for Claude and Codex at 16:16 UTC, in a fresh scratch workspace outside every repository and trail, with the probe's own helper (§2) and fresh markers. Steps: process 1 `--mode new` asked the agent to remember the marker; process 2, a new process, ran `--mode load` on process 1's session and asked for the marker back; then the native CLI resumed the same id non-interactively (`claude --resume <id> -p … --output-format json`, `codex exec resume <id> --json …`). Output (`c665-o0.log`), abridged to the probe's fields:

```text
## versions
2.1.346 (Claude Code)
codex-cli 0.177.1
0.117.1
@agentclientprotocol/codex-acp 2.14.0
## claude marker CANARY-CLAUDE-c21332
p1 exit 0
{"agentVersion":"0.117.1","loadSession":true,"sessionId":"d570e834-…","agentText":"OK","usage":{"inputTokens":2,"outputTokens":80,"cachedReadTokens":0,"cachedWriteTokens":30274,"totalTokens":30356},"quota":[{"model":"claude-haiku-5-5",…}, …]}
p2 exit 0
{"agentVersion":"0.117.1","loadSession":true,"sessionId":"d570e834-…","agentText":"OKCANARY-CLAUDE-c21332","usage":{"inputTokens":4,"outputTokens":17,"cachedReadTokens":30274,"cachedWriteTokens":105,"totalTokens":30400},"quota":[{"model":"claude-opus-5-5",…}]}
native resume:
{"session_id":"d570e834-…","result":"CANARY-CLAUDE-c21332","usage":{"input_tokens":2,"output_tokens":17,"cache_read_input_tokens":0},"total_cost_usd":0.5547185}
transcript: ~/.claude/projects/<encoded scratch ws>/d570e834-….jsonl lines 70
## codex marker CANARY-CODEX-c63a9d
p1 exit 0
{"agentVersion":"2.14.0","loadSession":true,"sessionId":"01a27031-…","agentText":"OK","usage":{"totalTokens":15688,"inputTokens":6083,"cachedReadTokens":9600,"cachedWriteTokens":0,"outputTokens":5,"thoughtTokens":0},"quota":[{"model":"gpt-6.3-astra",…}]}
p2 exit 0
{"agentVersion":"2.14.0","loadSession":true,"sessionId":"01a27031-…","agentText":"OKCANARY-CODEX-c63a9d","usage":{"totalTokens":15723,"inputTokens":93,"cachedReadTokens":15616,"cachedWriteTokens":0,"outputTokens":14,"thoughtTokens":0},"quota":[{"model":"gpt-6.3-astra",…}]}
native resume:
{"type":"thread.started","thread_id":"01a27031-…"}
{"type":"item.completed","text":"CANARY-CODEX-c63a9d"}
{"type":"turn.completed","usage":{"input_tokens":55450,"cached_input_tokens":40832,"cache_write_input_tokens":0,"output_tokens":33,"reasoning_output_tokens":0}}
transcript: ~/.codex/sessions/2026/12/13/rollout-<time>-01a27031-….jsonl lines 44
## agy: skipped by the User's rule (no Antigravity account use)
```

Each adapter kept one session id through creation, the load in a new process, and the native resume, and each resume returned its marker. Process 2's text starts with process 1's `OK` because the adapters replay history during `session/load`, as the probe's implementation note 1 says. Both report usage on the wire, and Claude's native resume also reports `total_cost_usd`.

agy is historical: the probe's three passes on `agy` 1.5.29 stand, the installed `agy` is still 1.5.29, no seat or profile uses it, and the User ruled out its account today. The lead accepted this on the case.

### Part 1: subtract first (guild)

Done-when: account routing, pricing, pending findings and workspace preparation are modules the bb runner calls, the cargo cache preset is gone, and every existing scenario passes unchanged.

Historical: [telar-guild#208](https://github.com/aitoroses/telar-guild/pull/208) (merged 2026-12-11, `a6ede7a2096c620ec12046af9a168b37fb3e1296`) added `modules/world/routing`, `pricing`, `findings` and `workspace`, which the bb runner called, and deleted `modules/config/lib/cache-presets.ts` (14 lines, the `cargoTargetCache` preset). Its body records `just test-ci scenarios`: `TESTED guild (269 scenarios, 15 trail proofs)`, with no scenario file in its diff.

Part 1's caller is gone by design. Part 9 removed the bb runner in the steps of guild [ADR 0128](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0128-the-bb-runner-is-retired-in-steps.md) and [ADR 0129](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0129-the-bb-runner-is-unregistered-and-bb-stays-a-surface.md), ending with [telar-guild#316](https://github.com/aitoroses/telar-guild/pull/316) (merged 2026-12-13, `0491f3f0`), which deleted the last `runners/bb-*` modules. The clause "modules the bb runner calls" is therefore historical. Installation: in the v0.63.0 tree, each concern has one home that the ACP runtime uses:

```sh
gh api 'repos/aitoroses/telar-guild/git/trees/v0.63.0?recursive=1' --jq '.tree[].path' \
  | grep -E '^modules/(world|config)/' | grep -vE '/tests/' | grep -E 'routing|pricing|findings|workspace|runtime|surface|runners|cache-presets|retired' | grep '\.ts$'
```

```text
modules/config/lib/retired-runner.ts
modules/config/lib/routing.ts
modules/world/findings/index.ts
modules/world/runners-doc.ts
modules/world/runtime/acp.ts
modules/world/surface/bb.ts
modules/world/workspace/index.ts
```

- Routing: `routing[]` orders a role's `guild/runtime/acp/1` profiles through `hook:guild.profiles` (ADR 0128), and the runtime fails over on `limited` (Part 3).
- Pricing: the table moved out of guild. telar/std's `acpRuntime` prices each turn from the profile's `cfg.pricing`, and `modules/world/runtime/acp.ts` says "Transport, outcome, transcripts and pricing stay acpRuntime's".
- Pending findings: `guildAcpRuntime.start` puts `pendingFindingsBlock` from `modules/world/findings` in a new session's first prompt.
- Workspace: `prepareSeatEnvironment`, `existingSeatEnvironment` and `removeSeatEnvironment` from `modules/world/workspace` prepare the seat's worktree, resume an attach in it and remove it at the seat's end.
- The preset stays gone: no `cache-presets` file in the tree, and `cargoTargetCache` does not occur in the installed module. The telar project declares its cargo target as an inline `workspaceCacheFiles` entry instead ([Profiles](#profiles)).

Verdict: met, with the bb-runner caller clause superseded by Part 9.

### Parts 2 to 5: scenarios on the installed release

The six `acp_runtime` scenarios that carry Parts 2 to 5, at `main` (25283b14) and again with the installed release's production sources. `git diff --stat v6.41.0 HEAD -- crates packages` names three production files, `host_runner.rs`, `turn_pass.rs` and `turn_pool.rs`, all c-000657's live-switch fix. The second run restored those three files from `v6.41.0`, so `git diff v6.41.0 -- crates/telar-cli/src` was empty, ran the scenarios, and put `main`'s files back:

```sh
cargo nextest run -p telar-cli --locked -E 'test(acp_reviewer_turn_records_session_outcome_profile_usage_and_cost) | test(seat_end_leaves_nothing_under_its_seat_root) | test(host_start_removes_roots_of_ended_seats_by_trail_not_age) | test(acp_ask_ends_turn_as_asked_and_reaches_user_inbox) | test(acp_limited_first_profile_fails_over_to_second_profile) | test(acp_failover_records_limited_turn_then_second_profile_session_usage_and_cost)'
```

```text
PASS acp_runtime::tests::acp_reviewer_turn_records_session_outcome_profile_usage_and_cost
PASS acp_runtime::tests::seat_end_leaves_nothing_under_its_seat_root
PASS acp_runtime::tests::host_start_removes_roots_of_ended_seats_by_trail_not_age
PASS acp_runtime::tests::acp_ask_ends_turn_as_asked_and_reaches_user_inbox
PASS acp_runtime::tests::acp_limited_first_profile_fails_over_to_second_profile
PASS acp_runtime::tests::acp_failover_records_limited_turn_then_second_profile_session_usage_and_cost
Summary 6 tests run: 6 passed, 895 skipped
```

Output abridged to the result lines; both runs printed the same six `PASS` lines. Part 3's second clause, from the same tree at `v6.41.0` and at `main`:

```sh
git grep -n -i -E '\b(claude|codex|agy|anthropic|openai|gemini|npx|bb)\b|claude-agent-acp|codex-acp' v6.41.0 -- crates/telar-core/src | wc -l
```

```text
0
```

### Parts 2 and 6 on the installation: priced turns since the upgrade

The window starts at the host restart that loaded telar 6.41.0 with guild v0.63.0. The upgrade log shows the host stopped at 15:38:01Z and a fresh pass at 15:38:09Z, so the window starts at seq 26167 (15:38:20 UTC). The operator read `work-recorded` per role from there with the [P11 query](#s2-every-automated-role-on-the-runtime), at the start of this window (16:15 UTC):

```text
role            rows  done  outcomes    profiles                             unpriced
architect       1     1     done        guild/runtime/acp/1@astra            0
builder         6     5     done,asked  guild/runtime/acp/1@claude-primary   0
chief-of-staff  7     7     done        guild/runtime/acp/1@astra            0
lead            6     6     done        guild/runtime/acp/1@claude-primary   0
reviewer        4     4     done        guild/runtime/acp/1@sol              0
```

Every row names a runtime profile and a session and has a numeric usd. The builder's `asked` row is this seat's Part 5 ask. The last priced `done` row per role, with the verifier's first, which ran after the operator's read:

| Role | Seq | Seat | Profile | Session | Started, ended (UTC) | usd |
| --- | --- | --- | --- | --- | --- | --- |
| reviewer | 26361 | s-000621 | `guild/runtime/acp/1@sol` | R1 | 15:45:00.489, 15:45:27.546 | 0.0506 |
| builder | 26483 | s-000622 | `guild/runtime/acp/1@claude-primary` | B1 | 16:10:35.352, 16:11:08.853 | 0.3304 |
| lead | 26472 | s-000387 | `guild/runtime/acp/1@claude-primary` | L1 | 16:03:43.200, 16:04:28.712 | 0.4069 |
| verifier | 26753 | the verifier reading c-000671 | `guild/runtime/acp/1@claude-primary` | V1 | 17:01:42, 17:04:02 | 0.1834 |

No adapter between turns, at 16:15:30 UTC with the reviewer seat closed and every turn seat idle: each idle turn seat's `activePgid` was `null`, and the only ACP processes were one `codex-acp` group, the live chief's:

```text
s-000387 {"lastState":"idle","activePgid":null}
s-000475 {"lastState":"idle","activePgid":2562697}
s-000479 {"lastState":"idle","activePgid":null}
s-000487 {"lastState":"idle","activePgid":null}
s-000489 {"lastState":"idle","activePgid":null}
s-000622 {"lastState":"idle","activePgid":null}
2562697 2562697 37:21 @agentclientprotocol/codex-acp@2.14.0
2562764 2562697 37:21 'codex-acp'
2562765 2562697 37:21 …/node_modules/.bin/codex-acp
```

### Part 4 on the installation: seat roots

At 16:00 UTC, every seat root belonged to a seat with a live seat file, and to no other:

```sh
ls ~/.local/state/telar/telar/seat-roots
ls ~/.local/state/telar/telar/seats | sed 's/\..*//' | sort -u
```

```text
s-000387 s-000475 s-000479 s-000487 s-000489 s-000615 s-000622
s-000387 s-000475 s-000479 s-000487 s-000489 s-000615 s-000622
```

s-000615 had a seat root and a worktree at 16:00 UTC. By 16:15 UTC, after it closed, both were gone.

The workspaces directory also holds worktrees for `s-000117` and `s-000145`, which have no seat root. The trail closed both seats on 2026-12-11, before the runtime cutover, when the bb runner ran them (`c665a.log`):

```text
seq   kind         seat      role      at
5580  seat-closed  s-000145            2026-12-11 20:01:22
6681  seat-closed  s-000117            2026-12-11 23:23:56
```

Both worktrees were still there after the orderly host restart at 16:23:28 UTC ([Part 8](#part-8-on-the-installation-the-chiefs-orderly-restart)). Seat roots before and after the restart: `s-000387 s-000475 s-000479 s-000487 s-000489 s-000622`, the same list as the seat files.

Deviation: these two worktrees belong to seats that ended under the bb runner, and the host start did not remove them. s-000615, which ended on the runtime, left nothing. The two stay on disk until someone removes them.

### Part 5 on the installation: an ask, correlated by id

This builder seat asked during its own turn:

```sh
telar ask 'Part 5 check for the ports verification (c-000665): is this question in your inbox, in telar status and in the bb watch (status --surface guild/surface/bb/1)? Reply with telar reply and the words: P5 reply: seen in the inbox.'
```

```text
ASK_RECORDED s-000622 f-026456
```

At 16:03:46 UTC, in the seat's next turn, the same id was in the instance's inbox and in both surfaces' inboxes:

```sh
telar -i telar status --json | jq -c '.instances[0].inbox'
telar -i telar status --surface guild/surface/bb/1
telar -i telar status --surface telar.std/surface/terminal/1
```

```text
[{"id":"f-026456","seat":"s-000622","role":"builder","cases":["c-000665"],"question":"Part 5 check for the ports verification (c-000665): ...","askedAtMs":1797177790266}]
telar inbox · guild/surface/bb/1
  f-026456  ask  builder  telar/s-000622  Part 5 check for the ports verification (c-000665): ...  asked 2026-12-13T16:03:10.266Z  cases c-000665
telar inbox · telar.std/surface/terminal/1
  f-026456  ask  builder  telar/s-000622  Part 5 check for the ports verification (c-000665): ...  asked 2026-12-13T16:03:10.266Z  cases c-000665
```

The User replied through the operator. At 16:05:12 UTC this seat's `telar show --json` held the reply, and reading it emptied both `replies` and the bb inbox:

```text
{"replies":[{"id":"f-026465","askId":"f-026456","answer":"P5 reply: seen in the inbox"}]}
READ_RECORDED f-026456 s-000622 f-026465 (1 entries)
{"replies":null,"unread":0}
telar inbox · guild/surface/bb/1
  Inbox empty
```

The operator read the ask's rows by its fact id (`c665a.log`):

```text
26456  16:03:10  extension-observed  input:telar.ask  {"telar.ask":{"askedAtMs":1797177790266,"cases":["c-000665"],"question":"Part 5 check ...","role":"builder","seat":"s-000622"}}
26459  16:03:15  work-recorded       outcome asked, profile guild/runtime/acp/1@claude-primary, session B1, started 15:55:24.310, ended 16:03:12.380, usd 3.2098747
```

The operator's bb watch at 16:03:52 UTC showed `f-026456  ask  builder  telar/s-000622  Part 5 check …`. The reply at 16:04:05 UTC printed `REPLY_RECORDED f-026456 f-026465`, and the watch had no rows at 16:04:10 UTC.

### Part 7 on the installation: terminal attach, waiting and `--now`

Done-when: from the terminal surface, the User attaches to a seat (waiting, and with `--now`), talks to it, and closes it. The trail then shows the attached turn with its cost and the seat continuing on the same session.

Both runs attached to this builder seat, s-000622, on session B1 (`guild/runtime/acp/1@claude-primary`), with `telar attach telar/s-000622 [--now] --surface telar.std/surface/terminal/1`. Each started on a word that woke the seat, and each used a fresh marker that this seat was not given.

**First attempt: no resume command.** At 16:22:49 UTC the hold was on the trail, and a competing attach was refused with `error: s-000622 is held by telar.std/surface/terminal/1 (SEAT_HELD)`. At 16:22:51 UTC the waiting attach then failed with `error: the runtime has no resume command (ATTACH_UNSUPPORTED)` (exit 1) and released the seat. The cause was the host config: the Claude profiles that every turn role uses set no `resumeCmd`, so no turn seat on Claude could be attached. Only the chief's profiles set one. The operator added `resumeCmd` to those profiles, and both runs below ran on that config.

**W, waiting.** The operator's log (`c665-o7.log`) and this seat's own poll:

```text
## W2 builder working 2026-12-13T16:33:59Z {"lastState":"working","activePgid":2646081}
W3 START 16:33:59
## W4 2026-12-13T16:34:05Z
error: s-000622 is held by telar.std/surface/terminal/1 (SEAT_HELD)
exit 1
[{"role":"builder","case":"c-000665","surface":"telar.std/surface/terminal/1"}]
## W5 2026-12-13T16:34:29Z native session opened with Claude's folder trust prompt for the seat worktree; answered Yes
W3 EXIT 0 16:34:55
## W6 2026-12-13T16:34:58Z
null
{"lastState":"idle","activePgid":null}
```

This seat saw the hold in `heldSeats` at 16:34:06 UTC and ended its turn (turn 8). The native session then opened. The User typed `P7W marker: <MW>. Reply only with ACK <MW>.` at 16:34:44.491 UTC, and the session answered `ACK <MW>` at 16:34:45.824 UTC (B1's transcript).

**N, `--now`.** This seat held a foreground command and did not end its turn (turn 10). The operator attached with `--now`:

```text
## N2 builder working 2026-12-13T16:45:07Z {"lastState":"working","activePgid":2650563}
## N4 typed at 2026-12-13T16:45:23Z
## N4 ACK seen 2026-12-13T16:45:29Z
N3 EXIT 0 16:45:31
## N5 2026-12-13T16:45:33Z
null
```

The User typed `P7N marker: <MN>. Reply only with ACK <MN>.` at 16:45:24.768 UTC, and the session answered at 16:45:25.587 UTC.

The trail for s-000622 over both runs (`work-recorded` and `seat-bound` rows, the `held` column from `holder.held`):

| Seq | at (UTC) | Fact | Work | Outcome | Started, ended (UTC) | usd |
| --- | --- | --- | --- | --- | --- | --- |
| 26631 | 16:33:59 | `seat-bound`, held `telar.std/surface/terminal/1` | | | | |
| 26632 | 16:34:11 | `work-recorded` | B1:turn-8 | `done` | 16:26:58.826, 16:34:10.322 | 0.2481 |
| 26633 | 16:34:55 | `work-recorded` | B1:attach-1797179651593 | `done` | 16:34:11.593, 16:34:55.413 | none |
| 26634 | 16:34:55 | `seat-bound`, no `held` | | | | |
| 26645 | 16:37:41 | `work-recorded` | B1:turn-9 | `done` | 16:37:17.331, 16:37:39.351 | 0.3382 |
| 26662 | 16:45:07 | `seat-bound`, held `telar.std/surface/terminal/1` | | | | |
| 26663 | 16:45:14 | `work-recorded` | B1:turn-10 | `cancelled` | 16:37:48.290, 16:45:11.032 | 0.1448 |
| 26664 | 16:45:31 | `work-recorded` | B1:attach-1797180314201 | `done` | 16:45:14.201, 16:45:30.994 | none |
| 26665 | 16:45:31 | `seat-bound`, no `held` | | | | |
| 26673 | 16:46:06 | `work-recorded` | B1:turn-11 | `done` | 16:45:32.682, 16:46:05.969 | 0.5021 |

Every row is on session B1. In W, the hold came first. The running turn 8 then ended `done`, and only after that did the attach row start. In N, the hold came first and turn 10 was recorded `cancelled`, with the attach row starting 3 s later. After each release the seat continued on B1. Turn 9 came from the operator's continue word, 2 minutes 22 s after the release. Turn 11 started 1.7 s after the release, on a word sent before the run. In each, this seat named the marker from session memory in a word to the lead (seqs 26638 and 26666), and the operator compared it with the marker typed: both matched. This seat read no transcript and no log before naming them.

The two attach rows carry no readings and so no `usd`. telar reads an attach's cost from the transcript at `cfg.transcriptDir`. A Claude turn seat's transcript lives under its own worktree path, which a profile cannot name, so the host has no transcript to price. Outcome c-000668 set out to price these attaches ([#679](https://github.com/aitoroses/telar/pull/679)). It was stopped unmerged: its readings reproduced charges priced from ambiguous evidence, which its contract forbids. Its successor, c-000687, prices Claude transcripts only (Codex dated sessions are deferred). It shipped in telar 6.42.0. The rerun below repeats W on that release.

Deviation: on the first resume in the seat worktree, Claude showed its folder-trust prompt, and the User answered it before typing. The background turns never showed this prompt.

#### Part 7 rerun on telar 6.42.0

The operator applied the rollout's profile change for both Claude accounts: `transcriptLayout: "claude-project"`, an absolute `env.CLAUDE_CONFIG_DIR` (including the primary account), and no `transcriptDir`. The operator then repeated W on this builder seat.

**W, waiting.** The hold took the seat, and the native session resumed on B1. It showed Claude's first-run setup and folder trust again, because the resume command now carries the explicit config directory. So the attach ran with the new profile config. The User typed a fresh marker. The User typed the marker at 20:14:19 UTC, and the operator's log (`c665-p7b.log`) shows the ACK at 20:14:25 UTC. The seat was then released. Afterwards, this seat named the marker from session memory in a word to the lead, without reading any transcript or log. The lead compared it with the operator's log, and it matched. The attach row is seq 27604, on session B1, from 20:10:43 to 20:14:26 UTC, and it carries no readings.

**Why the row has no readings.** The session file is `<CLAUDE_CONFIG_DIR>/projects/<encoded worktree>/<B1>.jsonl`. Every `sessionId` and `cwd` in it matches. Three assistant records in it are Claude's own `<synthetic>` messages, written before the attach at 16:03, 16:24 and 16:45 UTC. Their usage counters are all zero, and each has `"output_tokens_details": null`. In 6.42.0, `decodeUsage` (`packages/telar/src/std/claude-transcript.ts`) reads `output_tokens_details` only as an object, so a present `null` fails decoding. Because `since` decodes the whole file before it counts anything, the whole interval reads nothing. That is the contract's fail-closed rule working on a record shape the decoder did not expect. The pricing interval itself was right: the lead ran the released module on the same file and interval with only the three `null` fields removed, and it returned one `claude-opus-5-5` reading for the marker exchange (2 input, 13 output, 101038 cache-write tokens). That is the lead's calculation, not a trail reading.

So W on 6.42.0 meets every part of the clause except cost. A fix release must read a `null` `output_tokens_details` as absent and decide how a `<synthetic>` record inside an attach window prices. After it rolls out, W and N run again, and each needs a priced row.

Deviation: the 6.42.0 W attach is unpriced because of this decoder bug (seq 27604).

#### Part 7 on telar 6.42.1

Release 6.42.1 reads a `null` `output_tokens_details` as absent. The operator upgraded at a quiet point with the script `up6421.sh`, which:

1. Waits until no turn older than 180 s is running.
2. Backs up the binary and the config.
3. Stops the host.
4. Runs `telar upgrade 6.42.1` and moves the Guild import to v0.63.4.
5. Runs `telar update` and `telar check`, and reverts both if either fails.
6. Starts the host, then reads status and runs `replay`.

Its log, `upgrade-6.42.1.log`:

```text
host stopped 21:29:00Z
ExecMainStatus=0
UPGRADED 6.42.0 -> 6.42.1; no host is running
CHECKED telar (3 scenarios, replay ok, cases 0428d8b833f2470792b75c59b48411712eb64d0a90e555cdd3ad2b579f5fc7d9)
fresh pass 21:29:12Z
{"host":"ok","telarVersion":"6.42.1","installVersion":"v0.63.4"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 702 cases, 27809 entries
```

**Scope of the profile change, by the chief's ruling.** The two Claude profiles share one profile builder, so `transcriptLayout: "claude-project"` applies to both. `claude-seedtag` already set `env.CLAUDE_CONFIG_DIR`, so the explicit config directory is new only on `claude-primary`. The chief's fixed `transcriptDir` is gone. `claude-seedtag` ran no turn after the change, so it stays an untested fallback. The attaches below run on `claude-primary`.

**Background turns first.** Before the attaches, the lead read the trail read-only for priced `claude-primary` background rows after the upgrade (`r-primary-rows-6.42.1.md`, 21:42:58 UTC):

```sh
sqlite3 -readonly -header -column <trail.sqlite> "SELECT seq, datetime(at_ms/1000,'unixepoch') AS at, json_extract(payload,'$.seat_id') AS seat, json_extract(payload,'$.profile') AS profile, json_extract(payload,'$.work_id') AS work, json_extract(payload,'$.outcome') AS outcome, json_extract(payload,'$.started_at') AS started, json_extract(payload,'$.ended_at') AS ended, json_extract(payload,'$.evidence.readings.usd') AS usd FROM facts WHERE seq IN (27844,27845,27877) ORDER BY seq"
```

| Seq | at (UTC) | Seat | Profile | Work | Outcome | Started, ended (UTC) | usd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 27844 | 21:30:18 | s-000387 (lead) | `guild/runtime/acp/1@claude-primary` | L1:turn-167 | `done` | 21:29:55.729, 21:30:17.895 | 0.217755 |
| 27845 | 21:30:18 | s-000651 | `guild/runtime/acp/1@claude-primary` | turn-4 | `done` | 21:29:09.737, 21:30:15.431 | 0.2956808 |
| 27877 | 21:31:56 | s-000489 | `guild/runtime/acp/1@claude-primary` | turn-64 | `done` | 21:31:31.516, 21:31:56.445 | 0.3449488 |

Rows 27844 and 27877 started after the upgrade's fresh pass at 21:29:12 UTC, so they prove priced background turns on 6.42.1. Row 27845 started at 21:29:09.737 UTC, before the fresh pass that the log confirms, so it is not counted as 6.42.1 evidence.

**W, waiting, on 6.42.1.** The operator's log (`c665-p7c.log`):

```text
## W working check 2026-12-13T21:38:20Z {"lastState":"working","activePgid":385084}
## W competing 2026-12-13T21:38:26Z
error: s-000622 is held by telar.std/surface/terminal/1 (SEAT_HELD)
exit 1
[{"role":"builder","case":"c-000665","surface":"telar.std/surface/terminal/1"}]
## account check: last work row (27911, 'guild/runtime/acp/1@claude-primary')
## W: Claude offered to make auto mode the default; declined (Esc)
## W typed 2026-12-13T21:38:53Z marker <MW3>
## W ACK seen 2026-12-13T21:38:59Z
W START 21:38:20
W EXIT 0 21:39:00
```

This seat saw the hold at 21:38:27 UTC and ended its turn. The two rows that followed, on session B1:

| Seq | at (UTC) | Work | Outcome | Started, ended (UTC) | Readings |
| --- | --- | --- | --- | --- | --- |
| 27911 | 21:38:30 | B1:turn-26 | `done` | 21:29:40, 21:38:28 | input 10, output 1479, cacheRead 706862, cacheWrite 4745, usd 0.1947 |
| 27912 | 21:39:00 | B1:attach-1797197910748 | `done` | 21:38:30, 21:39:00 | input 2, output 15, cacheRead 0, cacheWrite 153390, cacheWrite1h 153390, thought 0, usd 1.227428 |

The hold came first, the running turn ended `done`, and only then did the attach row start. The session file holds one assistant record inside the attach interval. The record is model `claude-opus-5-5`, at 21:38:55.171 UTC, answering the marker typed at 21:38:54.272 UTC. Its usage is `input_tokens` 2, `output_tokens` 15, `cache_read_input_tokens` 0, and `cache_creation_input_tokens` 153390, all of it `ephemeral_1h_input_tokens`. At the profile's `claude-opus-5-5` rates (USD per million tokens: input 4, output 20, cacheWrite1h 8), the cost is 2 × 4 + 15 × 20 + 153390 × 8 = 1227428 µUSD = 1.227428 USD. That equals the row's `usd`. This seat named the marker from session memory in a word to the lead (f-027915), after the release and before reading the operator's log or the session file. The operator's log records the comparison: `## W recall: builder word 27915 at 21:39:19Z states the marker: match`.

Deviation: Claude offered to make auto mode the default on this resume, and the User declined it before typing.

**N, `--now`, on 6.42.1.** This seat held a foreground command and did not end its turn. The operator attached with `--now` (`c665-p7c.log`):

```text
## N working check 2026-12-13T21:43:44Z {"lastState":"working","activePgid":496043}
## N typed 2026-12-13T21:43:59Z marker <MN3>
## N ACK seen 2026-12-13T21:44:05Z
N EXIT 0 21:44:07
## N after 2026-12-13T21:44:09Z
null
```

The rows on session B1:

| Seq | at (UTC) | Work | Outcome | Started, ended (UTC) | Readings |
| --- | --- | --- | --- | --- | --- |
| 27933 | 21:42:57 | B1:turn-27 | `done` | 21:39:01, 21:42:57 | input 34, output 11283, cacheRead 2786777, cacheWrite 29505, usd 0.9307 |
| 27946 | 21:43:50 | B1:turn-28 | `cancelled` | 21:43:00, 21:43:47 | input 6, output 1043, cacheRead 524945, cacheWrite 4699, usd 0.1494 |
| 27951 | 21:44:07 | B1:attach-1797198230320 | `done` | 21:43:50, 21:44:07 | input 2, output 15, cacheRead 14206, cacheWrite 173909, cacheWrite1h 173909, thought 0, usd 1.3944212 |

The running turn 28 was recorded `cancelled`, and the attach row started 3 s after it ended. The session file holds two assistant records inside the attach interval:

- A `<synthetic>` record at 21:43:50.579 UTC, with every counter zero. It was written 3 s after turn 28 ended `cancelled`. 6.42.1 prices beside synthetic zero records ([#682](https://github.com/aitoroses/telar/pull/682)), and the row below shows it did here.
- The `claude-opus-5-5` reply at 21:44:01.590 UTC, answering the marker typed at 21:44:00.873 UTC. Its usage is `input_tokens` 2, `output_tokens` 15, `cache_read_input_tokens` 14206, and `cache_creation_input_tokens` 173909, all of it one-hour.

At the profile's rates, 2 × 4 + 15 × 20 + 14206 × 0.2 + 173909 × 8 = 1394421.2 µUSD = 1.3944212 USD. That equals the row's `usd`. This seat named the marker from session memory in a word to the lead (f-027954), after the release and before reading the operator's log or the session file. The lead compared it with the marker the operator's log shows typed at 21:43:59 UTC, and it matched. The seat was released at 21:44:07 UTC.

### Part 8 on the installation: the chief's orderly restart

At 16:23:25 UTC the operator stopped the host in order, under P11's young-turn rule: the lead and this builder had turns younger than 180 s. The operator's script (`c665-o8.sh`), after the quiet-point wait of P11's `p11-host-b.sh`, with `S=~/.local/state/telar/telar`:

```sh
date -u +%FT%TZ; jq -c '{lastState,activePgid,completedTurns,profileSessions}' $S/seats/s-000475.json
systemctl --user stop telar-host; date -u +%FT%TZ
systemctl --user show telar-host -p ActiveState -p ExecMainCode -p ExecMainStatus
flock -n "$S/host.lock" true && echo host.lock free
systemctl --user start telar-host; echo "started $(date -u +%FT%TZ)"; sleep 10
date -u +%FT%TZ; jq -c '{lastState,activePgid,completedTurns,profileSessions}' $S/seats/s-000475.json
telar -i telar status --json | jq -c '.instances[0] | {host,telarVersion,installVersion}'
telar -i telar replay 2>&1 | tail -1
```

Its output (`c665-o8.log`), with the chief's sessions aliased:

```text
2026-12-13T16:23:25Z
{"lastState":"idle","activePgid":2562697,"completedTurns":105,"profileSessions":{"guild/runtime/acp/1@astra":"<CA>","guild/runtime/acp/1@claude-primary":"<CC>"}}
2026-12-13T16:23:28Z
ExecMainCode=1
ExecMainStatus=0
ActiveState=inactive
host.lock free
started 2026-12-13T16:23:28Z
2026-12-13T16:23:38Z
{"lastState":"idle","activePgid":2643376,"completedTurns":105,"profileSessions":{"guild/runtime/acp/1@astra":"<CA>","guild/runtime/acp/1@claude-primary":"<CC>"}}
{"host":"ok","telarVersion":"6.41.0","installVersion":"v0.63.0"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 666 cases, 26530 entries
```

The live chief got a new adapter group on the same sessions. The installation config seats it `mode: "live"` with `surface: "guild/surface/bb/1"`. After the restart, the chief answered on its conversation, c-000586. This builder read the conversation's story read-only at 21:57:15 UTC (third window, on telar 6.42.1), with `TELAR_SEAT` unset:

```sh
telar -i telar case c-000586 --story --json | jq -c '.. | objects | select(.at? and (.at | test("^2026-12-13T16:2[3-7]"))) | {at, summary}'
```

```text
{"at":"2026-12-13T16:26:22.529Z","summary":"chief-of-staff s-000475 answered talking-answer: \"Track worktree attach pricing separately from the original Part 7 proof. The fir…\" → talking"}
{"at":"2026-12-13T16:27:05.672Z","summary":"chief-of-staff s-000475 answered talking-answer: \"Replace the narrower c-000667 with a single outcome for both transcript layouts.…\" → talking"}
{"at":"2026-12-13T16:27:06.671Z","summary":"children ended: c-000667 cancelled"}
{"at":"2026-12-13T16:27:33.164Z","summary":"chief-of-staff s-000475 answered talking-answer → talking"}
{"at":"2026-12-13T16:27:33.729Z","summary":"chief-of-staff s-000475 answered talking-answer → talking"}
```

The chief seat s-000475 answered four times between 16:26:22 and 16:27:34 UTC. That is about 3 minutes after the host restarted at 16:23:28 UTC, and inside the first window. This builder also read the chief's seat file read-only at 16:48:00 UTC, on telar 6.41.0 and guild v0.63.0:

```sh
jq -c '{lastState,activePgid,completedTurns,profileSessions}' ~/.local/state/telar/telar/seats/s-000475.json
```

It showed `completedTurns` 109 on the same adapter group and the same sessions:

```text
{"lastState":"idle","activePgid":2643376,"completedTurns":109,"profileSessions":{"guild/runtime/acp/1@astra":"<CA>","guild/runtime/acp/1@claude-primary":"<CC>"}}
```

The returned outputs do not include the `work-recorded` rows of those four prompts, so this section shows their session through the seat file, not through the trail.

The stop cut two turns younger than 180 s, this builder's and the lead's. This seat's next turn continued on B1: turn 7 (seq 26574, 16:24:48.238 to 16:26:52.758 UTC, `done`, 1.0507 USD).

### Part 9 on the installation: the runner code is gone

The installed module (the release cache entry whose sha256 is the lock's `ed051749…`) names the old runner id only where admission refuses it, in the check and in its message:

```sh
grep -o '.\{0,20\}guild/runner/bb/1.\{0,20\}' installation.mjs
grep -c 'cargoTargetCache\|BB_THREAD_ID' installation.mjs
```

```text
RED_RUNNER: runner "guild/runner/bb/1" was removed`,ng=`S
.get(e,`runner`)===`guild/runner/bb/1`;function ag(e){let
0
```

`modules/world/surface/bb.ts` at v0.63.0 defines `guild/surface/bb/1` as `terminalSurface`'s inbox and attach with a bb-only cfg check, and states that choosing it "changes no wake". At 16:02:26 UTC, with nothing open, `telar -i telar status --surface guild/surface/bb/1` printed `telar inbox · guild/surface/bb/1` and `Inbox empty` (exit 0). The Part 5 ask above then showed in it.

#### bb attach on telar 6.42.1

P11 S5 attached from bb on 6.40.0. Release 6.41.0 changed the launch gate that every attach command passes, so the attach ran again on 6.42.1 and guild v0.63.4, on this builder seat:

```sh
telar attach telar/s-000622 --surface guild/surface/bb/1
```

The operator's log (`c665-p7c.log`):

```text
## B start check 2026-12-13T21:46:50Z {"lastState":"working","activePgid":549887}
## B held 2026-12-13T21:48:08Z [{"role":"builder","case":"c-000665","surface":"guild/surface/bb/1"}]
## B typed 2026-12-13T21:48:18Z marker <MB>
## B ACK seen 2026-12-13T21:48:24Z
B EXIT 0 21:48:25
## B after 2026-12-13T21:48:28Z
null
{"lastState":"idle","activePgid":null}
```

The rows for s-000622, on session B1:

| Seq | at (UTC) | Fact | Work | Outcome | Started, ended (UTC) | Readings |
| --- | --- | --- | --- | --- | --- | --- |
| 27973 | 21:46:50 | `seat-bound`, held `guild/surface/bb/1` | | | | |
| 27975 | 21:48:05 | `work-recorded` | B1:turn-30 | `done` | 21:46:45, 21:48:05 | input 6, output 1206, cacheRead 617790, cacheWrite 4716, usd 0.1713 |
| 27976 | 21:48:25 | `work-recorded` | B1:attach-1797198485814 | `done` | 21:48:05.814, 21:48:25 | input 2, output 15, cacheRead 14206, cacheWrite 204668, cacheWrite1h 204668, thought 0, usd 1.6404932 |
| 27977 | 21:48:25 | `seat-bound`, no `held` | | | | |

The hold on the bb surface came first, at 21:46:50 UTC. The running turn 30 then ended `done`, and the attach row started after it (the work id carries its start, 21:48:05.814 UTC). The session file's last turn-30 reply is at 21:48:05.557 UTC, before the attach. Inside the attach interval it holds one `claude-opus-5-5` record, at 21:48:19.703 UTC, answering the marker typed at 21:48:19.035 UTC. Its usage is `input_tokens` 2, `output_tokens` 15, `cache_read_input_tokens` 14206, and `cache_creation_input_tokens` 204668, all of it one-hour. At the profile's rates, 2 × 4 + 15 × 20 + 14206 × 0.2 + 204668 × 8 = 1640493.2 µUSD = 1.6404932 USD, the row's `usd`. The seat was released at 21:48:25 UTC and went idle on the same session. This seat named the marker from session memory in a word to the lead (f-027990), after the release and before reading the operator's log or the session file. It matches the marker the log shows typed at 21:48:18 UTC.

### Closing window

Operator session 1 closed at 2026-12-13T16:46:08Z with block S of the script, run from the installation's config directory:

```sh
date -u +%FT%TZ; telar --version
telar status --json | jq -c '.instances[] | {name,host,telarVersion,installVersion,heldSeats}'
grep -o 'telar-guild@v[0-9.]*' telar.lock | sort -u
telar check --all 2>&1 | tail -2
telar replay -i telar 2>&1 | tail -1
```

Its output, in which the end block's `check` printed only its last line:

```text
telar 6.41.0
{"name":"telar","host":"ok","telarVersion":"6.41.0","installVersion":"v0.63.0","heldSeats":null}
telar-guild@v0.63.0
telar     ok      -
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 669 cases, 26676 entries
```

Operator session 1 ran from 15:55 to 16:46 UTC. The first window did not end there. It went on, on telar 6.41.0 and guild v0.63.0, until the host stopped for the 6.42.0 upgrade at 19:49:38 UTC (`upgrade-6.42.0.log`). There was no upgrade before that, so it is one evidence window. Its only config change was the `resumeCmd` the operator added for Part 7. The seat-file read at 16:48:00 UTC, the verifier turn at 17:04 UTC and the cost check at 17:17 UTC below all fall in it.

The 6.42.1 window closed at 2026-12-13T21:49:32Z with block S2 of the second operator script (`c665b.sh end`, output in `c665b-end.log`). Block S2 is block S plus a read-only read of the trail head, through the script's helper `q`:

```sh
q() { python3 - "$1" <<'PY'
import sqlite3, sys, os
db = sqlite3.connect("file:" + os.path.expanduser("~/.local/share/telar/telar/trail.sqlite") + "?mode=ro", uri=True)
cur = db.execute(sys.argv[1])
print("\t".join(d[0] for d in cur.description))
for row in cur: print("\t".join("" if v is None else str(v) for v in row))
PY
}
date -u +%FT%TZ; telar --version
telar status --json | jq -c '.instances[] | {name,host,telarVersion,installVersion,heldSeats}'
grep -o 'telar-guild@v[0-9.]*' telar.lock | sort -u
telar check --all 2>&1 | tail -1; telar replay -i telar 2>&1 | tail -1
q "SELECT max(seq) AS head FROM facts"
```

Its output, with the date line left out:

```text
telar 6.42.1
{"name":"telar","host":"ok","telarVersion":"6.42.1","installVersion":"v0.63.4","heldSeats":null}
telar-guild@v0.63.4
telar     ok      -
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 703 cases, 27977 entries
head
27977
```

The third window ran from the upgrade's fresh pass at 21:29:12 UTC to this block at 21:49:32 UTC, with no upgrade and no config change. The head, 27977, is the bb attach's release row, so nothing was recorded after the last attach.

The Part 6 verifier row came after operator session 1, inside the first window. The operator read seq 26753 from the trail after session 1 closed, and the lead relayed its fields. The operator's second session reran the [P11 work-row query](#s2-every-automated-role-on-the-runtime) for that seq, read-only, at 19:59 UTC (block V, `c665b-start.log`; tabs aligned and the session aliased here):

```sh
q "SELECT seq, datetime(at_ms/1000,'unixepoch') AS at, case_id, json_extract(payload,'\$.seat_id') AS seat, json_extract(payload,'\$.outcome') AS outcome, json_extract(payload,'\$.profile') AS profile, substr(json_extract(payload,'\$.session'),1,8) AS session8, json_extract(payload,'\$.started_at') AS started, json_extract(payload,'\$.ended_at') AS ended, printf('%.4f', json_extract(payload,'\$.evidence.readings.usd')) AS usd FROM facts WHERE seq = 26753"
```

```text
seq    at                   case_id  seat      outcome  profile                             session8  started                   ended                     usd
26753  2026-12-13 17:04:05           s-000626  done     guild/runtime/acp/1@claude-primary  V1        2026-12-13T17:01:42.150Z  2026-12-13T17:04:02.686Z  0.1834
```

This builder checked the row against its reading's case cost at 17:17 UTC, with telar 6.41.0 and guild v0.63.0 installed:

```sh
telar -i telar case c-000671 --json | jq -c '{title, protocol, state, parent, cost}'
```

```text
{"title":"verifier reading of c-000668 · Price terminal attaches for Claude worktrees and Codex dated sessions","protocol":"reading","state":"ready","parent":"c-000668","cost":{"known":true,"usd":0.18343140000000002,"reason":null,"turns":1,"unknownTurns":0,"sharedTurns":0}}
```

### Verdict

Passed. All 29 clauses are met. Two of them were met only after upgrades, on telar 6.42.1 and guild v0.63.4, in their own evidence window:

- **Part 7, the attached turn's cost (met on 6.42.1):** every attach row is on the right session, and every row before 6.42.1 has no `usd`. On 6.41.0 (seqs 26633 and 26664), no profile `cfg.transcriptDir` could name a Claude turn seat's transcript under its worktree. The first attempt to price it, outcome c-000668 ([#679](https://github.com/aitoroses/telar/pull/679), unmerged), was stopped by escalation because its readings kept finding paths that priced malformed or ambiguous transcripts: unusable Claude identities, contradictory Codex repeats, null counters priced as zero, skipped blank records, and a charge doubled by an unidentified usage row. Its successor, c-000687, shipped in 6.42.0. On 6.42.0, W again held, exchanged a marker and released, but its row (seq 27604) is unpriced. The cause is three `<synthetic>` records with `"output_tokens_details": null`, which the 6.42.0 decoder refuses ([Part 7 rerun](#part-7-rerun-on-telar-6420)). On 6.42.1 (guild v0.63.4), the waiting attach (seq 27912, 1.227428 USD) and the `--now` attach (seq 27951, 1.3944212 USD) each record a priced row that matches its transcript to the micro-dollar ([Part 7 on telar 6.42.1](#part-7-on-telar-6421)). Each marker was named from session memory and matched the operator's log.
- **Part 9, bb attach on the current release (met on 6.42.1):** the launch gate changed in 6.41.0, so P11's bb attach on 6.40.0 no longer stood. On 6.42.1 a `guild/surface/bb/1` attach held this builder seat, waited for its turn to end, exchanged a marker, released, and recorded a priced attach row (seq 27976, 1.6404932 USD) that matches its transcript ([bb attach on telar 6.42.1](#bb-attach-on-telar-6421)).

Deviations, none of which fails a clause:

- Part 1's "modules the bb runner calls" is historical. Part 9 removed the caller by design (guild ADRs 0128 and 0129).
- Part 0's agy result is the probe's, on the same version. The User ruled out its account.
- Two worktrees from seats that ended under the bb runner are still on disk (Part 4).
- The first attach on the seat worktree showed Claude's folder-trust prompt (Part 7). The 6.42.0 rerun showed it again, with first-run setup, because the attach ran under the explicit config directory.
- The 6.42.0 W attach (seq 27604) is unpriced. The decoder refuses three `<synthetic>` records with `"output_tokens_details": null` that were written before the attach. 6.42.1 fixed it (Part 7 on telar 6.42.1).
- The Part 8 restart cut two turns younger than 180 s, by P11's young-turn rule.
- `claude-seedtag` ran no turn after the profile change, so its pricing on the new layout is untested. By the chief's ruling, it stays a fallback and the attaches run on `claude-primary` (Part 7 on telar 6.42.1).
- On the 6.42.1 W resume, Claude offered to make auto mode the default, and the User declined it (Part 7).

Tracked separately from #544: c-000657's live profile switch (#675, not released), and the fresh-seat first-prompt check on the next reopened outcome. telar#544 stays open; the chief decides its closure from this record.

## Status

The table below is the status of Parts 2-6 as of guild v0.57.4 and telar 6.31.3. Part 9 P4 and P11 each have their own verdict: [P4](#p4-verdict) and [P11](#p11-verdict).

| Part | Role | Done-when | State |
| --- | --- | --- | --- |
| 2 | reviewer | A real reading completes; its `work-recorded` carries outcome, profile, session and usd; no adapter process and no `activePgid` between turns | proven: after the fix (#623), reviewer turns on the runtime are recorded `done` with usd |
| 3 | reviewer | A limited turn advances to the next profile in the same pass; telar-core names no adapter or account | proven with the labelled stub: a `limited` turn on `sol` followed by a `done` turn on `claude-primary` on the same seat; telar-core is clean |
| 4 | reviewer | An ended seat's `seat-roots/<seat>` and worktree are gone; a host restart sweeps the roots of ended seats | proven: an ended seat leaves no root or worktree, and after a restart only open seats keep roots |
| 5 | any moved role | A seat asked through `telar send` runs `telar ask`; its turn records outcome `asked`; the question reaches the User's inbox | proven: a watched turn that asked is recorded `asked`, and its question was in the User's inbox; it then left unanswered (open finding) |
| 6a | builder | The builder seat rebound on the runtime continues this outcome; its turns carry outcome and usd | proven: the rebound seat's first turn is recorded `done` with profile, session and usd |
| 6b | verifier | Verifier turns carry outcome and usd | proven: the first verifier turn is recorded `done` with profile, session and usd |
| 6c | lead | Lead turns carry outcome and usd | proven: five lead turns recorded `done` with one session and usd; no adapter process between turns |

At the end of Parts 2-6, every role they named ran on `guild/runtime/acp/1`, and the bb runner served the chief of staff and the architect. Since P4 every automated role is on the runtime. Since P11 the installation runs a guild release with no bb runner, and bb is only the User's surface. The inlined cargo target cache entry stays (see [Profiles](#profiles)).

Findings the cutover surfaced, each in [Failures](#failures):

- Fixed during the cutover: the 60 s turn bound and turns inside the host pass (#612, #616), a cancelled-after-answer turn recorded as `failed` (#623), a seat's empty release cache (#625), `just check` failing in a runtime seat (#626), and the host stalling on a config reload (#627).
- Open at the end of Parts 2-6: an unanswered question leaves the User's inbox when the asking seat's next turn ends. On telar 6.35.1 the P4 question stayed open across two later turns of the asking seat until the User replied ([Step 6](#step-6-a-user-exchange-from-bb-d3)). On telar 6.40.0 the P11 question stayed open for an hour, across two host restarts and later turns of the asking seat ([S5](#s5-a-user-exchange-and-attach-from-bb-d5)).

## Profiles

Each account has one profile on `guild/runtime/acp/1`. The Claude accounts run `@agentclientprotocol/claude-agent-acp@0.117.1` and the `sol` account runs `@agentclientprotocol/codex-acp@2.14.0`, the versions the Part 0 probe passed, both through `npx` on the host `PATH`. `claude-seedtag` sets its own `CLAUDE_CONFIG_DIR`, `claude-primary` uses the default, and `ANTHROPIC_MODEL` selects the role's model. Prices are USD per million tokens from guild's `MODEL_PRICING` (standard tier, 5-minute cache writes).

| Role | Profiles, in failover order | Model |
| --- | --- | --- |
| reviewer | `sol`, `claude-primary`, `claude-seedtag` | `gpt-6.2-sol`, then `sonnet` |
| builder | `claude-primary`, `claude-seedtag` | `opus` |
| verifier | `claude-primary`, `claude-seedtag` | `sonnet` |
| lead | `claude-primary`, `claude-seedtag` | `opus` |

`claude-personal2` stays out. Per-role effort is not set, because `AcpRuntimeCfg` has no effort field.

Both adapters answered `initialize` on the host before the first change:

```sh
INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}'
for pkg in @agentclientprotocol/claude-agent-acp@0.117.1 @agentclientprotocol/codex-acp@2.14.0; do
  echo "== $pkg"; (echo "$INIT"; sleep 25) | timeout 40 npx -y $pkg 2>/dev/null | head -1 | cut -c1-300
done
```

```text
== @agentclientprotocol/claude-agent-acp@0.117.1
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"_meta":{"claudeCode":{"promptQueueing":true},"authStatus":{}},"promptCapabilities":{"image":true,"embeddedContext":true},"mcpCapabilities":{"http":true,"sse":true,"acp":true},"auth":{"logout":{},"status":{}},"quota":{},"prov
== @agentclientprotocol/codex-acp@2.14.0
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/codex-acp","title":"Codex","version":"2.14.0"},"agentCapabilities":{"auth":{"logout":{},"status":{}},"providers":{},"quota":{},"loadSession":true,"promptCapabilities":{"embeddedContext":true,"image":true}
```

The inlined cargo target cache entry (`workspaceCacheFiles` `.cargo/config.toml`) stays, because builder and verifier seats on `guild/runtime/acp/1` still compile Rust in guild worktrees that the runtime prepares with `workspaceCacheFiles`.

The shared target has a cost, seen while building this record: every seat worktree builds into `roots/cache/telar/cargo-target` (from `roots/workspaces/.cargo/config.toml`), and `telar-source-check` tests read files under `env!("CARGO_MANIFEST_DIR")`. While other builder seats compiled, two full `just check` runs in this worktree failed 2 and 4 of those tests with `NotFound`. The same 11 tests passed alone (`cargo nextest run -p telar-source-check binary::`). This record does not change the entry.

## Config-change log

Paths are relative to the telar config directory (`~/.config/telar`). Each change is followed by `telar check` on the host.

### Change 1: profiles in `accounts.ts`

Adds `acpProfiles`; no role uses it yet. Applied on the host at 09:31 UTC with one fix: `CLAUDE_CONFIG_DIR` holds the absolute path, because env values do not expand `~` (shown as `~` below).

```diff
--- a/accounts.ts
+++ b/accounts.ts
@@ -120,3 +120,46 @@
       ],
     },
 ] as const;
+
+/** ACP runtime profiles (telar#544): one per account, run on guild/runtime/acp/1. */
+const ACP_RUNTIME = "guild/runtime/acp/1" as const;
+const claudeAcp = ["-y", "@agentclientprotocol/claude-agent-acp@0.117.1"];
+const codexAcp = ["-y", "@agentclientprotocol/codex-acp@2.14.0"];
+const claudeConfigDir: Readonly<Record<string, Readonly<Record<string, string>>>> = {
+  "claude-primary": {},
+  "claude-seedtag": { CLAUDE_CONFIG_DIR: "~/.cc-subscription-switch/accounts/seedtag" },
+};
+/** USD per million tokens, from guild's MODEL_PRICING (standard tier, 5-minute cache writes). */
+const claudePricing = {
+  "claude-opus-5-5": { input: 4, output: 20, cacheRead: 0.2, cacheWrite: 5 },
+  "claude-sonnet-5-5": { input: 2, output: 10, cacheRead: 0.1, cacheWrite: 2.5 },
+  "claude-haiku-5-5": { input: 0.1, output: 0.5, cacheRead: 0.01, cacheWrite: 0.125 },
+  "claude-fable-5-2": { input: 8, output: 40, cacheRead: 0.2, cacheWrite: 10 },
+};
+const solPricing = {
+  "gpt-6.2-sol": { input: 2, output: 10, cacheRead: 0.1 },
+  "gpt-6.1-sol": { input: 2, output: 10, cacheRead: 0.1 },
+};
+const claudeProfile = (account: "claude-primary" | "claude-seedtag", model: "opus" | "sonnet") => ({
+  runtime: ACP_RUNTIME,
+  account,
+  cfg: {
+    executable: "npx",
+    args: claudeAcp,
+    env: { ...claudeConfigDir[account], ANTHROPIC_MODEL: model },
+    model: `claude-${model}-5-5`,
+    pricing: claudePricing,
+  },
+});
+const solProfile = {
+  runtime: ACP_RUNTIME,
+  account: "sol",
+  cfg: { executable: "npx", args: codexAcp, model: "gpt-6.2-sol", pricing: solPricing },
+};
+
+export const acpProfiles = {
+  reviewer: [solProfile, claudeProfile("claude-primary", "sonnet"), claudeProfile("claude-seedtag", "sonnet")],
+  builder: [claudeProfile("claude-primary", "opus"), claudeProfile("claude-seedtag", "opus")],
+  verifier: [claudeProfile("claude-primary", "sonnet"), claudeProfile("claude-seedtag", "sonnet")],
+  lead: [claudeProfile("claude-primary", "opus"), claudeProfile("claude-seedtag", "opus")],
+} as const;
```

`telar check` on the host:

```text
CHECKED telar (3 scenarios, replay ok)
```

### Change 2: reviewer on the runtime

Pre-move check: no reviewer, verifier or lead case is open, so no reviewer seat holds a turn or a worktree.

```sh
for r in reviewer builder verifier lead; do echo "== $r"; telar cases --waiting-on $r --flat --wide; done
```

```text
== reviewer
No matching cases.
== builder
CASE      STATE           WAITS ON  TITLE
c-000312  building 2m28   builder   #544 Parts 2-6 live cutover on the installation
c-000057  building 24m55  builder   #544 Part 7: attach and release, terminal surface
== verifier
No matching cases.
== lead
No matching cases.
```

```diff
--- a/installations/telar/telar.config.ts
+++ b/installations/telar/telar.config.ts
@@ -1,7 +1,7 @@
 import {
   "guild" as installation,
 } from "github:aitoroses/telar-guild@v0.49.0";
-import { personalAccounts, personalRouting, workAccounts } from "../../accounts.ts";
+import { acpProfiles, personalAccounts, personalRouting, workAccounts } from "../../accounts.ts";
 
 export default installation.config({
   name: "telar",
@@ -80,9 +80,7 @@
       verifier: {
         runner: "guild/runner/bb/1",
       },
-      reviewer: {
-        runner: "guild/runner/bb/1",
-      },
+      reviewer: { mode: "turn", profiles: acpProfiles.reviewer },
     },
   },
 });
```

`telar check` on the host passed with the same output. The first reviewer turn on the runtime failed (see [Failures](#failures)), and the conductor session reverted change 2 at 09:35:40 UTC the same day, so the reviewer is back on `guild/runner/bb/1`. Change 1 stays.

### Engine fixes before the next move

The first reviewer turn showed that a whole ACP turn was bounded by the wake budget and ran inside the host pass (see [Failures](#failures)). Two telar outcomes fixed this, and the cutover waited on both:

- ACP turns run off the host pass with an optional per-profile turn deadline, `AcpRuntimeCfg.timeoutMs` (#612, telar 6.29.0).
- The host pass tears down a stalled ACP turn after the cancel grace (#616, telar 6.30.0).

At 14:52 UTC the conductor session reported that the installation runs telar 6.30.0 and guild v0.57.1:

```text
CHECKED telar (3 scenarios, replay ok)
REPLAY_OK telar, 364 cases, 14094 entries
```

### Change 3: a turn deadline on every profile

Without `timeoutMs`, a turn is still bounded by `seating.wakeTimeoutMs` (60 s). Every profile gets 2 h. A stalled adapter is torn down after the cancel grace, so the long deadline holds no seat on a hung turn.

```diff
--- a/accounts.ts
+++ b/accounts.ts
@@ -125,6 +125,8 @@
 const ACP_RUNTIME = "guild/runtime/acp/1" as const;
 const claudeAcp = ["-y", "@agentclientprotocol/claude-agent-acp@0.117.1"];
 const codexAcp = ["-y", "@agentclientprotocol/codex-acp@2.14.0"];
+/** Turn deadline: a whole reading or build must fit; the host tears down a stalled turn after its cancel grace. */
+const turnTimeoutMs = 7_200_000;
 const claudeConfigDir: Readonly<Record<string, Readonly<Record<string, string>>>> = {
   "claude-primary": {},
   "claude-seedtag": { CLAUDE_CONFIG_DIR: "~/.cc-subscription-switch/accounts/seedtag" },
@@ -149,12 +151,13 @@
     env: { ...claudeConfigDir[account], ANTHROPIC_MODEL: model },
     model: `claude-${model}-5-5`,
     pricing: claudePricing,
+    timeoutMs: turnTimeoutMs,
   },
 });
 const solProfile = {
   runtime: ACP_RUNTIME,
   account: "sol",
-  cfg: { executable: "npx", args: codexAcp, model: "gpt-6.2-sol", pricing: solPricing },
+  cfg: { executable: "npx", args: codexAcp, model: "gpt-6.2-sol", pricing: solPricing, timeoutMs: turnTimeoutMs },
 };
 
 export const acpProfiles = {
```

Applied on the host by the conductor session:

```text
patching file accounts.ts
CHECKED telar (3 scenarios, replay ok)
```

### Change 2, again: reviewer on the runtime

Re-derived from the current host files, which now import guild v0.57.1:

```diff
--- a/installations/telar/telar.config.ts
+++ b/installations/telar/telar.config.ts
@@ -1,7 +1,7 @@
 import {
   "guild" as installation,
 } from "github:aitoroses/telar-guild@v0.57.1";
-import { personalAccounts, personalRouting, workAccounts } from "../../accounts.ts";
+import { acpProfiles, personalAccounts, personalRouting, workAccounts } from "../../accounts.ts";
 
 export default installation.config({
   name: "telar",
@@ -80,9 +80,7 @@
       verifier: {
         runner: "guild/runner/bb/1",
       },
-      reviewer: {
-        runner: "guild/runner/bb/1",
-      },
+      reviewer: { mode: "turn", profiles: acpProfiles.reviewer },
     },
   },
 });
```

Both changes dry-applied cleanly to the host files, and together they passed `telar check` on a scratch copy under another instance name, which was then retired and removed.

Pre-move check at 14:52:56 UTC. A reviewer reading is open, so change 2 waits until no reviewer case is open:

```text
== reviewer
CASE      STATE                  WAITS ON  TITLE
c-000364  reading-reviewer 5m13  reviewer  reviewer reading of c-000355 · #544: fatal drain detach does not wait on the hook mutex
== builder
CASE      STATE           WAITS ON  TITLE
c-000362  building 16m42  builder   #544 Part 7b follow-up: attach fails on a missing executable, keeps stderr
c-000312  building 40s    builder   #544 Parts 2-6 live cutover on the installation
== verifier
No matching cases.
== lead
No matching cases.
```

The conductor session repeated the check right before applying. At 14:59:49 UTC no reviewer case was open, and the only open builder cases were the Part 7b follow-up, the hook-mutex follow-up and this cutover. No verifier or lead case was open. Change 2 was applied at 14:59:50 UTC:

```text
patching file installations/telar/telar.config.ts
CHECKED telar (3 scenarios, replay ok)
```

From 14:59:50 UTC the reviewer runs on `guild/runtime/acp/1`, and the bb runner serves every other role.

### Change 4: builder on the runtime

The builder of this outcome is itself a builder seat. When this change is applied, the host settles every bb builder seat, which removes their worktrees, and binds a fresh builder seat on the runtime to this case. That seat continues from this PR's branch (`seat/telar/s-000299`), and its first turn is the Part 6a proof. The conductor session applies the change only when no builder turn is running and every builder worktree is clean and pushed.

```diff
--- a/installations/telar/telar.config.ts
+++ b/installations/telar/telar.config.ts
@@ -74,9 +74,7 @@
     runner: "guild/runner/bb/1",
     roles: {
       user: { manual: true },
-      builder: {
-        runner: "guild/runner/bb/1",
-      },
+      builder: { mode: "turn", profiles: acpProfiles.builder },
       verifier: {
         runner: "guild/runner/bb/1",
       },
```

The diff dry-applied to the host config and passed `telar check` on a scratch copy.

Builder check at 15:18 UTC: three builder seats were open, one for the Part 7b follow-up (mid-turn), one for the hook-mutex follow-up and one for this cutover. All three worktrees were clean and pushed (`status=0 unpushed=0`).

The conductor session applied change 4 at 15:33:12 UTC, when no builder turn was running and every builder worktree was clean and pushed. `telar check` on the host:

```text
CHECKED telar (3 scenarios, replay ok)
```

The host then bound the new builder seat with its seat root, `activePgid` set and `launchUnresolved` null, and the old seat's worktree is gone.

The trail shows the move (`telar case c-000312 --story --all`): the bb builder seat of this outcome settled and a fresh builder seat bound to it a minute later.

```text
15:34  seat s-000299 bound as builder
15:34  seat s-000299 closed
15:35  seat s-000354 bound as builder
```

At 15:37 UTC this was the only open builder case, and no reviewer, verifier or lead case was open:

```text
== reviewer
No matching cases.
== builder
CASE      STATE          WAITS ON  TITLE
c-000312  building 1m49  builder   #544 Parts 2-6 live cutover on the installation
== verifier
No matching cases.
== lead
No matching cases.
```

From 15:34 UTC the builder runs on `guild/runtime/acp/1`. The bb runner serves the verifier, the lead, the chief of staff and the architect.

### Change 5: verifier on the runtime

Derived from the host config at 15:37 UTC; it dry-applies cleanly (`patch --dry-run -p1` in `~/.config/telar`). The steps follow the same pattern as change 2:

1. Pre-move check, run again right before applying: no verifier case is open, so no verifier seat holds a turn or a worktree.

   ```sh
   for r in reviewer builder verifier lead; do echo "== $r"; telar cases --waiting-on $r --flat --wide; done
   ```

2. Apply the diff below, then run `telar check`. If it does not pass, restore the file and record the output.
3. Observe the first verifier turn on the runtime: the verifier is seated only for a `new-shape` outcome in `proving`, or for a reading of a `new-shape` result. Read its `work-recorded` row (outcome, profile, session, usd) after the turn ends; that is the Part 6b proof.
4. If the turn fails, restore `runner: "guild/runner/bb/1"` for the verifier the same day, run `telar check`, and record the failure.

```diff
--- a/installations/telar/telar.config.ts
+++ b/installations/telar/telar.config.ts
@@ -75,9 +75,7 @@
     roles: {
       user: { manual: true },
       builder: { mode: "turn", profiles: acpProfiles.builder },
-      verifier: {
-        runner: "guild/runner/bb/1",
-      },
+      verifier: { mode: "turn", profiles: acpProfiles.verifier },
       reviewer: { mode: "turn", profiles: acpProfiles.reviewer },
     },
   },
```

The conductor session's pre-move check at 15:44:53 UTC: one reviewer reading open on the runtime, the builder on Part 8 and this cutover, and no verifier or lead case. Change 5 was applied at 15:44:54 UTC:

```text
patching file installations/telar/telar.config.ts
CHECKED telar (3 scenarios, replay ok)
```

From 15:44:54 UTC the reviewer, builder and verifier run on `guild/runtime/acp/1`. The bb runner serves the lead, the chief of staff and the architect.

### Change 3b: a 30-minute turn deadline (stopgap)

While an ACP builder turn ran, the host stopped completing passes for about 12 minutes, and the conductor session restarted it (see [Failures](#the-host-stopped-completing-passes-during-an-acp-turn)). Until the fix for that stall ships, every ACP profile's turn deadline is 30 minutes instead of 2 hours, as decided on the spec conversation. This bounds how long one stalled turn can hold the host.

```diff
--- a/accounts.ts
+++ b/accounts.ts
@@ -126,4 +126,4 @@
 const codexAcp = ["-y", "@agentclientprotocol/codex-acp@2.14.0"];
 /** Turn deadline: a whole reading or build must fit; the host tears down a stalled turn after its cancel grace. */
-const turnTimeoutMs = 7_200_000;
+const turnTimeoutMs = 1_800_000;
 const claudeConfigDir: Readonly<Record<string, Readonly<Record<string, string>>>> = {
```

Applied on the host by the conductor session at 16:07:37 UTC:

```text
patching file accounts.ts
CHECKED telar (3 scenarios, replay ok)
```

This reload itself stalled the host a second time, with five ACP turns in flight; the conductor session restarted it, and passes resumed at 16:12:29 UTC on the 30-minute config (see [Failures](#the-host-stopped-completing-passes-during-an-acp-turn)). No verifier seat had bound on the runtime yet. When the stall fix ships and the installation runs it, the deadline returns to 2 hours as a new change in this log.

### Change 6: lead on the runtime

The lead merges, so it moves last, and only after both seat-environment fixes ship and the installation runs them: a runtime seat finds the installation release without its own cache (c-000376), and telar's tests pass inside a runtime seat's environment (c-000377). See [Failures](#a-fresh-runtime-seat-starts-with-an-empty-release-cache).

The installation config has no `lead` entry, so the lead takes the default `seating.runner`. Change 6 adds one. Re-derived from the host config after the upgrade to guild v0.57.3, it applies with `patch --dry-run --fuzz=0 -p1`:

```diff
--- a/installations/telar/telar.config.ts
+++ b/installations/telar/telar.config.ts
@@ -91,6 +91,7 @@
       builder: { mode: "turn", profiles: acpProfiles.builder },
       verifier: { mode: "turn", profiles: acpProfiles.verifier },
       reviewer: { mode: "turn", profiles: acpProfiles.reviewer },
+      lead: { mode: "turn", profiles: acpProfiles.lead },
     },
   },
 });
```

Steps:

1. Wait until both fixes are released, guild pins that telar, and the installation runs it (`telar status` shows the version). Both are released in telar 6.31.3 (17:27 UTC), with the stall fix; see [Engine fixes released in 6.31.3](#engine-fixes-released-in-6313).
2. Pre-move check, run right before applying: no lead case is open and no lead seat runs a turn. Until the stall fix runs on the installation, also apply only when no runtime turn of any role is in flight, or apply together with a host restart (see [Failures](#the-host-stopped-completing-passes-during-an-acp-turn)).

   ```sh
   for r in reviewer builder verifier lead; do echo "== $r"; telar cases --waiting-on $r --flat --wide; done
   ```

3. Apply the diff, then run `telar check`. If it does not pass, restore the file and record the output.
4. Read the first lead turn's `work-recorded` row (outcome, profile, session, usd) after it ends; that is the Part 6c proof.
5. If a lead turn fails, restore the lead to `guild/runner/bb/1` at once (remove the `lead` line), run `telar check`, and record the failure, so merges keep working.

### Engine fixes released in 6.31.3

telar 6.31.3, published at 17:27 UTC, holds every fix this cutover waited on after change 5:

- A runtime seat reads the installation release from the host's cache (#625), so a fresh seat's first `telar show` no longer refuses `INSTALLATION_RELEASE_UNCACHED`.
- Tests run the `telar` binary with a cleared environment and bind sockets outside `TMPDIR` (#626), so `just check` passes inside a runtime seat.
- A host pass never blocks on a running ACP turn (#627), the fix for both host stalls.

telar 6.31.1 already holds the fix that records a turn cancelled after its seat answered as `done` (#623), so Part 2's outcome check is repeated on the first reviewer turn after the upgrade.

### Intermediate upgrade: telar 6.31.2 and guild v0.57.3

At 17:29 UTC the conductor session stopped the host with no runtime turn in flight, so no turn was cut, and upgraded the installation from telar 6.30.0 and guild v0.57.1 to telar 6.31.2 and guild v0.57.3. Its checks right after the upgrade:

```text
CHECKED telar (3 scenarios, replay ok)
REPLAY_OK telar, 401 cases, 15936 entries
```

A later check by the chief of staff saw `telar --version` print `telar 6.31.2`, `telar check --json` return `ok: true` with 3 scenarios and no warnings, and `telar replay` count 15957 entries, because the trail had grown since the upgrade.

telar 6.31.2 holds the fix that records a turn cancelled after its seat answered as `done` (#623), but none of the three fixes released in 6.31.3. So the lead stays on the bb runner, the turn deadline stays at 30 minutes, and changes 6 and 7 stay pending until guild pins 6.31.3 and the conductor session upgrades again. That upgrade runs with no runtime turn in flight. The host re-executes on it, so changes 6 and 7 go in with it, each followed by `telar check`.

### Upgrade to telar 6.31.3 and guild v0.57.4

The conductor session stopped the host at 18:00:05 UTC and upgraded the installation from telar 6.31.2 and guild v0.57.3 to telar 6.31.3 and guild v0.57.4. One runtime turn, one second old, was in flight and was cut; the stop was meant to find none. Its checks:

```text
CHECKED telar (3 scenarios, replay ok)
REPLAY_OK telar, 405 cases, 16113 entries
```

The host is ok. The installation now runs every fix the lead move waited on, including the host-pass stall fix. A config reload with turns in flight is expected not to stall the host now; the first such reload is the check, and its pass times are recorded here (changes 6 and 7 did not provide one). Changes 6 and 7 are staged with the conductor session and were not applied with this upgrade; each follows with its own `telar check`.

### Change 7: the turn deadline back to 2 hours

With the stall fix running, change 3b's stopgap is undone. Derived from the host `accounts.ts`, it applies with `patch --dry-run --fuzz=0 -p1`. It carries two context lines on each side, so no line holding a home path is part of the patch. It is applied together with the upgrade:

```diff
--- a/accounts.ts
+++ b/accounts.ts
@@ -127,5 +127,5 @@
 const codexAcp = ["-y", "@agentclientprotocol/codex-acp@2.14.0"];
 /** Turn deadline: a whole reading or build must fit; the host tears down a stalled turn after its cancel grace. */
-const turnTimeoutMs = 1_800_000;
+const turnTimeoutMs = 7_200_000;
 const claudeConfigDir: Readonly<Record<string, Readonly<Record<string, string>>>> = {
   "claude-primary": {},
```

### Changes 6 and 7 applied

The conductor session applied both on telar 6.31.3 and guild v0.57.4.

Change 6 went in at 18:30:18 UTC with no runtime turn in flight, adding the `lead` line at line 94 of `installations/telar/telar.config.ts`:

```text
CHECKED telar (3 scenarios, replay ok)
```

The host stayed ok on 6.31.3.

Change 7 found no idle window in the nine minutes after change 6. At 18:55:15 UTC the conductor session stopped the host, which cut one runtime turn four seconds old, set `turnTimeoutMs = 7_200_000` at line 129 of `accounts.ts`, and restarted the host. The first pass after the restart ran at 18:55:17 UTC:

```text
CHECKED telar (3 scenarios, replay ok)
REPLAY_OK telar, 410 cases, 16401 entries
```

The chief of staff checked the host files afterwards: line 94 holds the `lead` entry and line 129 holds the 2-hour deadline. From 18:30:18 UTC the reviewer, builder, verifier and lead all run on `guild/runtime/acp/1`; the bb runner serves the chief of staff and the architect.

Neither change tested the stall fix. Change 6 reloaded with no turn in flight, and change 7 went in by a restart, not a live reload. A config reload with turns in flight on 6.31.3 was first observed with change 8 (see [Part 3](#part-3-profile-failover-and-a-clean-core)).

## Part 2: reviewer turn on the runtime

The first reviewer reading on the runtime is c-000367, the reviewer reading of c-000355. From `telar case c-000367` and `telar case c-000367 --story --all`:

```text
c-000367 reading reopen since 1m03 ago · opened 2m59 ago under c-000355
cost         $0.21
2026-12-12T15:06:41.548Z reviewer s-000349 answered break-reading
2026-12-12T15:06:41.548Z step reviewer-reopen: reading-reviewer → resolving-reopen
2026-12-12T15:06:41.548Z closed reopen
2026-12-12T15:06:44.764Z seat s-000349 closed
```

`telar case c-000367 --json` gives the cost as known, from one turn: `{"known":true,"usd":0.2147916,"reason":null,"turns":1,"unknownTurns":0,"sharedTurns":0}`.

The conductor session's host checks at 15:07 UTC:

- The turn ran on profile `sol` (`codex-acp` 2.14.0). The seat bound at 15:04, answered at 15:06 and closed at 15:06.
- The host log has `ACP stopReason: cancelled` at 15:06:44 UTC.
- Between turns, the seat's `seats/<seat>.json` and `seat-roots/<seat>` are gone. The only runtime adapter alive belongs to the second reviewer reading (c-000368), which was already running, with `activePgid` set and `launchUnresolved` null. The other ACP processes belong to the bb runner.

The cancel is by design. The answer closed the reading and ended its seat, and the host cancels the in-flight turn of a seat that ended (`crates/telar-cli/src/cli/lib/host.rs`: ended seats go through `turns.cancel`). `acpRuntime.outcome` records every stopReason other than `end_turn` (and the rate-limit stops) as `failed`, so this paid turn is probably recorded as `failed` with reason `ACP stopReason: cancelled`. No telar verb prints a turn's outcome, profile or session, so the host reads the `work-recorded` fact read-only:

```sh
sqlite3 -readonly -header -column ~/.local/share/telar/telar/trail.sqlite "
SELECT seq, case_id,
       json_extract(payload, '$.seat_id') AS seat, json_extract(payload, '$.outcome') AS outcome,
       json_extract(payload, '$.profile') AS profile, json_extract(payload, '$.session') AS session,
       json_extract(payload, '$.started_at') AS started, json_extract(payload, '$.ended_at') AS ended,
       json_extract(payload, '$.evidence') AS evidence
FROM facts WHERE kind = 'work-recorded' AND json_extract(payload, '$.seat_id') = 's-000349' ORDER BY seq;"
```

The host has no `sqlite3` CLI, so the conductor session ran the same query with Python's `sqlite3` module in read-only mode (`mode=ro`). It ran it for both reviewer seats:

| Reading | Outcome | Profile | Session | Started (UTC) | Ended (UTC) | usd | Readings scope |
| --- | --- | --- | --- | --- | --- | --- | --- |
| c-000367 | `failed` | `guild/runtime/acp/1@sol` | present | 15:04:54 | 15:06:43 | 0.2148 | `turn` |
| c-000368 | `failed` | `guild/runtime/acp/1@sol` | present | 15:05:52 | 15:14:44 | 0.1819 | `turn` |

Both readings completed and their verdicts landed, so change 2 stays. Each turn carries a profile, a session and a usd reading. The outcome is wrong: a turn the host cancels because its seat answered and ended is recorded as `failed`. The fix is ordered as c-000370: such a turn is recorded as `done`. Part 2's outcome check is repeated after that fix reaches the installation.

The fix shipped in telar 6.31.1, and the installation ran it from the 17:29 UTC upgrade to 6.31.2. The reviewer reading of Part 8 (c-000402) ran on `sol` and answered at 17:46 UTC. The conductor session read its `work-recorded` rows read-only on the host:

| Row (seq) | Outcome | usd |
| --- | --- | --- |
| 16023 | `done` | 0.077 |
| 16043 | `done` | 0.163 |

The host log has no `ACP stopReason: cancelled` after 17:28 UTC, and every one of the seven runtime `work-recorded` rows written since 17:29 UTC read `done` when the conductor session checked. A turn the host cancels after its seat answered is now recorded as `done`, so Part 2 holds.

## Part 3: profile failover and a clean core

telar-core names no adapter, account or guild runtime:

```sh
rg -n -i 'claude-agent-acp|codex-acp|claude-primary|claude-seedtag|claude-personal2|\bsol\b|guild/runtime' crates/telar-core/src; echo "exit=$?"
```

```text
exit=1
```

The check was repeated on `main` at 5d70fba9 with the same result.

Failover. By the architect's decision on this outcome, a real limited turn is used if one occurs. Otherwise a stub profile that answers `session/prompt` with a JSON-RPC 429 runs first on the reviewer for one turn, and is then removed.

The stub lives on the host at `~/.config/telar/stubs/acp-429-stub.mjs`, outside every repository:

```js
import { createInterface } from "node:readline";

const send = (msg) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...msg })}\n`);
const retryAfter = new Date(Date.now() + 30 * 60 * 1000).toISOString();

createInterface({ input: process.stdin }).on("line", (line) => {
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  if (req.id === undefined) return;
  switch (req.method) {
    case "initialize":
      return send({ id: req.id, result: { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "acp-429-stub", version: "1" } } });
    case "session/new":
    case "session/load":
      return send({ id: req.id, result: { sessionId: req.params?.sessionId ?? "stub-429" } });
    case "session/prompt":
      return send({ id: req.id, error: { code: 429, message: "stub rate limit (Part 3)", data: { retryAfter } } });
    default:
      return send({ id: req.id, error: { code: -32601, message: `stub: ${req.method} not supported` } });
  }
});
```

Fed `initialize`, `session/new`, a `session/cancel` notification and `session/prompt` on stdin, it answers:

```text
{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"acp-429-stub","version":"1"}}}
{"jsonrpc":"2.0","id":2,"result":{"sessionId":"stub-429"}}
{"jsonrpc":"2.0","id":3,"error":{"code":429,"message":"stub rate limit (Part 3)","data":{"retryAfter":"2026-12-12T19:27:13.620Z"}}}
```

The host classifies a structured JSON-RPC 429 as `limited` and starts the turn on the next profile when it collects the limited turn ([Runners](../reference/runners.md#runtime-plugins); `acp_structured_429_rpc_error_fails_over_to_second_profile` in `crates/telar-cli/tests/suite/acp_runtime.rs`). guild refuses two profiles with the same account on one role (`Repeated account`), so the stub takes the `sol` slot for that turn instead of being added beside it, and the next profile is `claude-primary`.

### Change 8: the stub first on the reviewer

`args` holds the absolute path of the stub (shown as `~` here), because env and argument values do not expand `~`. It applies with `patch --dry-run --fuzz=0 -p1`:

```diff
--- a/accounts.ts
+++ b/accounts.ts
@@ -160,7 +160,12 @@
   cfg: { executable: "npx", args: codexAcp, model: "gpt-6.2-sol", pricing: solPricing, timeoutMs: turnTimeoutMs },
 };
+/** Part 3 stub (telar#544): answers session/prompt with a JSON-RPC 429 for one reviewer turn, then removed. */
+const solStubProfile = {
+  ...solProfile,
+  cfg: { ...solProfile.cfg, executable: "node", args: ["~/.config/telar/stubs/acp-429-stub.mjs"] },
+};
 
 export const acpProfiles = {
-  reviewer: [solProfile, claudeProfile("claude-primary", "sonnet"), claudeProfile("claude-seedtag", "sonnet")],
+  reviewer: [solStubProfile, claudeProfile("claude-primary", "sonnet"), claudeProfile("claude-seedtag", "sonnet")],
   builder: [claudeProfile("claude-primary", "opus"), claudeProfile("claude-seedtag", "opus")],
   verifier: [claudeProfile("claude-primary", "sonnet"), claudeProfile("claude-seedtag", "sonnet")],
```

Steps:

1. Check the trail for a real limited turn first: a `work-recorded` row with outcome `limited` since 15:04 UTC. If one exists, record it with the next profile's turn and skip this change.
2. Put the stub on the host, apply the diff, and run `telar check`.
3. On the next reviewer reading, record from `telar case <reading> --story --all` and the `work-recorded` rows: a `limited` turn on `guild/runtime/acp/1@sol`, then a turn on `guild/runtime/acp/1@claude-primary` collected in the same pass, with outcome, session and usd.
4. Revert with change 9, the reverse of this diff, and run `telar check`. Then delete the stub file.
5. If this reload runs while turns are in flight, record the host's pass times around it: that is the live check of the stall fix.

The conductor session ran these steps:

1. No real limited turn occurred on the runtime since 15:04 UTC, so the stub was needed.
2. Change 8 went in at 19:26:05 UTC while a builder turn was in flight. The host kept completing passes every 1 to 3 seconds through the reload. This is the first live reload with a turn in flight on telar 6.31.3, and the host did not stall.
3. One reviewer seat, s-000395, on the reading c-000417, ran two turns:

   | Row (seq) | Profile | Outcome | UTC | usd |
   | --- | --- | --- | --- | --- |
   | 16664 | `guild/runtime/acp/1@sol` (the stub) | `limited`, by the stub's synthetic 429 | 19:43:44.862 to 19:43:44.969 | none recorded |
   | 16676 | `guild/runtime/acp/1@claude-primary` | `done`, reading answered `ready` | 19:43:48 to 19:44:32 | 0.29 |

   The stub reports no usage, so the limited row carries no usd reading; that is absent, not zero. The next profile's turn started about 3 seconds after the limited turn ended, within the pass cadence above.
4. Change 9, the reverse of change 8, went in at 19:44:43 UTC. The conductor session checked `accounts.ts` against its checksum from before change 8, and `telar check` passed (`CHECKED`). The first pass after it ran at 19:44:49 UTC, and the stub file was deleted.

The chief of staff checked the checksum, that the stub is gone, `telar check`, and that the reading has one reviewer seat with two turns.

**Same pass.** The host writes one row per pass to `~/.local/state/telar/telar/host-passes.sqlite`: the pass's end time (`at_ms`), its duration, the processes it spawned, and the trail head it reached (`run_loaded_pass_with_clock` in `crates/telar-cli/src/cli/lib/host.rs`). Launching an ACP turn counts as a spawn (`launch_runtime_turn` in `crates/telar-cli/src/cli/lib/turn_pass.rs`). This is host state, not the trail. Read read-only:

```sh
python3 -c "
import sqlite3, datetime as d
c = sqlite3.connect('file:' + __import__('os').path.expanduser('~/.local/state/telar/telar/host-passes.sqlite') + '?mode=ro', uri=True)
t = int(d.datetime(2026, 12, 12, 19, 43, 30, tzinfo=d.timezone.utc).timestamp() * 1000)
for seq, end, dur, _, spawns, head in c.execute('select * from host_passes where at_ms between ? and ? order by seq', (t, t + 30000)):
    e = d.datetime.fromtimestamp(end / 1000, d.timezone.utc); s = e - d.timedelta(milliseconds=dur)
    print(seq, s.strftime('%H:%M:%S.%f')[:-3], e.strftime('%H:%M:%S.%f')[:-3], f'spawns={spawns}', f'head={head}')
"
```

```text
6348 19:43:30.709 19:43:30.747 spawns=0 head=16627
6349 19:43:33.758 19:43:33.787 spawns=0 head=16627
6350 19:43:36.799 19:43:44.864 spawns=3 head=16660
6351 19:43:47.894 19:43:50.569 spawns=2 head=16664
6352 19:43:53.590 19:43:56.281 spawns=1 head=16664
```

Pass 6350 launched the stub turn at its end, at 19:43:44.862. The turn ran off the pass and ended at 19:43:44.969, after pass 6350 had finished at 19:43:44.864 with the trail head at 16660. The next pass, 6351, ran from 19:43:47.894 to 19:43:50.569. It moved the head from 16660 to 16664, so it wrote the `limited` row 16664. The `claude-primary` turn (row 16676) started at 19:43:48, inside that same pass, which spawned two processes. The pass that collected the limited turn launched the next profile.

**Sessions.** The conductor session read the `session` field of both rows read-only on the host and exported them to `~/.local/state/telar/telar/acp-cutover/part3-sessions.txt`:

```text
16664 limited sol session=stub-429 work=stub-429:turn-1
16676 done claude-primary session=eb7650df-5ad0-46da-b102-3f0dd9fcf6cd work=eb7650df-5ad0-46da-b102-3f0dd9fcf6cd:turn-2
```

Each turn carries its own profile's session: `stub-429` is the session the stub opens on `session/new`, and the `claude-primary` turn opened a fresh session rather than loading the stub's ([Runners](../reference/runners.md#runtime-plugins): a profile never loads another profile's session).

**usd on the limited row.** The invariant asks every recorded ACP turn for a usd reading. `acpRuntime` prices a turn from the usage the adapter reports, and it keeps that reading on a `limited` turn whenever the JSON-RPC error carries usage in its `data` ([Runners](../reference/runners.md#runtime-plugins), Pricing). The stub's 429 carries only `retryAfter`, so row 16664 has no usage and no usd. That is absent, not zero, and it comes from the stub: no model ran in that turn. A real provider limit that reports usage keeps its usd.

A limited turn on the runtime fails over to the next profile in the same host pass and on the same seat, so Part 3 holds. The limit came from the labelled stub, not from a real provider.

## Part 4: seat roots swept

The Part 2 host checks at 15:07 UTC already showed one ended reviewer seat's `seats/<seat>.json` and `seat-roots/<seat>` gone. The proof has two halves on the running installation:

1. After a runtime seat ends, `ls ~/.local/state/telar/telar/seat-roots/` no longer lists it, and its worktree under `roots/workspaces/<seat>` is gone.
2. Around a host restart, `ls ~/.local/state/telar/telar/seat-roots/` before the stop and after the first pass shows that every root left is a seat that is still open.

First half, from the conductor session at 19:00:58 UTC. The reviewer seat of the Part 8 reading (c-000402), s-000382, closed at 17:46:33 UTC (`telar case c-000402 --story --all`). Afterwards:

```sh
ls -1 ~/.local/state/telar/telar/seat-roots/
ls -ld ~/.local/state/telar/telar/{seat-roots,roots/workspaces}/s-000382
```

The listing held only the three seats still open: s-000354, s-000384 and s-000387. Both `ls -ld` paths returned `No such file or directory`. An ended runtime seat leaves no seat root and no worktree.

Second half, from the conductor session's log on the host (`~/.local/state/telar/telar/acp-cutover/part4-restart.log`), which the chief of staff checked:

```text
## before stop 19:46:28Z
in flight: s-000354:12s
s-000354
s-000387
s-000391
s-000392
s-000394
host stopped 19:46:28Z
## after first fresh pass 19:46:31Z
s-000354
s-000387
s-000391
s-000392
## open seats per root
s-000354 seatfile={"lastState":"working","activePgid":4059017} cases=["c-000312"]
s-000387 seatfile={"lastState":"idle","activePgid":null} cases=null
s-000391 seatfile={"lastState":"idle","activePgid":null} cases=null
s-000392 seatfile={"lastState":"idle","activePgid":null} cases=null
telar · host ok · 6.31.3 · guild v0.57.4 · 0s ago
```

The stop cut this builder's turn 12 seconds in. The fifth seat, s-000394, a verifier seat (c-000416), closed at 19:46:29.528 UTC, after the host stopped and before the first fresh pass. After that pass its root was gone, and the chief of staff confirmed its seat file and worktree are absent too. Each of the four roots left belongs to an open seat with a seat file: the builder was working again under a new process group, and the other three were idle with `activePgid` null. After a host restart, only open seats keep roots, so Part 4 holds.

## Part 5: an asked turn

The builder of this outcome runs on the runtime, so it gave the proof itself:

1. The chief of staff sends the builder on this case a word through `telar send`, asking it to run `telar ask` with a stated question.
2. The builder runs `telar ask '<question>'` in its turn.
3. The conductor session records that turn's `work-recorded` row (outcome `asked`, usage, usd) and the question in the User's inbox.

The chief of staff's word asking for it reached this seat at 19:01 UTC. In that turn the builder ran:

```sh
telar ask 'For Part 3, was there a real limited ACP turn followed by failover since 15:04 UTC?'
```

```text
ASK_RECORDED s-000354 f-016473
```

The host woke this seat again at 19:02 UTC with its build debt and no unread message. Its read of the chief of staff's word, recorded just before the ask, changed the seat's work digest, which may be why.

The conductor session read the asked turn's row: seq 16474, outcome `asked`, 19:01:35 UTC, usd 0.20.

Nobody captured the inbox while that first question was in it, and it was gone before anyone looked (see [Failures](#an-unanswered-question-leaves-the-inbox-when-the-seats-next-turn-ends)). So the conductor session started a watcher that samples `telar status --json` every five seconds and logs `instances[].inbox` whenever it changes, and the chief of staff asked the builder for one more question. At 20:10:17 UTC the builder ran:

```sh
telar ask 'Can you see this Part 5 cutover question in the Telar inbox?'
```

```text
ASK_RECORDED s-000354 f-016753
```

The watcher's log (`~/.local/state/telar/telar/acp-cutover/inbox-watch.log`), in full:

```text
2026-12-12T20:09:21Z []
2026-12-12T20:10:21Z [{"id":"f-016753","seat":"s-000354","role":"builder","cases":["c-000312"],"question":"Can you see this Part 5 cutover question in the Telar inbox?","askedAtMs":1797106217431}]
2026-12-12T20:10:48Z []
```

The conductor session read the `work-recorded` rows around this question:

| Row (seq) | Turn (UTC) | Outcome | usd |
| --- | --- | --- | --- |
| 16754 | the turn that asked at 20:10:17 | `asked` | 0.16 |
| 16755 | 20:10:30 to 20:10:41, the next turn | `done` | 0.08 |

The watched run proves Part 5 by itself: the turn that ran `telar ask` is recorded `asked` with usd, and its question was in the User's inbox four seconds later, with its seat, role and case. The first run's row (seq 16474, usd 0.20) belongs to the earlier question and is kept apart. Part 5 holds.

## Part 6a: builder

The builder seat rebound on the runtime, s-000354, bound to this outcome at 15:35 UTC and continued it from this PR's branch: it read the ten words the old seat left unread, rebased this branch on `main` and pushed this section. Its profile is `claude-primary` (`claude-agent-acp`, `CLAUDE_CODE_ENTRYPOINT=sdk-ts` in the seat's environment).

Its first telar verb was refused, because the seat's release cache was empty:

```sh
TELAR_SEAT=telar/s-000354 telar show
```

```text
error: INSTALLATION_RELEASE_UNCACHED: github:aitoroses/telar-guild@v0.57.1 (installation.mjs) is not in the local cache; run telar check or telar update directly first (INSTALLATION_ERROR)
  try: Check the installation and run telar check.
```

The seat followed the refusal's fix. It ran `telar check` from the config directory without `TELAR_SEAT`, which downloaded the release into the seat's own cache, and every verb worked after that:

```text
CHECKED telar (3 scenarios, replay ok, cases 0b06328357d4cdddad8e6261e914651057a16cc2ae75fcc92f50f6e6f7649fac)
```

See [A fresh runtime seat starts with an empty release cache](#a-fresh-runtime-seat-starts-with-an-empty-release-cache) for the cause.

After the turn ended, the conductor session read its `work-recorded` row read-only on the host:

| Outcome | Profile | Session | Started (UTC) | Ended (UTC) | usd | Tokens | Readings scope |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `done` | `guild/runtime/acp/1@claude-primary` | present | 15:35:15 | 15:44:21 | 2.092 | input 1,650, output 25,742, cache read 4,758,858, cache write 125,803 | `turn` |

The rebound builder seat continued this outcome on the runtime, and its turn carries outcome, profile, session and usd. Part 6a holds.

## Part 6b: verifier

The first verifier turn on the runtime was a reading of Part 8 (c-000390), which answered `ready`. After the turn ended, the conductor session read its `work-recorded` row read-only on the host:

| Outcome | Profile | Session | Started (UTC) | Ended (UTC) | usd | Tokens | Readings scope |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `done` | `guild/runtime/acp/1@claude-primary` | present | 16:30:03 | 16:32:12 | 0.2094 | input 1,401, output 3,081, cache read 402,284, cache write 55,905 | `turn` |

The verifier turn carries outcome, profile, session and usd, and the host stayed ok, so change 5 stays. Part 6b holds.

## Part 6c: lead

After change 6, the lead seat on the runtime is s-000387. The conductor session read its first five `work-recorded` rows read-only on the host:

| Turn | Outcome | Profile | usd |
| --- | --- | --- | --- |
| 1 (seq 16312, 18:30:34 to 18:31:19 UTC) | `done` | `guild/runtime/acp/1@claude-primary` | 0.41 |
| 2 | `done` | `guild/runtime/acp/1@claude-primary` | 0.20 |
| 3 | `done` | `guild/runtime/acp/1@claude-primary` | 0.19 |
| 4 | `done` | `guild/runtime/acp/1@claude-primary` | 0.29 |
| 5 | `done` | `guild/runtime/acp/1@claude-primary` | 0.19 |

All five turns carry the same session. Between turns, the seat's `seats/<seat>.json` had `activePgid` and `launchUnresolved` null and `lastState` idle, and no adapter process ran.

The chief of staff checked the lead's answers on the trail with `telar case <case> --story --all`: the same lead seat answered on c-000406 at 18:31:12 UTC, and authorized `go` on c-000414 at 19:13:47 UTC. The lead answers on the runtime, and its turns carry outcome, profile, session and usd. Part 6c holds.

## Part 9 P4: every automated role on the runtime (2026-12-13)

Versions: telar 6.35.1 to 6.35.4 and guild v0.58.0 to v0.58.3. This part records the operator cutover that c-000455 D4 and D5 make the gate for removing the bb runner (outcome c-000464). The host operator changes the live installation; seats only read it. Each step lists its UTC time, versions, command, observed output, trail sequence and verdict. Sessions are named by alias: L1 is the lead seat's session.

### Step 0: baseline (03:12 UTC)

Before the window, `telar -i telar status --json` and `telar -i telar replay` from a seat with `TELAR_SEAT` unset:

```text
{"name":"telar","host":"ok","telarVersion":"6.33.0","installName":"guild","installVersion":"v0.57.8"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 507 cases, 19293 entries
```

The guild spec on the trail (`0b06328357d4`) declares twelve roles. Their effective seating from the host's `telar.config.ts`:

| Role | Seating | Runs on | Seated since the 12-12 spec adoption |
| --- | --- | --- | --- |
| user | `manual: true` | the User | no |
| builder, verifier, reviewer, lead | `mode: "turn"`, `profiles` | `guild/runtime/acp/1` | yes |
| architect | default `seating.runner` | `guild/runner/bb/1`, routed to `astra` | yes |
| chief-of-staff | default `seating.runner` | `guild/runner/bb/1`, routed to `astra` | yes, one seat for the whole installation |
| area, area-architect, topic | default `seating.runner` | `guild/runner/bb/1` | never seated on this installation |
| gardener, retro | none | guild refuses a host seat (see [Step 4](#step-4-the-dormant-roles)) | never seated on this installation |

The `seat-bound` counts per role come from a read-only query on the trail. `astra` is a `codex` account with no ACP profile and no price table.

### Step 1: telar 6.35.1 and guild v0.58.0 (03:23 UTC)

The operator stopped the host at 03:23:00 UTC, upgraded telar from 6.33.0 to 6.35.1, changed the guild import from v0.57.8 to v0.58.0 and updated the lock, and started the host again. The operator's report:

```text
UPGRADED 6.33.0 -> 6.35.1; guild v0.57.8 -> v0.58.0
CHECKED telar (3 scenarios, replay ok)
host ok 6.35.1 guild v0.58.0
REPLAY_OK 510 cases, 19377 entries
```

The host's pass log (`host-passes.sqlite`, read-only) brackets the stop:

| Pass | UTC | Runner spawns | Trail head |
| --- | --- | --- | --- |
| 12538, the last on 6.33.0 | 03:22:55.690 | 1 | 19376 |
| 12539, the first on 6.35.1 | 03:23:08.740 | 2 | 19377 |

The trail has no `spec-adopted` or `rules-adopted` entry at the upgrade. Its spec hash is still `0b06328357d4`, which was adopted at seq 15936 on 2026-12-12, so v0.58.0 changes no protocol and no roster. A check from a seat after the restart agreed:

```text
{"telarVersion":"6.35.1","installName":"guild","installVersion":"v0.58.0","host":"ok"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 511 cases, 19424 entries
```

The stop cut one lead turn. Pass 12538 started it on session L1 one second before the stop. In L1's native transcript, the prompt arrives at 03:22:56.881 UTC and the turn's one model call returns at 03:22:59.740 UTC with a tool call. After the restart, at 03:23:09.495 UTC, the adapter wrote that tool call's result as `Tool call interrupted: the session ended before this call's result was recorded`. The trail has no `work-recorded` row for the cut turn. The next lead turn picked up the same debts on the same session:

| Row (seq) | Work | Started (UTC) | Ended (UTC) | Outcome | Profile | Cases | usd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 19307 | L1 turn 41 | 03:13:25.692 | 03:13:49.698 | `done` | `guild/runtime/acp/1@claude-primary` | c-000464 | 0.3015 |
| none | cut turn | 03:22:56 | 03:23:00 | not recorded | | | |
| 19393 | L1 turn 42 | 03:23:08.475 | 03:24:37.555 | `done` | `guild/runtime/acp/1@claude-primary` | c-000464, c-000492 | 0.6702 |

Turn 42 is the first turn after the upgrade. It ran on the same session as turn 41, and its first `telar show` listed the lead debt that was still open on c-000455. The cut turn's single model call used 2 input, 2,594 cache-write, 218,840 cache-read and 327 output tokens. At the configured `claude-opus-5-5` rates (4, 5, 0.2 and 20 USD per million tokens) that is 0.0633 USD, and no row records it. See [A turn cut by a host stop is not recorded](#a-turn-cut-by-a-host-stop-is-not-recorded).

Verdict: the installation runs telar 6.35.1 and guild v0.58.0, replay is clean, and the lead's debts survived the stop. The cut turn is open as a failure.

### Steps 2 and 3: architect, then chief-of-staff

The builder drafted each step as a patch against the host's config directory. Each patch is checked by `telar check` on a copy of the host files whose config, state and data homes are scratch directories, so nothing registers against the live installation. Step 2 adds an `architect` list to `acpProfiles` in `accounts.ts` and exports `claudeProfile`. Step 3 seats the chief of staff in `installations/telar/telar.config.ts`:

```ts
surfaces: { "guild/surface/bb/1": {} },
"chief-of-staff": {
  mode: "live",
  surface: "guild/surface/bb/1",
  profiles: [chiefProfile("claude-primary"), chiefProfile("claude-seedtag")],
},
```

`chiefProfile` is the account's `opus` profile with `resumeCmd: ["claude", "--resume", "{session}"]`, plus a `transcriptDir`. The chief's seat is bound to the whole installation (`binding.kind` `all`), so its turns and `telar attach` run in the roots home. The `transcriptDir` is that account's Claude project directory for the roots home. `resumeCmd` inherits the profile's `env`, so the seedtag profile resumes with its own `CLAUDE_CONFIG_DIR`.

Each step has two routing variants:

| Variant | Architect | Chief of staff | `telar check` |
| --- | --- | --- | --- |
| opus first | `claude-primary` then `claude-seedtag`, both `opus` | the same | `CHECKED telar (3 scenarios, replay ok)` |
| astra first | `astra`, then the two `opus` profiles | the same | refused with `CONFIG_TYPES` until the provider's three published astra rates are filled in; with placeholder rates, `CHECKED` |

The astra-first chief cannot pass D3. `codex-acp` writes a session's transcript as `sessions/<yyyy>/<mm>/<dd>/rollout-<time>-<session>.jsonl`, and `acpRuntime` reads `<transcriptDir>/<session>.jsonl`, so an attach on an astra session has no transcript to price. The chief needs a Claude profile for the attach proof.

The chief of staff later posted the published `gpt-6.3-astra` Standard rates: 8, 40, 0.40 and 10 USD per million tokens for input, output, cache reads and 30-minute cache writes. A request over 272,000 input tokens costs 16, 60, 0.80 and 20 for the whole request, and Fast doubles Standard. A profile holds one flat table, so an astra profile could price only Standard requests under the threshold. The operator applied the opus-first variants. Astra-first stays deferred as a known gap: a codex session cannot price an attach.

The operator applied step 2a at 03:29:51 UTC and step 3a at 03:30:29 UTC. Both passed `telar check`, and the host stayed ok on telar 6.35.1 and guild v0.58.0. The trail:

| Seq | UTC | Fact |
| --- | --- | --- |
| 19443 | 03:29:54.053 | `rules-adopted` `11bebda2` |
| 19444-19447 | 03:29:54.053 | architect seats s-000003 (project telar) and s-000018 (project telar-guild) closed, each last bound to `runner: "bb"`, `astra` |
| 19448 | 03:30:31.244 | `rules-adopted` `c8f4a278` |
| 19449-19450 | 03:30:31.244 | chief-of-staff seat s-000001 closed, last bound to `runner: "bb"`, `astra` |
| 19451 | 03:30:37.591 | chief-of-staff seat s-000475 bound, `binding.kind` `all` |
| 19491 | 03:31:18.106 | s-000475 holder: `guild/runtime/acp/1`, `claude-primary`, `claude-opus-5-5`, session C1 |

Neither move cut work. The last bb turn of the old chief seat ended at 03:28:43 UTC, before step 3a, and the last architect turn ended at 03:12:01 UTC. The first architect seat after step 2a was bound at 03:45:16 UTC.

The new chief seat's first three prompts ran on one adapter:

| Row (seq) | Work | Started (UTC) | Ended (UTC) | Outcome | Profile | Cases | usd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 19492 | C1 turn 1 | 03:30:37.729 | 03:31:15.691 | `done` | `guild/runtime/acp/1@claude-primary` | c-000001, c-000045, c-000464 | 0.4137 |
| 19501 | C1 turn 2 | 03:31:21.427 | 03:31:28.376 | `done` | `guild/runtime/acp/1@claude-primary` | c-000464 | 0.0520 |
| 19508 | C1 turn 3 | 03:31:49.266 | 03:31:55.628 | `done` | `guild/runtime/acp/1@claude-primary` | c-000464 | 0.0503 |

The host's seat file at 03:33:53 UTC read `{"completedTurns":3,"lastState":"idle","activePgid":3437823}` with session C1. `kill -0 -- -3437823` succeeded, and `ps` listed that group's `claude-agent-acp` and `claude` processes, all started at 03:30:37 UTC. The prompts do not overlap: each starts after the previous one ended. Between prompts, one adapter process group stays open with its `activePgid`, and C1 is the session `transcriptDir` names. The transcript is in the Claude project directory for the roots home.

The first architect duties on the runtime:

| Row (seq) | Seat, binding | Work | Started (UTC) | Ended (UTC) | Outcome | Profile | Answer | usd |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 19607 | s-000476, case c-000512 | A1 turn 1 | 03:45:19.186 | 03:51:48.296 | `done` | `guild/runtime/acp/1@claude-primary` | `Ready` on the architect reading c-000512 at 03:51:45.976 (seq 19600) | 1.2447 |
| 19750 | s-000479, project telar | A2 turn 1 | 03:57:55.763 | 03:59:45.055 | `done` | `guild/runtime/acp/1@claude-primary` | `Design` on c-000517 at 03:59:36.819 (seq 19731), the host `--all` stop fix | 0.8329 |

Each answer is recorded inside its turn's window, and each seat's holder names `claude-opus-5-5` with the turn's session. The architect's design turn on the runtime is proven.

The project seat's session A2 then took two more designs:

| Row (seq) | Work | Started (UTC) | Ended (UTC) | Outcome | Answer | usd |
| --- | --- | --- | --- | --- | --- | --- |
| 19964 | A2 turn 2 | 04:16:09 | 04:20:05 | `done` | `Design` on c-000493 at 04:19:49.870 (seq 19947) | 1.6163 |
| 19981 | A2 turn 3 | 04:20:12 | 04:22:48 | `done` | `Design` on c-000521 at 04:22:40.335 (seq 19965) | 1.3539 |

Later architect duties continue on the same recorded session.

### Step 4: the dormant roles

D1 moves every uncovered automated role. The step-4 patch seats `area`, `area-architect` and `topic` on the two `opus` profiles in turn mode and removes `runner: "guild/runner/bb/1"` from `seating`. It applies after step 3, and `telar check` passes. `gardener` and `retro` stay out. Guild refuses both in `seating.roles`:

```text
error: seating.roles.retro: Investigation requires isolation from credentials, network and host workspaces. (Remove the role from machine.roles and seating.roles, or use a manual seat.)
seating.roles.gardener: Investigation requires isolation from credentials, network and host workspaces. (Remove the role from machine.roles and seating.roles, or use a manual seat.) (CHECK_FAILED)
```

Neither role has been seated on this installation, and its retro and garden settings are not configured.

The operator applied step 4a at 03:31:09 UTC. Its output was `CHECKED`, the host was ok, and `seating` had no `runner` line. The trail adopted it at 03:31:11.414 UTC as `spec-adopted` (seq 19486), with roster `217d2433` and the cases hash unchanged. No area, area-architect or topic seat has been bound since then.

To give these roles a genuine duty, the chief of staff asked the User, and the operator answered for the User: one daily status ritual for the telar area, kept short and closable at any time. The chief of staff opened it at 06:31:16 UTC as ritual topic c-000544, under the area case c-000001. `telar case` on both shows that every debt they offer is owed by `chief-of-staff`: `talking-answer` on the topic, and `area-answer` for `open-topic` and `begin-close` on the area. guild v0.58.3 explains why:

- **area:** the area protocol gives `area-answer` to the `area` role only when the configuration has more than one area. This installation has one, `telar`.
- **area-architect:** no protocol step names the role.
- **topic:** every `talking-answer` and `waiting-on-you-answer` in the conversation protocol is owed by the chief of staff, and guild's own scenario refuses a `topic` seat's `talking-answer` with `WRONG_ROLE`.

On this installation, the chief of staff does the work of all three roles on its runtime seat, so none of them can be seated by a genuine duty. The lead recorded the decision on the Part 9 design case c-000455 (06:33:44 UTC): "area, area-architect and topic have no reachable duty on this single-area installation, so they are recorded as configured on ACP with no duty, and P4 no longer needs a priced duty from them. Their work runs on the chief of staff seat, whose priced ACP duties are proven. Adding a second area reopens the question: the first area-role duty must then be proven before it is relied on."

### Every automated role on the runtime: work since the upgrade

Each `work-recorded` row after seq 19377 (the first pass on telar 6.35.1, 03:23:08 UTC) up to seq 19988 (04:32 UTC), grouped by the role that bound its seat:

| Role | Rows | `done` | Other outcomes | Profiles | Rows without session or usd | usd |
| --- | --- | --- | --- | --- | --- | --- |
| architect | 4 | 4 | | `guild/runtime/acp/1@claude-primary` | 0 | 5.0478 |
| builder | 11 | 10 | 1 `asked` (the D3 question) | `guild/runtime/acp/1@claude-primary` | 0 | 17.2536 |
| chief-of-staff | 13 | 11 | 2 bb-runner rows of the old seat s-000001, before step 3a | `guild/runtime/acp/1@claude-primary` | 2 (those bb rows) | 3.1188 |
| lead | 15 | 15 | | `guild/runtime/acp/1@claude-primary` | 0 | 5.8485 |
| reviewer | 3 | 3 | | `guild/runtime/acp/1@sol` | 0 | 0.4244 |
| verifier | 1 | 1 | | `guild/runtime/acp/1@claude-primary` | 0 | 0.1724 |

After step 3a, every row names a runtime profile, a session and a numeric usd. The reviewer, builder, verifier and lead are rechecked on the bridge with real duties. The chief's 11 `done` rows include the attach. No area, area-architect or topic seat has been bound.

### Step 3, first attempt: the host does not stop in order (03:53 UTC)

Before the stop, the operator set a drop-in with `KillMode=mixed` on the host unit, so that a stop signals only the host process. `systemctl --user show telar-host -p KillMode` printed `KillMode=mixed`. At 03:53:52 UTC no seat was working and the chief was idle with `activePgid` 3437823. Its last prompt, C1 turn 5, had ended `done` at 03:53:26 UTC. The operator ran `systemctl --user stop telar-host`:

```text
ExecMainCode=2 ExecMainStatus=15
telar-host.service: Killing process 3437823 (npm exec @agent) with signal SIGKILL.
telar-host.service: Killing process 3437891 (claude) with signal SIGKILL.
Stopped telar-host.service - telar host (all registered instances).
```

The unit runs `telar host --all`. SIGTERM killed it (`ExecMainStatus=15`, exit by signal) instead of making it park the chief's adapter and exit `0`. Because the host was gone, `KillMode=mixed` then SIGKILLed the adapter group, 7 ms later by the journal. The seat file kept `activePgid` 3437823. `host.lock` was free.

After `systemctl --user start telar-host`, the new host found the group gone, cleared the marker and reopened the chief on a new adapter group, 3659596, started at 03:53:54 UTC. The session was the same, C1. The host was ok on telar 6.35.1 and guild v0.58.0, and replay printed `REPLAY_OK` with 515 cases. No turn was in flight, so no work was cut. This is not the orderly restart that D2 requires. See [`telar host --all` dies on SIGTERM](#telar-host---all-dies-on-sigterm).

The lead kept the chief on the runtime, because it recovered on the same session with no lost work, and recorded that decision on c-000455. Until a telar release fixed the stop, the operator did not stop or restart the host, and steps 3 and 5 waited. Step 6 needs no restart, so it ran first.

### Upgrade to telar 6.35.3 and guild v0.58.2 (05:32 UTC)

telar 6.35.3 (#648) makes `telar host --all` stop in order on SIGTERM. It also carries 6.35.2's legacy recovery (#642). guild v0.58.2 pins it. The operator upgraded at 05:32:39 UTC:

```text
CHECKED telar
host ok 6.35.3 v0.58.2
REPLAY_OK 528 cases
```

The trail has no `spec-adopted` or `rules-adopted` entry after the step-4a adoption, so v0.58.2 changes no protocol and no roster. The `KillMode=mixed` drop-in stays.

### Step 3, rerun: an orderly restart (05:33 UTC)

At 05:33:22 UTC every seat was idle and the chief was parked on adapter group 213373 with session C1. The operator ran `systemctl --user stop telar-host` and the checks from the steps file (`p4-step3-rerun.log`):

```text
ExecMainCode=1
ExecMainStatus=0
ActiveState=inactive
kill: (-213373) - No such process
kill-0 exit 1
{"lastState":"idle","activePgid":null,"completedTurns":17,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
host.lock free
```

The host exited `0` after parking the chief's adapter. The group was gone and the seat file had cleared `activePgid` before the host was replaced. After `systemctl --user start telar-host`, the host reopened the chief on a new group, 213981, started at 05:33:22 UTC, on session C1. Its first pass was pass 14661 at 05:33:22.969 UTC, which spawned one process: the chief's adapter. The previous pass ran at 05:33:21.138 UTC.

```text
{"lastState":"idle","activePgid":213981,"completedTurns":17,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
{"host":"ok","telarVersion":"6.35.3","installVersion":"v0.58.2"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 528 cases, 20410 entries
```

The step-5 stop at 05:34:18 UTC repeated this orderly restart with the same results: exit `0`, group 213981 gone, `activePgid` null, session C1 kept and `host.lock` free. The chief's next prompt after both restarts is C1 turn 18 (below). It continued the same conversation and was priced. D2's orderly restart holds on 6.35.3.

### Step 5: bb unavailable to the host (05:34 UTC)

The operator restarted the host in order with a `p4-nobb.conf` drop-in, whose run script puts a shadow `bb` first on `PATH` and sets no `BB_` variables. The host is the only process affected; the User's terminals keep bb. Checked against the running host (`p4-step5.log`), its main pid is 214610:

```text
window start 2026-12-13T05:34:19Z
~/.local/state/telar/telar/acp-cutover/nobb/bin/bb
bb unavailable to the telar host (P4 window)
bb exit 69
0
{"host":"ok","telarVersion":"6.35.3","installVersion":"v0.58.2"}
```

The window ran from 05:34:19 UTC to the operator's close at 05:45:33 UTC, trail seqs 20411 to 20491:

| Check | Result |
| --- | --- |
| Host passes | 218, the longest 2,044 ms, with 12 spawns, all ACP adapters |
| `seat-bound` with `runner: "bb"` | 0 |
| `host.log` | one line, a stuck notice for this builder seat; no bb lines (the operator's count: `0`) |
| Host children at close | `no bb children` |
| Priced runtime work | 9 `done` rows: architect 1 (1.2458 USD), builder 2 (2.7936), chief of staff 3 (0.3742), lead 3 (0.7632), all `guild/runtime/acp/1@claude-primary` with numeric usd |

The first of these, C1 turn 18 (seq 20420), started at 05:34:25.909 UTC, was recorded at 05:34:53.500 UTC and cost 0.1765 USD. At 05:45:33 UTC the operator removed `p4-nobb.conf` and ran `systemctl --user daemon-reload`. `ExecStart` is back on the normal run script (`p4-step5-close.log`).

The operator restarted the host in order at 06:19:17 UTC to give it bb again. The chief was idle on group 214614 with session C1 (`p4-step5-close.log`):

```text
ExecMainCode=1
ExecMainStatus=0
ActiveState=inactive
kill: (-214614) - No such process
kill-0 exit 1
{"lastState":"idle","activePgid":null,"completedTurns":27,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
host.lock free
{"lastState":"idle","activePgid":1228628,"completedTurns":27,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
~/.local/bin/bb
0.52.0
bb exit 0
{"host":"ok","telarVersion":"6.35.3","installVersion":"v0.58.2"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 538 cases, 20906 entries
```

The host started again at 06:19:18 UTC. Its `PATH` resolves the normal `bb` again, and the chief reopened on session C1. This was the third orderly restart on 6.35.3, and its results match the other two.

The installation kept working with bb unreachable from the host. No role tried the bb runner.

### Step 6: a User exchange from bb (D3)

The question came from this builder seat, which runs on the runtime, during its own build turn:

```sh
telar ask 'P4 D3: is this question visible in your bb watch (status --surface guild/surface/bb/1)? Reply with telar reply and the words: seen in the bb watch.'
```

```text
ASK_RECORDED s-000471 f-019515
```

The trail recorded it at 03:34:57.351 UTC as `input:telar.ask` (seq 19515). That turn was recorded at seq 19516 with outcome `asked` and 1.6710 USD. At 03:35 UTC, `telar -i telar status --json` listed it in `instances[0].inbox` as `{"id":"f-019515","seat":"s-000471","role":"builder","cases":["c-000464"]}`. It was still listed in two later turns of this seat, which ran after its turns 4 and 5 had ended `done` (03:35:46 and 03:56:49 UTC, seqs 19529 and 19660). Between the ask and the reply, the trail recorded 20 `work-recorded` rows from other seats and this one.

The User answered at 03:59:45.094 UTC (seq 19747, `input:telar.reply`, `askId` `f-019515`). Before it was read, this seat's `telar show --json` held exactly that reply:

```text
{"replies":[{"id":"f-019747","askId":"f-019515","question":"P4 D3: is this question visible in your bb watch ...","answer":"P4 D3 reply: seen in the bb watch"}]}
```

`telar read f-019747` printed `READ_RECORDED f-019515 s-000471 f-019747 (1 entries)` (seq 19758, `input:telar.reply-read`). The inbox was then empty, and `replies` was `null`. The operator's bb watch (`telar -i telar status --surface guild/surface/bb/1 --watch`) at 03:59:04 UTC showed the question as its own row:

```text
telar inbox · guild/surface/bb/1
  f-019515  ask  builder  telar/s-000471  P4 D3: is this question visible in your bb watch (status --surface guild/surface/bb/1)? Reply with telar reply and the words: seen in the bb watch.  asked 2026-12-13T03:34:57.351Z  cases c-000464
```

`instances[0].inbox` held the same question at 03:59:12 and 03:59:43 UTC. At 03:59:44 UTC, `telar -i telar reply f-019515 'P4 D3 reply: seen in the bb watch'` printed `REPLY_RECORDED f-019515 f-019747`. At 03:59:50 UTC the row was gone from the watch and the inbox was `null`. Only that question cleared: the watch's other rows, stuck cases, stayed.

#### Attach on the live chief

The operator ran `telar attach telar/s-000475` in a bb terminal at 04:00:13 UTC, with no `--surface`, so the chief's `guild/surface/bb/1` applied. The baseline at that time: the chief was working on turn 8, `activePgid` 3659596, session C1, and the transcript was 357 lines long. The trail took the hold at once:

```text
19761 04:00:13.825 seat-bound s-000475 holder {"account":"claude-primary","held":"guild/surface/bb/1","model":"claude-opus-5-5","ref":"<C1>","runtime":"guild/runtime/acp/1"}
```

Attach waited for turn 8. That turn ended `done` at 04:12:22.214 UTC (seq 19814, 0.3005 USD). The host then parked the adapter, and the native session opened at 04:12:24.314 UTC. At 04:12:41 UTC, from a second bb terminal, the chief's seat file read `{"lastState":"idle","activePgid":null}`, and a second attach refused:

```text
error: s-000475 is held by guild/surface/bb/1 (SEAT_HELD)
exit 1
```

`instances[0].heldSeats` read `[{"role":"chief-of-staff","surface":"guild/surface/bb/1"}]`. Meanwhile other seats kept working: the c-000517 builder's turn was recorded at seq 19813. Turn 8 had started before the hold, and no chief turn started during it.

In the native session the operator typed a fresh marker that had never been on the trail and asked for an acknowledgement. The session answered `ACK <marker>`. The operator exited the native program normally. `telar attach` printed nothing more and exited `0` at 04:14:08 UTC. Afterwards `heldSeats` was `null`, the watch had no `held` row, and the transcript was 443 lines long. The hold's release is on the trail:

| Seq | at_ms (UTC) | Fact |
| --- | --- | --- |
| 19815 | 04:12:24.314 | `work-recorded` `<C1>:attach-1797135144314`, outcome `done`, profile `guild/runtime/acp/1@claude-primary`, session C1, started 04:12:24.314, ended 04:14:07.636, readings `{"tokens.input":2,"tokens.output":18,"tokens.cacheWrite":113595,"usd":0.568343}`, no `cases` |
| 19816 | 04:12:24.314 | `seat-bound` s-000475 with no `held` |

It is the only `:attach-` row on the trail. In C1's transcript, the rows at or after `afterMs` (1797135144314, 04:12:24.314 UTC) and before the exit hold one model call. It is at 04:13:06.800 UTC: `claude-opus-5-5`, 2 input, 18 output, 0 cache-read and 113,595 cache-write tokens. The cache writes are all `ephemeral_1h`. At the profile's rates (4, 20 and 5 USD per million tokens) the call costs 0.000008 + 0.000360 + 0.567975 = 0.568343 USD, which equals the row. Turn 8's last call (04:12:22.205) is before `afterMs` and is not counted. The background prompt after the exit (04:14:11) is after it and is not counted either.

At 04:14:17 UTC the host had reopened the chief on a new adapter group, 3846864, on session C1, and the chief was working on its next prompt. That prompt appends to the same transcript file, from line 444.

Three gaps against D3:

- The attach row names no case. `attach_cases` in `crates/telar-cli/src/cli/lib/attach.rs` takes the seat's current debts and its case binding. The chief's seat is bound to the whole installation and owed nothing at 04:14:08, so the list is empty. D3's "linked cases" and the allocated-cost comparison cannot be met for an attach on an idle chief.
- Both facts carry `at_ms` 04:12:24.314, the attach start, though they were committed after the exit at 04:14:08. Seq order is right: they come after 19814 and before 19817 at 04:14:18. On the trail the release looks 1 m 43 s earlier than it happened, and earlier than the `SEAT_HELD` refusal at 04:12:41.
- The price uses the 5-minute cache-write rate, but the Claude adapter writes 1-hour cache entries. At twice the input rate (8 USD per million tokens) the same call costs 0.909128 USD. A profile holds one cache-write rate, so it cannot represent the 1-hour writes that every Claude turn here makes.

The lead decided all three on c-000455. The attach row with no case is accepted and recorded as it stands. The misdated release and the missing 1-hour cache-write rate are escalated as their own outcome, and neither blocks P4.

#### Step 7: the next background prompt recalls the marker

The chief's next prompt, C1 turn 9, started at 04:14:10.153 UTC, two seconds after the exit, on the reopened adapter and session C1. At 04:14:57 UTC the lead sent the chief a word on this case (seq 19828). It asked for the marker typed in the attached session, to be answered from session memory only, and it did not contain the marker. Until the chief answered, the marker was on no trail entry. In the same prompt, at 04:16:47 UTC, the chief answered the lead (seq 19893, from seat s-000475). It said it had seen the line `P4 attach marker: <marker>. Reply only with ACK <marker>.` and had replied with that ACK line. It gave the marker as a typed evidence ref, because the send hook refuses hex strings in prose: `P4-ATTACH-94914aad`.

The marker the operator typed, from C1's transcript at 04:13:06 UTC, inside the attach window:

```text
P4-ATTACH-94914aad
```

`od -c` of the two values is identical byte for byte. Between 04:14:10 and the answer, turn 9's tool calls were `telar show`, `telar read`, `gh` release checks and the `telar send` itself. None of them read a transcript or a file holding the marker. The turn was recorded as:

| Row (seq) | Work | Started (UTC) | Ended (UTC) | Outcome | Profile | Cases | usd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 19928 | C1 turn 9 | 04:14:10.153 | 04:17:31.494 | `done` | `guild/runtime/acp/1@claude-primary` | c-000464, c-000520 | 0.7036 |

After the attach, the background prompt continued the same session and recalled what the User typed natively without being given it. D3 holds, with the three gaps above recorded as decided.

### Upgrade to telar 6.35.4 and guild v0.58.3 (06:19 UTC)

Right after the bb restore restart, the operator upgraded the pin at a quiet point. telar 6.35.4 stamps the attach release when the attach exits and prices 1-hour cache writes (#650). guild v0.58.3 pins it and makes a wake return a seat worktree to its branch, which adds grants to the runtime's seat processes and a line to the builder's instructions. The operator's report (`upgrade-6.35.4.log`):

```text
backup <operator backup>
host stopped 06:19:36Z
ExecMainStatus=0
UPGRADED 6.35.3 -> 6.35.4; no host is running
CHECKED telar (3 scenarios, replay ok, cases 0b06328357d4…)
fresh pass 06:19:44Z
{"host":"ok","telarVersion":"6.35.4","installVersion":"v0.58.3"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 538 cases, 20907 entries
```

The trail adopted the new bundle at 06:19:42 UTC as `spec-adopted` (seq 20907): the cases hash is unchanged and the roster hash moved from `217d2433` to `b6416269`. Under I4, the roles already proven ran priced work again on the new pin:

| Row (seq) | Role | Seat | Started (UTC) | Ended (UTC) | Outcome | Profile | usd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 20916 | chief-of-staff | s-000475 | 06:20:11.936 | 06:20:23.815 | `done` | `guild/runtime/acp/1@claude-primary` | 0.1330 |
| 20941 | builder | s-000471 | 06:19:53.484 | 06:21:55.187 | `done` | `guild/runtime/acp/1@claude-primary` | 1.0761 |
| 20953 | reviewer | s-000503 | 06:21:52.656 | 06:23:11.384 | `done` | `guild/runtime/acp/1@sol` | 0.2019 |
| 20962 | lead | s-000387 | 06:23:09.345 | 06:24:02.246 | `done` | `guild/runtime/acp/1@claude-primary` | 0.3210 |
| 20992 | builder | s-000485 | 06:19:44.271 | 06:26:09.385 | `done` | `guild/runtime/acp/1@claude-primary` | 1.8185 |

The chief's row continues session C1 on the same seat. The architect and the verifier had no duty on 6.35.4 yet. The attach and the 1-hour cache-write price that #650 changes were proven on 6.35.3 only.

### P4 verdict

| Check | Design | Result |
| --- | --- | --- |
| Roster inventoried, rollback copy saved before each move | D1 | done: [Step 0](#step-0-baseline-0312-utc), operator snapshots |
| One role at a time, each proven before the next moves | D1 | deviation, accepted by a lead decision: see [Ordering deviation](#ordering-deviation-steps-2a-3a-and-4a) |
| Architect on the runtime: a design turn, then a duty continuing on its session | D1, D2 | proven: A2 turns 1-3, three `Design` answers |
| Chief of staff live on `guild/surface/bb/1`: one adapter across prompts | D1, D2 | proven: C1 turns 1-3 on group 3437823 |
| Every other automated role moved, each with check, status, replay and a priced duty | D1 | decided: area, area-architect and topic are configured on the runtime by step 4a and checked, with no reachable duty on one area; their work runs on the chief's proven seat ([Step 4](#step-4-the-dormant-roles), lead decision on c-000455). Gardener and retro are refused outside isolation |
| Reviewer, builder, verifier and lead rechecked with priced duties | D2 | proven: [work since the upgrade](#every-automated-role-on-the-runtime-work-since-the-upgrade) |
| Orderly restart: exit `0`, adapter group gone, `activePgid` cleared, same session after start | D2 | failed on 6.35.1 ([`telar host --all` dies on SIGTERM](#telar-host---all-dies-on-sigterm)), proven on 6.35.3 |
| Priced runtime work while bb is unavailable to the host, with no bb runner activity | D2 | proven: C1 turn 18 inside the window |
| User question and reply across the bb watch, the inbox and the asking seat | D3 | proven: question and reply matched in all three views |
| Attach: hold on the trail, competing attach refused, automatic release, one priced attach row | D3 | proven, with three gaps decided on c-000455: no linked case (accepted); release dated at attach start and no 1-hour cache-write rate (escalated, not blocking) |
| Next background prompt recalls the marker on the same session | D3 | proven: C1 turn 9 |

#### Ordering deviation: steps 2a, 3a and 4a

D1 moves one role at a time and proves each before the next. The operator applied step 2a (architect) at 03:29:51 UTC, step 3a (chief of staff) 38 s later at 03:30:29 UTC, and step 4a (area, area-architect, topic) at 03:31:09 UTC. The first architect seat on the runtime bound at 03:45:16 UTC, so the architect moved before any architect duty had run on it. At 03:31:46 UTC the lead stopped further configuration changes until each moved role proved priced work.

What was in force at each move:

| Move (UTC) | `telar check` | Status | Replay | Adopted on the trail | Pin and rollback in force |
| --- | --- | --- | --- | --- | --- |
| 2a, 03:29:51 | `CHECKED` (operator's report) | host pass 12638 at 03:30:03.780 completed, 4 spawns, head 19447 | `telar check` replays the trail; clean | `rules-adopted` `11bebda2` (seq 19443) | pin telar 6.35.1, guild v0.58.0 (step 1); the operator's backups of `accounts.ts` and `telar.config.ts`; for a full revert, the step-1 backup of the telar 6.33.0 binary and the pre-upgrade config (03:22:57) |
| 3a, 03:30:29 | `CHECKED`, with the chief seat idle | host ok 6.35.1 guild v0.58.0; pass 12647 at 03:30:37.730 completed, head 19465 | as 2a | `rules-adopted` `c8f4a278` (seq 19448) | as 2a, plus the 2a patch, reversible with `patch -R` |
| 4a, 03:31:09 | `CHECKED telar (3 scenarios, replay ok)` | host ok 6.35.1 guild v0.58.0; pass 12658 at 03:31:12.027, head 19486 | as 2a | `spec-adopted`, roster `217d2433` (seq 19486) | as 3a, plus the 3a patch |

Every fact from those moves replays: `REPLAY_OK` on 538 cases and 20907 entries after the 6.35.4 upgrade. Nothing failed in the window. The architect was idle: its last bb turn ended at 03:12:01 UTC, and it had no duty until 03:45. The chief ran priced runtime work from 03:30:37 UTC (C1 turns 1-3). The architect later proved a design turn and its continuation (A1, A2).

The lead recorded the decision with its reopen of this outcome (06:23:54 UTC): "the architect-then-chief ordering deviation (both moved at 03:29-03:30 before the first ACP architect seat at 03:45) satisfies the one-at-a-time gate as a recorded deviation; no staged retest. The verdict records it with the per-role check, status, replay and rollback evidence." The reason given: the gate keeps failures from stacking so a failing role can be restored the same day, and here no role failed. This decision covers the architect and the chief of staff only, not step 4a. The later decision on the dormant roles (06:33:44 UTC, [Step 4](#step-4-the-dormant-roles)) resolves step 4a for the current configuration, and a second area reopens it.

Known gaps that stay open: a second area makes area, area-architect and topic reachable, and the first duty of each must then be proven before it is relied on. Astra-first routing is deferred, because a codex session's transcript cannot price an attach. The step-1 stop cut a lead turn that was never recorded (0.0633 USD), under the old `KillMode=control-group`. telar#544 stays open; this record cites it and does not close it. The evidence ran on guild v0.58.0 to v0.58.3 and telar 6.35.1 to 6.35.4. If the pin, roster or configuration changes before the bb runner is removed, the affected rows are proven again (I4).

## Part 9 P11: the installation without the bb runner (telar 6.40.0, guild v0.62.4)

Versions: telar 6.40.0 and guild v0.62.4, 2026-12-13. P11 repeats the P4 proofs on the first guild release with no bb runner, outcome c-000628 under the Part 9 design case c-000455. guild v0.62.4 (merged head `9b6fa7fb`, release note "delete the last bb runner modules", #316) pins telar 6.40.0 (merged head `ab12da43`); bb stays in guild only as the `guild/surface/bb/1` surface. As in P4, the host operator alone changed the host, and the builder seat read the trail, status, replay, seat files, the pass log, the operator's logs and native transcripts read-only. Sessions are named by alias: C1 is the chief of staff's session, the same one P4 used. Evidence from older pins is not P11 proof.

### S0: baseline (13:20 UTC)

From the builder seat, with `TELAR_SEAT` unset for the host verbs:

```text
{"host":"ok","telarVersion":"6.40.0","installVersion":"v0.62.2"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 628 cases, 24722 entries
```

`telar.lock` pinned `github:aitoroses/telar-guild@v0.62.2`. The effective seating from the host's `telar.config.ts`:

| Role | Seating | Runs on |
| --- | --- | --- |
| user | `manual: true` | the User |
| builder, verifier, reviewer, lead, architect | `mode: "turn"`, `profiles` | `guild/runtime/acp/1` |
| chief-of-staff | `mode: "live"`, `surface: "guild/surface/bb/1"`, two Claude profiles | `guild/runtime/acp/1` |
| area, area-architect, topic | `mode: "turn"`, the architect's profiles | `guild/runtime/acp/1`, no reachable duty on one area (P4 decision on c-000455) |
| gardener, retro | not in `seating` | never seated |

`seating` has no `runner` line. The trail's `seat-bound` rows from the guild v0.62.0 upgrade (12:05:47 UTC, `at_ms` 1797163547000) up to the baseline head, seq 24722, read with `sqlite3 -readonly ~/.local/share/telar/telar/trail.sqlite`:

```sql
SELECT json_extract(payload,'$.role') AS role, count(*) AS bindings, sum(json_extract(payload,'$.holder.runner') IS NOT NULL) AS runner_holder
FROM facts WHERE kind='seat-bound' AND at_ms >= 1797163547000 AND seq <= 24722 GROUP BY role ORDER BY role;
```

```text
  role    bindings  runner_holder
--------  --------  -------------
builder         27              0
reviewer        40              0
```

None of the 67 rows names a runner holder. The chief, seat s-000475, was idle on session C1 after 75 completed turns. The host unit kept P4's `KillMode=mixed` drop-in.

### S1: guild v0.62.2 to v0.62.4, with the chief's orderly restart (13:22 UTC)

The operator ran the upgrade from their own script at a point where no seat was working, before the builder's steps arrived, and reported it on the case (`upgrade-guild-0.62.4.log`):

```text
backup <operator backup>
host stopped 13:22:09Z
ExecMainStatus=0
3:} from "github:aitoroses/telar-guild@v0.62.4";
CHECKED telar (3 scenarios, replay ok, cases b7c3edebbe3b…)
fresh pass 13:22:13Z
{"host":"ok","telarVersion":"6.40.0","installVersion":"v0.62.4"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 628 cases, 24745 entries
```

The new `telar.lock` names `github:aitoroses/telar-guild@v0.62.4` with the same sha256 as the v0.62.2 entry (`85ef32c8…`), so the installation module the lock pins is byte-identical across the upgrade. The trail has no `spec-adopted` or `rules-adopted` entry after the upgrade, so it changed no protocol and no roster.

The stop was also the chief's orderly restart. The pass log brackets it:

| Pass | UTC | Runner spawns | Trail head |
| --- | --- | --- | --- |
| 22191, the last before the stop | 13:22:08.544 | 0 | 24745 |
| 22192, the first after it | 13:22:13.742 | 1, the chief's adapter | 24745 |

The chief's last prompt before the stop, seq 24745, ended `done` at 13:22:08.052 UTC, so no turn was in flight. Its old adapter group had no processes afterwards, and its new group started at 13:22:13 UTC on session C1. Its next prompt continued C1:

| Row (seq) | Work | Started (UTC) | Ended (UTC) | Outcome | Profile | usd |
| --- | --- | --- | --- | --- | --- | --- |
| 24745 | C1, the last prompt before the stop | 13:21:55.106 | 13:22:08.052 | `done` | `guild/runtime/acp/1@claude-primary` | 0.2299 |
| 24766 | C1, the first prompt after it | 13:22:40.200 | 13:23:27.135 | `done` | `guild/runtime/acp/1@claude-primary` | 0.4576 |

The operator's script did not print the chief's seat file or `host.lock` at the stop. Both S4 restarts below print them.

Verdict: the installation runs telar 6.40.0 and guild v0.62.4, replay is clean, and the chief kept its session across the stop.

### S2: every automated role on the runtime

Every query below in S2, S3 and S7 runs with `sqlite3 -readonly ~/.local/share/telar/telar/trail.sqlite` over the same fixed range: after seq 24745, the last fact before the S1 restart (13:22:13 UTC), up to seq 25456, the head at S7 (14:46 UTC). Each `work-recorded` row, grouped by the role that bound its seat:

```sql
WITH roles AS (SELECT DISTINCT json_extract(payload,'$.seat_id') AS seat, json_extract(payload,'$.role') AS role FROM facts WHERE kind='seat-bound'),
w AS (SELECT f.seq, r.role, json_extract(f.payload,'$.outcome') AS outcome, json_extract(f.payload,'$.profile') AS profile,
             json_extract(f.payload,'$.session') AS session, json_extract(f.payload,'$.evidence.readings.usd') AS usd
      FROM facts f JOIN roles r ON r.seat = json_extract(f.payload,'$.seat_id')
      WHERE f.kind='work-recorded' AND f.seq > 24745 AND f.seq <= 25456)
SELECT role, count(*) AS rows, sum(outcome='done') AS done, sum(outcome<>'done') AS other,
       group_concat(DISTINCT profile) AS profiles, sum(session IS NULL OR usd IS NULL) AS unpriced, printf('%.4f', total(usd)) AS usd
FROM w GROUP BY role ORDER BY role;
```

```text
     role       rows  done  other               profiles               unpriced    usd
--------------  ----  ----  -----  ----------------------------------  --------  -------
architect          8     7      1  guild/runtime/acp/1@claude-primary         0  9.7725
builder           16    15      1  guild/runtime/acp/1@claude-primary         0  26.4353
chief-of-staff    14    14      0  guild/runtime/acp/1@claude-primary         1  7.0306
lead              22    22      0  guild/runtime/acp/1@claude-primary         0  10.3643
reviewer           6     5      1  guild/runtime/acp/1@sol                    0  1.1297
verifier           5     4      1  guild/runtime/acp/1@claude-primary         0  0.9586
```

Every row names a runtime profile and a session. Every row has a numeric usd except one: the chief's first P11 attach, seq 25321, whose 1-hour cache writes had no rate ([S5](#s5-a-user-exchange-and-attach-from-bb-d5)); the second attach, seq 25451, is priced. The four rows that are not `done` are the builder's `asked` turn (seq 24777) and the three turns the S4 open restart cut, each recovered ([S4](#s4-bb-unavailable-to-the-host-1414-to-1424-utc)). The first priced `done` row of each role in the range:

```sql
WITH roles AS (SELECT DISTINCT json_extract(payload,'$.seat_id') AS seat, json_extract(payload,'$.role') AS role FROM facts WHERE kind='seat-bound'),
w AS (SELECT f.seq, r.role, json_extract(f.payload,'$.seat_id') AS seat, substr(json_extract(f.payload,'$.started_at'),12,8) AS started,
             substr(json_extract(f.payload,'$.ended_at'),12,8) AS ended, json_extract(f.payload,'$.profile') AS profile,
             printf('%.4f', json_extract(f.payload,'$.evidence.readings.usd')) AS usd
      FROM facts f JOIN roles r ON r.seat = json_extract(f.payload,'$.seat_id')
      WHERE f.kind='work-recorded' AND f.seq > 24745 AND f.seq <= 25456
        AND json_extract(f.payload,'$.outcome')='done' AND json_extract(f.payload,'$.evidence.readings.usd') IS NOT NULL)
SELECT role, min(seq) AS seq, seat, started, ended, profile, usd FROM w GROUP BY role ORDER BY role;
```

```text
     role        seq     seat    started    ended                 profile                 usd
--------------  -----  --------  --------  --------  ----------------------------------  ------
architect       24802  s-000479  13:23:06  13:25:53  guild/runtime/acp/1@claude-primary  1.6170
builder         24781  s-000586  13:24:56  13:25:26  guild/runtime/acp/1@claude-primary  0.2386
chief-of-staff  24766  s-000475  13:22:40  13:23:27  guild/runtime/acp/1@claude-primary  0.4576
lead            24774  s-000387  13:23:19  13:23:52  guild/runtime/acp/1@claude-primary  0.3731
reviewer        24942  s-000590  13:42:16  13:42:57  guild/runtime/acp/1@sol             0.1004
verifier        24903  s-000588  13:31:49  13:32:30  guild/runtime/acp/1@claude-primary  0.2460
```

area, area-architect and topic keep the P4 decision: no reachable duty on one area.

### S3: manual roles stay manual

The `seat-bound` rows in the S2 range, by role and holder:

```sql
SELECT json_extract(payload,'$.role') AS role, count(*) AS bindings,
       sum(json_extract(payload,'$.holder.runtime')='guild/runtime/acp/1') AS acp_holder,
       sum(json_extract(payload,'$.holder.runner') IS NOT NULL) AS runner_holder
FROM facts WHERE kind='seat-bound' AND seq > 24745 AND seq <= 25456 GROUP BY role ORDER BY role;
```

```text
     role       bindings  acp_holder  runner_holder
--------------  --------  ----------  -------------
architect              8           4              0
builder               11           5              0
chief-of-staff         4           4              0
reviewer              20          10              0
verifier              15           7              0
```

No row names user, retro, gardener, area, area-architect or topic, so the host bound and spawned nothing for them. Each row has a `guild/runtime/acp/1` holder or none yet (the bind before its first turn), and no row names a runner. The User's question reached the inbox ([S5](#s5-a-user-exchange-and-attach-from-bb-d5)).

### S4: bb unavailable to the host (14:14 to 14:24 UTC)

The operator ran the builder's `p11-host.sh` (as `p11-host-b.sh`, below). It rebuilt P4's `p11-nobb.conf` drop-in from the current run script, so the host's `PATH` starts with a shadow `bb` that exits 69 and no `BB_` variable is set. It then restarted the host in order to open the window and again to close it, and logged every check to `p11-host.log`.

**Deviation: the quiet point.** The design lets the operator stop only when no seat is working. The first run waited 49 minutes and found no such point. The operator stopped that run at 14:13:56 UTC, removed the drop-in, and reran a copy whose quiet point allows turns younger than 180 s, the rule used for every upgrade that day. The open restart then cut three turns about 70 s old. The design accepts a cut turn only if it is recovered and recorded once ([ADR 0080](../adr/0080-a-paid-acp-turn-is-identified-by-seat-and-ordinal-and-recovered-exactly-once.md)), and each was:

| Seat, role, case | Cut turn (seq) | Started, ended (UTC) | Outcome | usd | Next turn on the same session |
| --- | --- | --- | --- | --- | --- |
| s-000596, architect, c-000639 | 25173 | 14:13:11.440, 14:14:24.197 | `failed` | 0.3749 | seq 25200, `done` 14:14:29.946 to 14:20:12.923, 0.5646 USD; `Ready` at seq 25192 |
| s-000597, verifier, c-000640 | 25176 | 14:13:12.283, 14:14:24.197 | `failed` | 0.1542 | seq 25209, `done` 14:14:29.975 to 14:20:36.048, 0.0887 USD; `Ready` at seq 25203 |
| s-000598, reviewer, c-000641 | 25179 | 14:13:13.161, 14:14:26.033 | `failed` | 0.1612 | seq 25189, `done` 14:14:30.003 to 14:17:30.284, 0.3667 USD; `Ready` at seq 25180 |

Each cut turn has exactly one row, with its seat's turn ordinal, and each reading was answered by the next turn on its session. The lead accepted the young-turn rule as a recorded deviation on this evidence. Two gaps:

- The three `failed` rows carry `at_ms` 14:14:20.767, 3.4 to 5.3 s before their own `ended_at`. `at_ms` is the engine clock of the pass that recorded them, read before the stop collected the turns. ADR 0080 promises one row per ordinal, not a stamp, so this is recorded and not escalated.
- The script's check that the chief's old adapter group is gone, `kill -0 -- -<pgid>`, failed under `/bin/sh` with `Illegal number: -`, because dash's `kill` takes no `--`. The builder read the group afterwards instead: it had no processes, and the operator found no SIGKILL for it in the journal.

Opening the window (`p11-host.log`):

```text
## S4 open: bb unavailable: quiet 2026-12-13T14:14:21Z
s-000475 {"lastState":"idle","activePgid":<pgid 1>}
2026-12-13T14:14:21Z
2026-12-13T14:14:26Z
ExecMainCode=1
ExecMainStatus=0
ActiveState=inactive
{"lastState":"idle","activePgid":null,"completedTurns":81,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
host.lock free
started 2026-12-13T14:14:26Z
{"lastState":"idle","activePgid":<pgid 2>,"completedTurns":81,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
{"host":"ok","telarVersion":"6.40.0","installVersion":"v0.62.4"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 641 cases, 25179 entries
~/.local/state/telar/telar/acp-cutover/nobb/bin/bb
bb unavailable to the telar host (P11 window)
bb exit 69
BB_ vars 0
window start 2026-12-13T14:14:54Z
```

The window ran from 14:14:54 to 14:24:55 UTC. Priced runtime work started and ended inside it:

| Row (seq) | Role | Started (UTC) | Ended (UTC) | Outcome | Profile | usd |
| --- | --- | --- | --- | --- | --- | --- |
| 25229 | builder | 14:20:18.765 | 14:21:25.967 | `done` | `guild/runtime/acp/1@claude-primary` | 0.5036 |
| 25230 | lead | 14:20:35.961 | 14:21:46.172 | `done` | `guild/runtime/acp/1@claude-primary` | 0.5178 |
| 25235 | lead | 14:21:54.020 | 14:22:23.413 | `done` | `guild/runtime/acp/1@claude-primary` | 0.4319 |
| 25237 | builder | 14:22:24.686 | 14:22:47.659 | `done` | `guild/runtime/acp/1@claude-primary` | 0.3147 |

The three recovered turns above, seqs 25189 (reviewer on `sol`), 25200 (architect) and 25209 (verifier), started just before the window and ended inside it. Closing it:

```text
## S4 close 2026-12-13T14:24:55Z
host.log bb lines in window: 0
host.log lines in window: 0
no bb descendants of the host
ExecStart={ path=~/.local/bin/telar-host-run ; …
## S4 close: bb restored: quiet 2026-12-13T14:24:56Z
{"lastState":"idle","activePgid":<pgid 2>,"completedTurns":81,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
ExecMainCode=1
ExecMainStatus=0
ActiveState=inactive
{"lastState":"idle","activePgid":null,"completedTurns":81,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
host.lock free
started 2026-12-13T14:24:56Z
{"lastState":"idle","activePgid":<pgid 3>,"completedTurns":81,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
{"host":"ok","telarVersion":"6.40.0","installVersion":"v0.62.4"}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 641 cases, 25237 entries
~/.local/bin/bb
0.52.0
bb exit 0
BB_ vars 3
```

Both restarts were orderly: exit `0`, the chief parked with `activePgid` null and its session kept, `host.lock` free, and the chief reopened on C1. The close restart's group check failed the same way, and the old group was empty when the builder read it. The chief's next prompt after both restarts, C1 turn 82 (seq 25245, 14:26:00.515 to 14:26:41.925 UTC, `done`, 0.5351 USD), continued the same session. No `seat-bound` row since S1 names a bb runner, and the host had no bb process in the window.

Verdict: the installation works with bb unreachable from the host, and no role reaches for it.

### S5: a User exchange and attach from bb (D5)

This repeats P4's [Step 6](#step-6-a-user-exchange-from-bb-d3) on v0.62.4, per c-000455 D5. The question came from this builder seat, on the runtime, during its own turn:

```sh
telar ask 'P11 D5: is this question visible in your bb watch (status --surface guild/surface/bb/1)? Reply with telar reply and the words: P11 D5 reply: seen in the bb watch.'
```

```text
ASK_RECORDED s-000586 f-024776
```

The trail recorded it at 13:24:42.928 UTC as `input:telar.ask` (seq 24776), and the turn at seq 24777 with outcome `asked` and 0.4619 USD. The question then stayed in `instances[0].inbox` for an hour, across the S4 open and close restarts: the builder read it there at 13:25 and 14:21 UTC, and the operator at 14:25:46 and 14:28:17 UTC. The operator's bb watch (`telar -i telar status --surface guild/surface/bb/1 --watch`, `p11-stepB.log`) at 14:25:37 UTC:

```text
telar inbox · guild/surface/bb/1
  f-024776  ask  builder  telar/s-000586  P11 D5: is this question visible in your bb watch (status --surface guild/surface/bb/1)? Reply with telar reply and the words: P11 D5 reply: seen in the bb watch.  asked 2026-12-13T13:24:42.928Z  cases c-000628
```

At 14:28:19 UTC the operator ran `telar -i telar reply f-024776 'P11 D5 reply: seen in the bb watch'`, which printed `REPLY_RECORDED f-024776 f-025246` (seq 25246, `input:telar.reply`). At 14:28:25 UTC the watch had no rows. Before it was read, this seat's `telar show --json` held exactly that reply:

```text
{"replies":[{"id":"f-025246","askId":"f-024776","question":"P11 D5: is this question visible in your bb watch ...","answer":"P11 D5 reply: seen in the bb watch"}]}
```

`telar read f-025246` printed `READ_RECORDED f-024776 s-000586 f-025246 (1 entries)` (seq 25288, `input:telar.reply-read`), and `replies` was then `null`.

#### Attach on the live chief

At 14:28:33 UTC the chief was idle on session C1 after 82 turns. The operator ran `telar attach telar/s-000475` in a bb terminal at 14:29:03 UTC, with no `--surface`. The trail took the hold at once:

```text
25250 14:29:03.474 seat-bound s-000475 holder {"account":"claude-primary","held":"guild/surface/bb/1","model":"claude-opus-5-5","ref":"<C1>","runtime":"guild/runtime/acp/1"}
```

Attach waited for the chief's running prompt, turn 83, which ended `done` at 14:29:28.952 UTC (seq 25262, 0.3389 USD). From a second bb terminal at 14:29:45 UTC:

```text
{"lastState":"idle","activePgid":null,"completedTurns":83,"profileSessions":{"guild/runtime/acp/1@claude-primary":"<C1>"}}
[{"role":"chief-of-staff","surface":"guild/surface/bb/1"}]
error: s-000475 is held by guild/surface/bb/1 (SEAT_HELD)
exit 1
```

In the native session, at 14:29:53.942 UTC, the operator typed `P11 attach marker: <marker>. Reply only with ACK <marker>.` with a fresh marker, and the session answered `ACK <marker>` at 14:29:55.391 UTC. The operator exited normally. `telar attach` exited `0` at 14:34:09 UTC, `heldSeats` was `null`, and the watch had no `held` row. The trail:

| Seq | at_ms (UTC) | Fact |
| --- | --- | --- |
| 25321 | 14:34:09.752 | `work-recorded` `<C1>:attach-1797172171340`, outcome `done`, profile `guild/runtime/acp/1@claude-primary`, session C1, started 14:29:31.340, ended 14:34:09.298, cases c-000644, readings `{"tokens.input":2,"tokens.output":19,"tokens.cacheWrite":383989,"tokens.cacheWrite1h":383989}` |
| 25322 | 14:34:09.832 | `seat-bound` s-000475 with no `held` |

Both facts are now stamped after the exit, not at the attach start: P4's misdated release is fixed (#650). The row names a case, and its readings carry `tokens.cacheWrite1h`. It is the only attach row of this attach; the trail's only other one is P4's. It has no `usd`: the host's Claude price table had no `cacheWrite1h` rate, and telar records 1-hour writes as unpriced rather than charge them at the 5-minute rate ([Runtime plugins](../reference/runners.md#runtime-plugins), "Work since attach"). At twice the input rate, 8 USD per million tokens, the row costs 0.000008 + 0.000380 + 3.071912 = 3.0723 USD.

#### The session continues, and a later turn recalls the marker

The chief's next prompt after the first attach, C1 turn 84, started at 14:34:10.460 UTC, one second after the exit, on session C1 (seq 25344, `done`, 0.4491 USD). That turn proves the session continued; the marker recall came two turns later, in turn 86. At 14:36:27 UTC the lead sent the chief a word on this case (seq 25361) asking for the marker typed in the attached session, from session memory only, without containing it. In C1 turn 86 (seq 25370, 14:36:31.809 to 14:36:59.060 UTC, `done`, 0.3787 USD) the chief answered the lead at 14:36:52 UTC (seq 25367), giving the marker as a typed evidence ref:

```text
P11-ATTACH-1b535f05
```

The line the operator typed, from C1's transcript at 14:29:53.942 UTC, holds the same marker byte for byte, and the session's answer was `ACK P11-ATTACH-1b535f05`. No trail entry held the marker before seq 25367. Turn 86's tool calls were `telar show`, a search of the host's price table, and `telar read` with the `telar send`; none read a transcript.

#### A priced attach

The lead decided to price 1-hour writes and attach once more. The operator added `cacheWrite1h` at twice each input rate to the host's Claude price table (opus 8, sonnet 4, haiku 0.2 and fable 16 USD per million tokens) at 14:44:35 UTC, after the patch had passed `telar check` on a scratch copy of the host config. On the host, `telar check` printed `CHECKED telar (3 scenarios, replay ok)`. The trail has no `rules-adopted` or `spec-adopted` entry for the change. The operator then attached the chief again from bb at 14:44:47 UTC, typed `Reply only with OK.`, and exited. `telar attach` exited `0` at 14:45:24 UTC:

| Seq | at_ms (UTC) | Fact |
| --- | --- | --- |
| 25450 | 14:44:47.570 | `seat-bound` s-000475, `held` `guild/surface/bb/1`, session C1 |
| 25451 | 14:45:24.054 | `work-recorded` `<C1>:attach-1797173089775`, outcome `done`, started 14:44:49.775, ended 14:45:23.607, no `cases`, readings `{"tokens.input":2,"tokens.output":4,"tokens.cacheRead":14222,"tokens.cacheWrite":395814,"tokens.cacheWrite1h":395814,"usd":3.1694444}` |
| 25452 | 14:45:24.132 | `seat-bound` s-000475 with no `held` |

C1's transcript holds one model call in that window, at 14:45:05.954 UTC: `claude-opus-5-5`, 2 input, 4 output, 14,222 cache-read and 395,814 cache-write tokens, all `ephemeral_1h`, answering `OK`. At the profile's rates that is 0.000008 + 0.000080 + 0.0028444 + 3.166512 = 3.1694444 USD, which equals the row. This attach is idle, so its row names no case, as P4 accepted. The trail now has three attach rows: P4's, the unpriced first P11 attach and this priced one.

The chief had no work after that release until a builder word on this case at 14:56 UTC (seq 25588), sent so that a background prompt would follow the priced attach. That prompt is C1 turn 89 (seq 25592): started 14:56:45.093 UTC, ended 14:56:54.724 UTC, `done`, `guild/runtime/acp/1@claude-primary`, session C1, 0.3095 USD. It ran on the adapter group the host had reopened after the exit (`p11-stepB.log` at 14:45:33 UTC), so the session continued across the second attach too.

Verdict: the question and reply match in the bb watch, the inbox and the asking seat; the attach holds, refuses a competing attach, releases on exit and is stamped at the exit; and the next background prompt continues the same session, and two turns later the chief recalls the marker the User typed natively.

### S6: a fresh seat lists its pending findings

guild #311 (v0.62.2) appends a block to the first prompt of a new ACP session: `Pending findings on your debts:`, then one line per finding from guild's `pending-findings` query on each debt's case. For every seat bound after S1, the builder ran that query, copied from guild v0.62.4's `modules/world/findings/index.ts`, on a read-only copy of the trail cut at the seat's first prompt, and compared its rows with the block in the seat's native transcript.

The first fresh seat after S1 whose case had pending findings was s-000591, a reviewer on the `sol` profile bound to reading c-000634 at 13:52:56 UTC. Its outcome, c-000630 ("#544: telar case shows a withdrawn case as cancelled"), had been reopened, and its `priorFindings` were set at seq 24948 (13:43:13.711 UTC). The reading opened with that finding at seq 24973. The first prompt in the seat's codex transcript, at 13:53:00.035 UTC, after the worktree line:

```text
Pending findings on your debts:
- c-000634 priorFindings: telar cases shows a cancelled case as cancelled but not when or why — The doneWhen requires telar case, telar cases and status to show a cancelled case with when and why. At 9d677dcd, crates/telar-view/src/render/cases.rs picks the phase cell for a cancelled row (line 432) but never renders cancelled.reason, and the age beside it is ageMs, which for an ended case is ended_at minus opened_at, the total lifetime, not when it was cancelled. Render the cancellation time and the reason in the case list text, using the cancelled {at, reason} already on the JSON row, and extend a_withdrawn_child_shows_as_cancelled_with_when_and_why to assert both in the list text; today it checks only the case id and the word cancelled.
```

The block equals the query's rows, byte for byte. The turn was recorded `done` at seq 24989 (13:52:56.164 to 13:53:56.724 UTC, `guild/runtime/acp/1@sol`, 0.1594 USD), and it answered `Reopen` at seq 24978.

Across all twelve fresh seats since S1, the block appears exactly when the query has rows: s-000591, s-000595, s-000596, s-000597 and s-000598 (one or three findings each, on both the Claude and the codex adapter) list them, and the seven seats with none (s-000587 to s-000590, s-000592 to s-000594) get no block.

### S7: final check, status and replay (14:46 UTC)

From the builder seat, with `TELAR_SEAT` unset (`check --all` is read-only):

```text
INSTANCE  STATUS  ERROR
telar     ok      -
{"host":"ok","telarVersion":"6.40.0","installVersion":"v0.62.4","inbox":0,"heldSeats":null}
REPLAY_OK telar (~/.local/share/telar/telar/trail.sqlite): 644 cases, 25456 entries
```

`telar.lock` names `github:aitoroses/telar-guild@v0.62.4`. Over the S2 range:

```sql
SELECT
  (SELECT count(*) FROM facts WHERE seq > 24745 AND seq <= 25456 AND kind IN ('spec-adopted','rules-adopted')) AS adoptions,
  (SELECT count(*) FROM facts WHERE seq > 24745 AND seq <= 25456 AND kind='seat-bound' AND json_extract(payload,'$.holder.runner') IS NOT NULL) AS runner_holders,
  (SELECT count(*) FROM facts WHERE seq > 24745 AND seq <= 25456 AND kind='seat-bound' AND json_extract(payload,'$.role') IN ('user','retro','gardener','area','area-architect','topic')) AS manual_or_dormant_bindings;
```

```text
adoptions  runner_holders  manual_or_dormant_bindings
---------  --------------  --------------------------
        0               0                           0
```

### P11 verdict

| Check | Source | Result |
| --- | --- | --- |
| The operator upgrades to the released telar and guild without the bb runner, with versions, merged heads, check, status and replay | doneWhen | proven: [S1](#s1-guild-v0622-to-v0624-with-the-chiefs-orderly-restart-1322-utc), telar 6.40.0 (`ab12da43`) and guild v0.62.4 (`9b6fa7fb`) |
| Real ACP work for every automated role | doneWhen | proven: [S2](#s2-every-automated-role-on-the-runtime); area, area-architect and topic keep the P4 decision |
| The live chief keeps one session across an orderly restart | doneWhen | proven: S1 and both S4 restarts, each followed by a priced prompt on C1 |
| Manual User isolation continues | doneWhen | proven: [S3](#s3-manual-roles-stay-manual) |
| ACP work with bb unavailable | doneWhen | proven: [S4](#s4-bb-unavailable-to-the-host-1414-to-1424-utc), four priced turns in the window, no bb process and no bb log line; the quiet-point rule is a recorded deviation with three cut turns each recovered once |
| An ask appears in status and in the bb watch | D5 | proven: [S5](#s5-a-user-exchange-and-attach-from-bb-d5) |
| The reply reaches the seat and is read | D5 | proven: S5 |
| Attach holds the existing session; a competing attach is refused | D5 | proven: hold at seq 25250 on C1, `SEAT_HELD` |
| Exit releases automatically | D5 | proven: release stamped after the exit (seqs 25322 and 25452) |
| Exactly one priced attach record | D5 | proven after the price fix: the first attach's single row had no `usd` because the host's price table had no 1-hour rate; with the rate added, the second attach's single row is priced and matches its transcript |
| The next background prompt continues the same session | D5 | proven for both attaches: C1 turn 84 (seq 25344) one second after the first exit, and C1 turn 89 (seq 25592) after the priced attach's release (seq 25452) |
| The session recalls the marker typed natively | D5 | proven: C1 turn 86 (seq 25370), two turns after the first attach; the chief's word at seq 25367 is the first trail entry holding the marker |
| A fresh seat on an outcome with recorded findings lists them in its first prompt | doneWhen | proven: [S6](#s6-a-fresh-seat-lists-its-pending-findings), s-000591 matches the trail byte for byte |

Gaps recorded and not escalated: the cut turns' `failed` rows are stamped 3 to 5 s before their own turn end, the operator's group check used `kill --`, which dash refuses, and the evidence of S1 lacks the chief's seat file and `host.lock` at the stop, which both S4 restarts supply. telar#544 stays open; this record cites it and does not close it. The final Parts 0-9 verification, c-000456, waits for Part 9 (c-000455), this proof and the User's confirmation. c-000665 superseded c-000456 and ran that verification: see [Final verification](#final-verification-544-parts-0-9-2026-12-13).

## Failures

### Reviewer turn timed out after 60 s (change 2 reverted)

The conductor session's account: a wait-then-apply loop kept running on the host after the session's connection dropped, and it applied change 2 at about 09:31:40 UTC, when its own check saw no reviewer case open. It reverted change 2 at 09:35:40 UTC, with `telar check` ok, the host ok and no ACP adapter process left over. Change 1 stays, and the host applies nothing more until the next change is sent.

The trail (`telar case c-000317 --story --all`) and the host log show:

| UTC | Event |
| --- | --- |
| 09:30:25 | Reading c-000317 (the reviewer reading of c-000315) opens; seat s-000303 binds on the bb runner |
| 09:31:29 | s-000303 closes |
| 09:31:37 | s-000304 binds on `guild/runtime/acp/1` |
| 09:32:41 | Host log: `seat s-000304: ACP_IO_ERROR: process timed out after 60000ms` |
| 09:32:44 | s-000304 closes; s-000305 binds as reviewer |
| 09:35:15 | s-000305 answers `break-reading` |
| 09:35:36 | Last write to `installations/telar/telar.config.ts` (file mtime), the revert |

Two points differ from the conductor's account:

1. **The reading was already open.** c-000317 was open from 09:30:25, so change 2 settled a reviewer seat (s-000303) that had bound about a minute earlier.
2. **s-000305 was probably a bb-runner seat.** Its reading took 2 min 24 s, longer than the 60 s deadline that ends every ACP turn, so it ran on the bb runner before the 09:35:36 write. The telar verbs available to a seat do not show which runner a closed seat used.

Cause: the host bounds the whole ACP turn by `seating.wakeTimeoutMs` (default 60 s, at most 300 s). `execute_one_profile_turn` passes `ctx.config.seating.wake_timeout_ms` to `prepare_acp_turn`, which uses it unless `runtime:start` returns `timeoutMs` (`crates/telar-cli/src/cli/lib/host_runner.rs`, `acp_client.rs`). `acpRuntime.start` never returns `timeoutMs`, and `AcpRuntimeCfg` has no field for it, so no installation can give a reading or a build more than 300 s. The turn also runs inline in the host pass (`run_acp_turn` drives the adapter synchronously, and the host spawns no thread for it), so a longer limit alone would stall every other seat, gate and merge on the host for the length of each turn. This needs a larger engine change than the small fix this outcome may carry, so it is escalated.

The builder's pre-move check ran at about 09:20 UTC. c-000317 opened between that check and the apply. From now on, each change is applied only right after a fresh check, and the word that sends it includes that check.

### A fresh runtime seat starts with an empty release cache

This affects every role on the runtime. A turn sets `XDG_CACHE_HOME` to `seat-roots/<seat>/cache` ([Seat workspace roots and shared caches](../reference/host.md#seat-workspace-roots-and-shared-caches); `apply_seat_root_env` in `crates/telar-cli/src/cli/lib/acp_client.rs`). The telar CLI finds installation releases under `$XDG_CACHE_HOME/telar/releases` (`telar_cache` in `crates/telar-cli/src/cli/lib/release.rs`), and seat verbs read that cache read-only. The host's release cache sits under `~/.cache/telar/releases`, which a seat does not see. On a seat's first turn, `telar show`, `read` and `answer` therefore refuse with `INSTALLATION_RELEASE_UNCACHED` until the seat runs `telar check`, which downloads the release again into the seat's own cache.

The builder seat recovered because it followed the refusal's `try` line. A seat that does not, or that cannot reach the network, ends its turn without seeing its debts. This needs an engine change: telar's own release cache should not follow the seat's isolated `XDG_CACHE_HOME`. That decides where telar keeps its caches, so it is escalated rather than fixed in this record.

### `just check` fails inside a runtime seat's environment

A runtime turn's environment differs from a bb seat's in two ways that the telar test suite does not tolerate. Run from the builder seat's worktree with the turn's environment, `just check` failed on tests this record does not touch:

- `TMPDIR` is `seat-roots/<seat>/tmp`, 60 bytes on the installation. Tests take their directories from `tempfile`, which reads `TMPDIR`, so a test that binds a Unix socket there fails: `acp_turns::tests::a_reload_to_manual_mid_turn_still_collects_the_running_turn` panicked with `path must be shorter than SUN_LEN`.
- The host spawns the adapter with `TELAR_SEAT` set, and tests that run the `telar` binary inherit it. With `TMPDIR=/tmp`, `cli_configuration::tests::check_skips_install_warn_when_not_declared_in_fills` and two others failed with `TELAR_SEAT names instance telar, but the telar.config.ts found at /tmp/telar-check-warn-opt-in-… is instance demo (CONFIG_MISMATCH)`.

With both cleared, the whole suite passed:

```sh
env -u TELAR_SEAT -u TELAR_BIN TMPDIR=/tmp TMP=/tmp TEMP=/tmp just check; echo exit=$?
```

```text
exit=0
```

Every builder and verifier seat on the runtime hits this. A test that runs `telar` should clear `TELAR_SEAT`, and socket paths should not depend on the length of `TMPDIR`. Both are test fixes in telar, and they are escalated with the release-cache finding.

Fixed by #626 (telar 6.31.3). On `main` at 5d70fba9, the same builder seat ran `just check` with its runtime environment unchanged (`TELAR_SEAT` set, `TMPDIR` under its seat root), and it passed:

```text
exit=0
```

### The host stopped completing passes during an ACP turn

The host stalled twice after change 5, each time with ACP turns in flight, and the conductor session restarted it both times:

| Stall | Began (UTC) | Turns in flight | Restart (UTC) | Passes resumed (UTC) |
| --- | --- | --- | --- | --- |
| 1 | about 12 minutes before the first restart | an ACP builder turn | before 16:07 | after the restart |
| 2 | 16:07:34, right after the change 3b reload | five | 16:12:09 | 16:12:29, on the 30-minute config |

Both stalls began within 3 s of a config reload while runtime turns ran, and reloads with no turn running never stalled. The second restart cut the five turns in flight. During the second stall, `telar status` kept reporting the host `ok` for more than 4 minutes with no pass completed.

Turns already run off the host pass (telar 6.29.0) and a stalled adapter is torn down after the cancel grace (telar 6.30.0), so the config reload path still waits on running turns. A fix is ordered: a host pass never blocks on a running ACP turn. Until it runs on the installation, every host change is applied only with no runtime turn in flight, or together with a host restart, and change 3b caps every turn at 30 minutes.

Fixed by #627 (telar 6.31.3). On 6.31.3, change 8 reloaded the config at 19:26:05 UTC with a builder turn in flight, and the host kept completing passes every 1 to 3 seconds.

### An unanswered question leaves the inbox when the seat's next turn ends

Both of the builder's questions in Part 5 left the User's inbox without an answer. The second was in the inbox at 20:10:21 UTC and gone at 20:10:48 UTC, 31 seconds after it was asked. Between the two samples, the host woke the builder seat again with only its build debt and no unread message, and that turn (seq 16755, 20:10:30 to 20:10:41 UTC, `done`) ended. The User had not answered. The first question went the same way after the re-wake at 19:02 UTC.

Two things combine:

1. The host is meant to stop re-waking an asked seat until its work changes ([ADR 0072](../adr/0072-telar-ask-amends-the-verb-set.md), [Turn-mode runtime seats](../reference/host.md#turn-mode-runtime-seats)). Each time, the seat had marked a word read just before it asked, which changed the work digest the host compares, so the host woke it again.
2. When that next turn ended, the question left the inbox, although the User had not answered it.

An agent that asks the User after reading the word that prompted it, which is the normal order, therefore loses its question within one turn. This needs an engine change: a question stays in the inbox until it is answered or withdrawn, and a read recorded before the ask does not re-wake the seat. It is escalated, not fixed in this record.

### A turn cut by a host stop is not recorded

At the step-1 stop of [Part 9 P4](#part-9-p4-every-automated-role-on-the-runtime-2026-12-13), the 6.33.0 host stopped one second into a lead turn. The trail has no `work-recorded` row for that turn, and its model call (0.0633 USD at the configured rates) is not charged anywhere. The next turn on the same session did the work, so no debt was lost. Two earlier stops also cut a runtime turn ([Upgrade to telar 6.31.3 and guild v0.57.4](#upgrade-to-telar-6313-and-guild-v0574), [Changes 6 and 7 applied](#changes-6-and-7-applied)). Each later step records whether it stops the host with a turn in flight.

The likely cause is the host's supervisor, not telar. The host runs as a systemd user unit with `KillMode=control-group`. On `systemctl --user stop` or `restart`, systemd sends SIGTERM to every process in the unit at once, including each ACP adapter's process group, instead of only to `telar host`. The adapter dies beside the host, so the host cannot cancel, collect and record the turn ([Live-mode runtime seats](../reference/host.md#live-mode-runtime-seats)). The operator's P4 stops use `KillMode=mixed`, which sends SIGTERM to the host alone.

### `telar host --all` dies on SIGTERM

[Live-mode runtime seats](../reference/host.md#live-mode-runtime-seats) says that SIGTERM or SIGINT to `telar host` cancels in-flight turns, collects them, parks every open adapter and exits `0`, and that with `--all` the host holds every `host.lock` it took. Only the single-instance loop does this. `run_loop` in `crates/telar-cli/src/cli/lib/host_turns.rs` registers `StopRequest::on_signals()` and exits through `session.stop` when it is set. The `HostMode::Loop` branch of `cmd_host_all` in `crates/telar-cli/src/cli/lib/multi_host.rs` is a bare `loop` with no stop flag, so SIGTERM ends the process by its default action. The code is the same on `origin/main` after #642. On the installation, which runs `telar host --all` under systemd, a stop kills the host and leaves its live adapters to the supervisor. Every orderly restart in P4 (steps 3 and 5) waits on a fix to telar.
