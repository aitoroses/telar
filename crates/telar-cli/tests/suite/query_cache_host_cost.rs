#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    struct QueryFixture {
        root: Scratch,
        dir: PathBuf,
        config_home: PathBuf,
        data_home: PathBuf,
        state_home: PathBuf,
    }

    impl QueryFixture {
        fn new(tag: &str, titles: (&str, &str)) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            let config_home = root.join("xdg-config");
            let data_home = root.join("xdg-data");
            let state_home = root.join("xdg-state");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.ts"), INSTALLATION_TS).unwrap();
            let cfg = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{\n  name: \"acme\",\n  initialCases: [\n    {{ kind: \"open\", protocol: \"job\", data: {{ title: {:?} }} }},\n    {{ kind: \"open\", protocol: \"job\", data: {{ title: {:?} }} }},\n  ],\n  seating: {{ roles: {{ lead: {{ manual: true }}, worker: {{ manual: true }} }} }},\n}});\n",
                titles.0, titles.1
            );
            let fix = Self {
                root,
                dir,
                config_home,
                data_home,
                state_home,
            };
            fix.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .success();
            fs::write(fix.dir.join("telar.config.ts"), &cfg).unwrap();
            fix
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.root.join("home"))
                .env("XDG_CONFIG_HOME", &self.config_home)
                .env("XDG_DATA_HOME", &self.data_home)
                .env("XDG_STATE_HOME", &self.state_home);
            cmd
        }

        fn seat(&self, seat_id: &str) -> Command {
            let mut cmd = self.telar();
            cmd.env("TELAR_SEAT", format!("acme/{seat_id}"));
            cmd
        }

        fn state_dir(&self) -> PathBuf {
            self.state_home.join("telar").join("acme")
        }

        fn trail_path(&self) -> PathBuf {
            self.data_home
                .join("telar")
                .join("acme")
                .join("trail.sqlite")
        }

        fn query_cache_path(&self) -> PathBuf {
            self.state_dir().join("query-cache.sqlite")
        }

        fn host_passes_path(&self) -> PathBuf {
            self.state_dir().join("host-passes.sqlite")
        }

        fn query_json(&self, seat: Option<&str>, args: &[&str]) -> Value {
            let mut cmd = seat.map_or_else(|| self.telar(), |s| self.seat(s));
            let out = cmd
                .arg("query")
                .args(args)
                .arg("--json")
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();
            serde_json::from_slice(&out).unwrap()
        }

        fn answer_job(&self, seat_id: &str, case_id: &str, note: &str) {
            let ans = self.root.join(format!("ans-{case_id}.json"));
            fs::write(&ans, json!({ "note": note }).to_string()).unwrap();
            self.seat(seat_id)
                .args(["answer", case_id, ans.to_str().unwrap()])
                .assert()
                .success();
        }
    }

    const INSTALLATION_TS: &str = r#"
import {
  answer,
  contract,
  defineInstallation,
  defineView,
  installation,
  protocol,
  role,
  step,
  t,
  type InstallationConfigBase,
  type StandardSchema,
  type ViewRowSchema,
} from "telar/spec";
import { hostCost } from "telar/std";

const nonEmpty: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (v) =>
      typeof v === "string" && v.length > 0
        ? { value: v }
        : { issues: [{ message: "expected non-empty string" }] },
  },
};

const anyRow: ViewRowSchema<Record<string, unknown>> = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (v) =>
      typeof v === "object" && v !== null && !Array.isArray(v)
        ? { value: v as Record<string, unknown> }
        : { issues: [{ message: "expected object" }] },
  },
};

const casesByState = defineView({
  name: "cases-by-state",
  summary: "Cases in one state",
  args: { state: { schema: nonEmpty, description: "state name" } },
  sql: "SELECT id, state, json_extract(data, '$.title') AS title FROM cases WHERE state = :state ORDER BY id",
  row: anyRow,
  columns: { id: "case", state: "state", title: "title" },
  show: ["id", "state", "title"],
  examples: ["telar query cases-by-state open"],
});

const clockNow = defineView({
  name: "clock-now",
  summary: "Current read-model clock",
  sql: "SELECT 'now' AS id, now_ms AS nowMs FROM clock",
  row: anyRow,
  columns: { id: "id", nowMs: "count" },
  show: ["id", "nowMs"],
  examples: ["telar query clock-now"],
});

