# Query cache and host cost

`telar query` reuses a regenerable materialized cache at `$XDG_STATE_HOME/telar/<inst>/query-cache.sqlite`, opens read models through the engine checkpoint with batched temp-table inserts, and exposes bounded host pass telemetry from `$XDG_STATE_HOME/telar/<inst>/host-passes.sqlite` through the `host_passes` read-model table and the `host-cost` std view.

## Sub-features

- `query-parity`: cached and uncached `telar query` return identical rows across host and seat principals and parameter sets.
- `query-invalidate`: appending facts or replacing `trail.sqlite` with a different trail at the same sequence invalidates cached rows and prunes stale entries.
- `query-fallback`: corrupt or read-only `query-cache.sqlite` falls back silently to uncached execution with exit 0.
- `query-clock`: views reading `clock` or `host_passes` or calling volatile or date/time SQLite functions (`random`, `randomblob`, `datetime`, `date`, `time`, `julianday`, `strftime`, `unixepoch`, `timediff`, `CURRENT_TIMESTAMP`, etc.) bypass `query-cache.sqlite`.
- `query-timing`: `telar query vital-signs` completes in seconds on a trail the size of the archived trail (cold under 10s, warm under 1s on a release build).
- `host-passes`: `telar host --once` records pass telemetry under `$XDG_STATE_HOME/telar/<inst>/host-passes.sqlite` (capped at 5,000 newest rows) without mutating `trail.sqlite`.
- `host-cost`: the `host-cost` std view summarizes `host_passes` by hour, refreshes immediately after each host pass (including after regenerating `host-passes.sqlite`), and supports `--since`.

## How to get to it (user POV)

- Run `telar host --once` in an installation directory to record pass telemetry and checkpoint state, then run `telar query <view> --json` twice to observe cold and warm cache execution and `telar query host-cost --since 24h` to inspect pass costs.

## Driving it with verify.sh

Preconditions: baseline (`verify.sh build` and `verify.sh new f6a`).

```sh
S=.claude/skills/verify/scripts/verify.sh
$S installation "$RUN" h host.scenario.json
$S in "$RUN" h init init ./installation.mjs
$S configure "$RUN" h host.settings.js
$S in "$RUN" h host1 host --once
sqlite3 "$SCRATCH"/xdg-state/telar/*/host-passes.sqlite 'select count(*)>0, max(duration_ms)>=0 from host_passes'
ls "$SCRATCH"/xdg-state/telar/*/host-passes.sqlite
$S in "$RUN" h replay replay | grep REPLAY_OK
```

Note: `verify.sh` appends `exit=0` as its final line, so check replay with `| grep REPLAY_OK` rather than `| tail -1`.

## Archived-scale timing benchmark (release build)