const randomSample = defineView({
  name: "random-sample",
  summary: "Random hex bytes",
  sql: "SELECT hex(randomblob(16)) AS sample",
  row: anyRow,
  columns: { sample: "id" },
  show: ["sample"],
  examples: ["telar query random-sample"],
});

const randomInt = defineView({
  name: "random-int",
  summary: "Random integer",
  sql: "SELECT 'r' AS id, random() AS value",
  row: anyRow,
  columns: { id: "id", value: "count" },
  show: ["id", "value"],
  examples: ["telar query random-int"],
});

const sqliteNow = defineView({
  name: "sqlite-now",
  summary: "SQLite datetime now",
  sql: "SELECT datetime('now') AS ts",
  row: anyRow,
  columns: { ts: "id" },
  show: ["ts"],
  examples: ["telar query sqlite-now"],
});

const sqliteCurrentTs = defineView({
  name: "sqlite-current-ts",
  summary: "SQLite CURRENT_TIMESTAMP",
  sql: "SELECT CURRENT_TIMESTAMP AS ts",
  row: anyRow,
  columns: { ts: "id" },
  show: ["ts"],
  examples: ["telar query sqlite-current-ts"],
});

const sqliteDtArg = defineView({
  name: "sqlite-dt-arg",
  summary: "SQLite datetime on argument",
  args: { when: { schema: nonEmpty, description: "time input" } },
  sql: "SELECT datetime(:when) AS ts",
  row: anyRow,
  columns: { ts: "id" },
  show: ["ts"],
  examples: ["telar query sqlite-dt-arg 2026-01-01T00:00:00Z"],
});

const sqliteDtFromData = defineView({
  name: "sqlite-dt-data",
  summary: "SQLite datetime evaluated on trail case data",
  sql: "SELECT id, datetime(json_extract(data, '$.title')) AS ts FROM cases ORDER BY id",
  row: anyRow,
  columns: { id: "id", ts: "text" },
  show: ["id", "ts"],
  examples: ["telar query sqlite-dt-data"],
});

const sqliteSubsec = defineView({
  name: "sqlite-subsec",
  summary: "SQLite datetime subsec shorthand",
  sql: "SELECT datetime('subsec') AS ts",
  row: anyRow,
  columns: { ts: "id" },
  show: ["ts"],
  examples: ["telar query sqlite-subsec"],
});

const sqliteJulianPure = defineView({
  name: "sqlite-julian-pure",
  summary: "Deterministic julianday conversion",
  sql: "SELECT id, CAST(ROUND((julianday('2026-01-01T00:00:00Z') - 2440587.5) * 86400000) AS INTEGER) AS ms FROM cases ORDER BY id",
  row: anyRow,
  columns: { id: "id", ms: "count" },
  show: ["id", "ms"],
  examples: ["telar query sqlite-julian-pure"],
});

const lead = role("lead", { view: "all" });
const worker = role("worker", { view: "blind" });
const doneShape = contract("done-shape", { note: t.string() });
const job = protocol("job", {
  states: ["open", "review", "done"],
  start: "open",
  final: ["done"],
  data: { title: t.string() },
  steps: [
    step("submit", {
      from: "open",
      to: "review",
      needs: [answer(worker, doneShape)],
      then: [],
    }),
    step("approve", {
      from: "review",
      to: "done",
      needs: [answer(lead, doneShape)],
      then: [],
    }),
  ],
});

interface AcmeCfg extends InstallationConfigBase {
  readonly initialCases?: readonly {
    readonly kind: "open";
    readonly protocol: "job";
    readonly data: { readonly title: string };
  }[];
}

export const acme = defineInstallation<"acme", AcmeCfg>({
  name: "acme",
  config: (settings) => settings,
  spec: () =>
    installation({
      name: "acme",
      roles: [lead, worker],
      classes: [],
      root: job,
      protocols: [job],
      roster: {
        seating: {},
        bindings: { lead: { by: "all" }, worker: { by: "case" } },
        caps: {},
      },
    }),
  views: [
    casesByState,
    clockNow,
    randomSample,
    randomInt,
    sqliteNow,
    sqliteCurrentTs,
    sqliteDtArg,
    sqliteDtFromData,
    sqliteSubsec,
    sqliteJulianPure,
    hostCost,
  ],
});
export const { declare, call } = acme;
"#;

    fn cache_row_count(fix: &QueryFixture) -> i64 {
        let conn = Connection::open(fix.query_cache_path()).unwrap();
        conn.query_row("SELECT COUNT(*) FROM query_cache", [], |row| row.get(0))
            .unwrap()
    }

    type QueryCombo<'a> = (Option<&'a str>, &'a [&'a str]);

    fn json_i64(value: &Value) -> i64 {
        serde_json::from_value(value.clone()).unwrap()
    }

    #[test]
    fn query_cache_parity_across_principals_and_params() {
        let fix = QueryFixture::new("qc-parity", ("alpha", "beta"));
        fix.telar().args(["host", "--once"]).assert().success();
        fix.answer_job("s-000001", "c-000001", "submitted");
        fix.telar().args(["host", "--once"]).assert().success();

        let combos: &[QueryCombo<'_>] = &[
            (None, &["cases-by-state", "open"]),
            (None, &["cases-by-state", "review"]),
            (Some("s-000001"), &["cases-by-state", "review"]),
            (Some("s-000002"), &["cases-by-state", "open"]),
            (Some("s-000003"), &["cases-by-state", "open"]),
            (Some("s-000003"), &["cases-by-state", "review"]),
        ];
        let mut uncached = Vec::new();
        for (seat, args) in combos {
            drop(fs::remove_file(fix.query_cache_path()));
            uncached.push(fix.query_json(*seat, args)["rows"].clone());
        }
        drop(fs::remove_file(fix.query_cache_path()));
        for ((seat, args), expected) in combos.iter().zip(&uncached) {
            let miss = fix.query_json(*seat, args)["rows"].clone();
            let hit = fix.query_json(*seat, args)["rows"].clone();
            assert_eq!(&miss, expected, "miss parity {seat:?} {args:?}");
            assert_eq!(&hit, expected, "hit parity {seat:?} {args:?}");
        }
        assert_eq!(cache_row_count(&fix), 6);
        assert_eq!(uncached[0].as_array().unwrap().len(), 1);
        assert_eq!(uncached[2].as_array().unwrap().len(), 1);
        assert_eq!(uncached[3][0]["id"], json!("c-000002"));
    }

    #[test]
    fn query_cache_invalidation_on_append_and_trail_replace() {
        let fix_a = QueryFixture::new("qc-inv-a", ("alpha", "beta"));
        fix_a.telar().args(["host", "--once"]).assert().success();
        let before = fix_a.query_json(None, &["cases-by-state", "open"])["rows"].clone();
        assert_eq!(before.as_array().unwrap().len(), 2);
        assert_eq!(cache_row_count(&fix_a), 1);

        fix_a.answer_job("s-000001", "c-000001", "moved");
        let after_append = fix_a.query_json(None, &["cases-by-state", "open"])["rows"].clone();
        assert_eq!(after_append.as_array().unwrap().len(), 1);
        assert_eq!(after_append[0]["title"], json!("beta"));
        assert_eq!(cache_row_count(&fix_a), 1);

        let fix_b = QueryFixture::new("qc-inv-b", ("gamma", "delta"));
        fix_b.telar().args(["host", "--once"]).assert().success();
        fix_b.answer_job("s-000001", "c-000001", "moved-b");
        fs::copy(fix_b.trail_path(), fix_a.trail_path()).unwrap();
        let after_replace = fix_a.query_json(None, &["cases-by-state", "open"])["rows"].clone();
        assert_eq!(after_replace.as_array().unwrap().len(), 1);
        assert_eq!(after_replace[0]["title"], json!("delta"));
    }

    #[test]
    fn query_cache_corrupt_and_readonly_fallback() {
        let fix = QueryFixture::new("qc-corrupt", ("alpha", "beta"));
        fix.telar().args(["host", "--once"]).assert().success();
        let expected = fix.query_json(None, &["cases-by-state", "open"])["rows"].clone();

        fs::write(fix.query_cache_path(), b"not a sqlite file").unwrap();
        assert_eq!(
            fix.query_json(None, &["cases-by-state", "open"])["rows"],
            expected
        );

        fs::remove_file(fix.query_cache_path()).unwrap();
        let conn = Connection::open(fix.query_cache_path()).unwrap();
        conn.execute_batch(
            "CREATE TABLE query_cache (cache_key TEXT PRIMARY KEY NOT NULL, trail_head_seq INTEGER NOT NULL, created_at_ms INTEGER NOT NULL, rows_json TEXT NOT NULL) STRICT;",
        )
        .unwrap();
        drop(conn);
        #[cfg(unix)]
        fs::set_permissions(fix.query_cache_path(), fs::Permissions::from_mode(0o444)).unwrap();
        let ro_rows = fix.query_json(None, &["cases-by-state", "open"])["rows"].clone();
        #[cfg(unix)]
        fs::set_permissions(fix.query_cache_path(), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(ro_rows, expected);
    }

    fn sum_field(rows: &[Value], field: &str) -> i64 {
        rows.iter().map(|row| json_i64(&row[field])).sum()
    }

    #[test]
    fn query_cache_clock_bypass() {
        let fix = QueryFixture::new("qc-clock", ("alpha", "beta"));
        fix.telar().args(["host", "--once"]).assert().success();
        drop(fs::remove_file(fix.query_cache_path()));
        let first = json_i64(&fix.query_json(None, &["clock-now"])["rows"][0]["nowMs"]);
        assert!(!fix.query_cache_path().exists());
        let second = json_i64(&fix.query_json(None, &["clock-now"])["rows"][0]["nowMs"]);
        assert!(!fix.query_cache_path().exists());
        assert!(second >= first);
    }

    #[test]
    fn query_cache_volatile_and_datetime_sql_bypass() {
        let fix = QueryFixture::new("qc-volatile", ("now", "2026-01-01T00:00:00Z"));
        fix.telar().args(["host", "--once"]).assert().success();
        drop(fs::remove_file(fix.query_cache_path()));

        let s1 = fix.query_json(None, &["random-sample"])["rows"][0]["sample"].clone();
        let s2 = fix.query_json(None, &["random-sample"])["rows"][0]["sample"].clone();
        assert_ne!(s1, s2);
        assert!(!fix.query_cache_path().exists());

        for args in [
            &["random-int"][..],
            &["sqlite-now"][..],
            &["sqlite-subsec"][..],
            &["sqlite-current-ts"][..],
            &["sqlite-dt-arg", "now"][..],
            &["sqlite-dt-arg", "2026-01-01T00:00:00Z"][..],
            &["sqlite-dt-data"][..],
            &["sqlite-julian-pure"][..],
        ] {
            let rows = fix.query_json(None, args)["rows"].clone();
            assert!(!rows.as_array().unwrap().is_empty(), "view {args:?}");
            assert!(!fix.query_cache_path().exists(), "view {args:?} cached");
        }

        let dt_rows = fix.query_json(None, &["sqlite-dt-data"])["rows"].clone();
        assert_eq!(dt_rows.as_array().unwrap().len(), 2);
        assert!(dt_rows[0]["ts"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(dt_rows[1]["ts"], json!("2026-01-01 00:00:00"));
        assert!(!fix.query_cache_path().exists());

        let cached = fix.query_json(None, &["cases-by-state", "open"])["rows"].clone();
        assert_eq!(cache_row_count(&fix), 1);
        assert_eq!(
            cached,
            fix.query_json(None, &["cases-by-state", "open"])["rows"]
        );
    }

    #[test]
    fn host_passes_retention_and_lazy_loading() {
        let fix = QueryFixture::new("hp-retain", ("alpha", "beta"));
        fix.telar().args(["host", "--once"]).assert().success();
        assert!(fix.host_passes_path().exists());
        assert!(!fix.data_home.join("telar/acme/host-passes.sqlite").exists());
        let replay = fix.telar().arg("replay").assert().success();
        let replay_out = String::from_utf8(replay.get_output().stdout.clone()).unwrap();
        assert!(replay_out.starts_with("REPLAY_OK "), "{replay_out}");

        let conn = Connection::open(fix.host_passes_path()).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for i in 0..5_020_i64 {
            tx.execute(
                "INSERT INTO host_passes (at_ms, duration_ms, facts_replayed, runner_spawns, trail_head_seq) VALUES (?1, 1, 0, 0, 1)",
                [1_796_800_000_000_i64 + i],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        drop(conn);

        fix.telar().args(["host", "--once"]).assert().success();
        let conn = Connection::open(fix.host_passes_path()).unwrap();
        let (count, min_seq): (i64, i64) = conn
            .query_row("SELECT COUNT(*), MIN(seq) FROM host_passes", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        drop(conn);
        assert_eq!(count, 5_000);
        assert!(
            min_seq > 20,
            "expected oldest rows pruned, min_seq={min_seq}"
        );

        fs::write(fix.host_passes_path(), b"corrupt-host-passes").unwrap();
        drop(fs::remove_file(fix.query_cache_path()));
        let non_hp = fix.query_json(None, &["cases-by-state", "open"]);
        assert_eq!(non_hp["rows"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn host_cost_view_reads_fresh_passes_and_supports_since() {
        let fix = QueryFixture::new("hp-view", ("alpha", "beta"));
        fix.telar().arg("check").assert().success();
        fix.telar().args(["host", "--once"]).assert().success();

        let first = fix.query_json(None, &["host-cost"]);
        let rows1 = first["rows"].as_array().unwrap();
        assert_eq!(sum_field(rows1, "passes"), 1);
        assert!(sum_field(rows1, "totalDurationMs") >= 0);

        fix.telar().args(["host", "--once"]).assert().success();
        let second = fix.query_json(None, &["host-cost"]);
        let rows2 = second["rows"].as_array().unwrap();
        assert_eq!(sum_field(rows2, "passes"), 2);
        assert!(sum_field(rows2, "idlePasses") >= 1);

        let since = fix.query_json(None, &["host-cost", "--since", "1h"]);
        assert_eq!(sum_field(since["rows"].as_array().unwrap(), "passes"), 2);

        let blind = fix.query_json(Some("s-000001"), &["host-cost"]);
        assert_eq!(blind["rows"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn host_cost_view_fixed_buckets_and_regeneration_bypass_stale_cache() {
        let fix = QueryFixture::new("hp-regen", ("alpha", "beta"));
        fix.telar().args(["host", "--once"]).assert().success();
        drop(fix.query_json(None, &["cases-by-state", "open"]));
        assert_eq!(cache_row_count(&fix), 1);

        let conn = Connection::open(fix.host_passes_path()).unwrap();
        conn.execute_batch(
            "DELETE FROM host_passes;
             INSERT INTO host_passes (at_ms, duration_ms, facts_replayed, runner_spawns, trail_head_seq) VALUES
               (1768039500000, 100, 2, 1, 5),
               (1768041300000, 300, 0, 0, 5),
               (1768046700000, 123456, 0, 0, 5);",
        )
        .unwrap();
        drop(conn);

        let all = fix.query_json(None, &["host-cost"]);
        let rows = all["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["window"], json!("2026-01-10T12:00Z"));
        assert_eq!(rows[0]["totalDurationMs"], json!(123_456));
        assert_eq!(rows[1]["window"], json!("2026-01-10T10:00Z"));
        assert_eq!(rows[1]["passes"], json!(2));
        assert_eq!(rows[1]["idlePasses"], json!(1));
        assert_eq!(rows[1]["avgDurationMs"], json!(200));

        let cutoff = fix.query_json(None, &["host-cost", "--since", "2026-01-10T11:00:00Z"]);
        assert_eq!(cutoff["rows"].as_array().unwrap().len(), 1);
        assert_eq!(cutoff["rows"][0]["window"], json!("2026-01-10T12:00Z"));

        fs::remove_file(fix.host_passes_path()).unwrap();
        fix.telar().args(["host", "--once"]).assert().success();
        let regen = fix.query_json(None, &["host-cost"]);
        let regen_rows = regen["rows"].as_array().unwrap();
        assert_eq!(sum_field(regen_rows, "passes"), 1);
        assert_ne!(sum_field(regen_rows, "totalDurationMs"), 123_456);
        assert_eq!(cache_row_count(&fix), 1);
    }
}