When `TELAR_ARCHIVED_TRAIL` and `TELAR_ARCHIVED_CONFIG_DIR` are not pre-provisioned in the environment, build the release binary with an explicit `CARGO_TARGET_DIR`, generate a replay-verified 44,004-entry archived-scale fixture with a `vital-signs` view (exercising `facts`, `cases`, `debts`, `json_extract`, and `ROW_NUMBER()`), and time cold and warm runs:

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --locked -p telar-cli
BENCH=$(mktemp -d)
export XDG_CONFIG_HOME="$BENCH/xdg-config" XDG_DATA_HOME="$BENCH/xdg-data" XDG_STATE_HOME="$BENCH/xdg-state"
export TELAR_ARCHIVED_CONFIG_DIR="$BENCH/team"
export TELAR_ARCHIVED_TRAIL="$XDG_DATA_HOME/telar/archived/trail.sqlite"
BIN="$CARGO_TARGET_DIR/release/telar"
mkdir -p "$TELAR_ARCHIVED_CONFIG_DIR"
cat > "$TELAR_ARCHIVED_CONFIG_DIR/installation.ts" <<'EOF'
import { answer, contract, defineInstallation, defineView, installation, protocol, role, step, t, type InstallationConfigBase } from "telar/spec";
const anyRow = { "~standard": { version: 1 as const, vendor: "bench", validate: (v: unknown) => ({ value: v as Record<string, unknown> }) } };
const vitalSigns = defineView({
  name: "vital-signs",
  summary: "Archived-scale vital-signs benchmark",
  sql: `WITH opened AS (
    SELECT case_id, at_ms, ROW_NUMBER() OVER (PARTITION BY case_id ORDER BY seq ASC) AS rn
    FROM facts WHERE kind = 'case-opened'
  )
  SELECT 'works' AS family, 'open-cases' AS measure, COUNT(*) AS value,
         COALESCE(MAX(o.at_ms), 0) AS at
  FROM cases c LEFT JOIN opened o ON o.case_id = c.id AND o.rn = 1
  UNION ALL
  SELECT 'arrives' AS family, 'waiting-debts' AS measure, COUNT(*) AS value,
         COALESCE(MAX(f.at_ms), 0) AS at
  FROM debts d LEFT JOIN facts f ON f.case_id = d.case_id WHERE d.waiting = 1`,
  row: anyRow,
  columns: { family: "enum", measure: "title", value: "count", at: "time" },
  show: ["measure", "value", "at"],
});
const worker = role("worker", { view: "all" });
const done = contract("done", { note: t.string() });
const job = protocol("job", {
  states: ["open", "done"], start: "open", final: ["done"], data: { title: t.string() },
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, done)], then: [] })],
});
interface ArchivedCfg extends InstallationConfigBase {
  readonly initialCases?: readonly { readonly kind: "open"; readonly protocol: "job"; readonly data: { readonly title: string } }[];
}
export const archived = defineInstallation<"archived", ArchivedCfg>({
  name: "archived",
  config: (s) => s,
  spec: () => installation({ name: "archived", roles: [worker], classes: [], root: job, protocols: [job], roster: { seating: {}, bindings: { worker: { by: "all" } }, caps: {} } }),
  views: [vitalSigns],
});
export const { declare, call } = archived;
EOF
(cd "$TELAR_ARCHIVED_CONFIG_DIR" && "$BIN" init ./installation.ts)
cat > "$TELAR_ARCHIVED_CONFIG_DIR/telar.config.ts" <<'EOF'
import { archived } from "./installation.ts";
export default archived.config({ name: "archived", initialCases: [{ kind: "open", protocol: "job", data: { title: "seed" } }], seating: { roles: { worker: { manual: true } } } });
EOF
(cd "$TELAR_ARCHIVED_CONFIG_DIR" && "$BIN" host --once)
python3 - "$TELAR_ARCHIVED_TRAIL" <<'EOF'
import json, sqlite3, sys
con = sqlite3.connect(sys.argv[1])
spec_ver, seat_id = con.execute("SELECT spec_version, json_extract(payload,'$.seat_id') FROM facts WHERE kind='seat-bound' LIMIT 1").fetchone()
base_seq, base_at = con.execute("SELECT MAX(seq), MAX(at_ms) FROM facts").fetchone()
cur = con.cursor()
cur.execute("BEGIN")
fid = base_seq + 1
at = base_at + 1000
for i in range(2, 14002):
    cid = f"c-{i:06d}"
    b = f"b-gen-{i:06d}"
    cur.execute("INSERT INTO facts (batch_id,id,at_ms,kind,case_id,spec_version,source,ref,method,payload) VALUES (?,?,?,?,?,?,?,?,?,?)",
        (b, f"f-{fid:06d}", at, "case-opened", cid, spec_ver, "engine", None, "open", json.dumps({"blind_case_bound": True, "case_id": cid, "data": {"title": f"case-{i}"}, "origin": {"kind": "external"}, "protocol": "job", "send_origin": True, "tracks_delivery": True})))
    fid += 1; at += 1
    if i <= 10001:
        b2 = f"bd-gen-{i:06d}"
        cur.execute("INSERT INTO facts (batch_id,id,at_ms,kind,case_id,spec_version,source,ref,method,payload) VALUES (?,?,?,?,?,?,?,?,?,?)",
            (b2, f"f-{fid:06d}", at, "answer-recorded", cid, spec_ver, "engine", None, "answer", json.dumps({"case_id": cid, "payload": {"note": "ok"}, "role": "worker", "seat_id": seat_id, "shape": "done"})))
        fid += 1
        cur.execute("INSERT INTO facts (batch_id,id,at_ms,kind,case_id,spec_version,source,ref,method,payload) VALUES (?,?,?,?,?,?,?,?,?,?)",
            (b2, f"f-{fid:06d}", at, "step-taken", cid, spec_ver, "engine", None, "step", json.dumps({"case_id": cid, "from": "open", "step": "finish", "to": "done", "visit": 1})))
        fid += 1
        cur.execute("INSERT INTO facts (batch_id,id,at_ms,kind,case_id,spec_version,source,ref,method,payload) VALUES (?,?,?,?,?,?,?,?,?,?)",
            (b2, f"f-{fid:06d}", at, "case-closed", cid, spec_ver, "engine", None, "close", json.dumps({"case_id": cid, "state": "done"})))
        fid += 1; at += 1
con.commit()
print("entries:", con.execute("SELECT COUNT(*) FROM facts").fetchone()[0])
EOF
(cd "$TELAR_ARCHIVED_CONFIG_DIR" && "$BIN" replay)
(cd "$TELAR_ARCHIVED_CONFIG_DIR" && XDG_STATE_HOME=$(mktemp -d) && export XDG_STATE_HOME && /usr/bin/time -f 'cold %es' "$BIN" query vital-signs --json > "$BENCH/cold.json" && /usr/bin/time -f 'warm %es' "$BIN" query vital-signs --json > "$BENCH/warm.json" && diff -u "$BENCH/cold.json" "$BENCH/warm.json" && ls "$XDG_STATE_HOME"/telar/*/query-cache.sqlite && python3 -c 'import glob, sqlite3, os; p = glob.glob(os.environ["XDG_STATE_HOME"] + "/telar/*/query-cache.sqlite")[0]; print("cache_rows:", sqlite3.connect(p).execute("SELECT COUNT(*) FROM query_cache").fetchone()[0])' && rm -rf "$XDG_STATE_HOME")
rm -rf "$BENCH"
```

Verify cache parity, invalidation, corrupt fallback, clock and volatile SQL bypass, checkpointed read model, batched inserts, retention, and `host-cost` via:

```sh
cargo nextest run --locked -p telar-store -p telar-cli query_cache_parity query_cache_invalidation query_cache_corrupt query_cache_clock_bypass query_cache_volatile read_model_checkpointed insert_rows_batched host_passes_retention host_cost_view
pnpm --dir packages/telar exec vitest run host-cost
```

## Gotchas

- `host-passes.sqlite` and `query-cache.sqlite` live under `$XDG_STATE_HOME`, never beside `trail.sqlite`, and `telar replay` never reads or writes either file.
- Views reading `clock` or `host_passes`, reading non-trail tables/pragmas, or calling any SQLite date/time or volatile function (`random`, `randomblob`, `datetime`, `date`, `time`, `julianday`, `strftime`, `unixepoch`, `timediff`, `CURRENT_TIMESTAMP`, etc.) never read or write `query-cache.sqlite`.
- Name any archived-scale benchmark trail only as the archived trail.
