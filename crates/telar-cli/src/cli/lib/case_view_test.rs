use core::cell::{Cell, RefCell};
use telar_core::world::TimestampMs;

#[derive(Default, Clone)]
struct CaseCounters {
    trail_opens: u64,
    checkpoint_restores: u64,
    case_rows: usize,
    status_sql_stmts: u64,
    completion_sql_stmts: u64,
    facts_replayed: u64,
    section_stats: Vec<(i64, i64)>,
}

thread_local! {
    static COUNTERS: RefCell<CaseCounters> = RefCell::new(CaseCounters::default());
    static FIXED_NOW: Cell<Option<TimestampMs>> = const { Cell::new(None) };
}

pub(super) fn fixed_now() -> Option<TimestampMs> {
    FIXED_NOW.with(Cell::get)
}

pub(super) fn note_trail_open() {
    COUNTERS.with_borrow_mut(|s| s.trail_opens = s.trail_opens.saturating_add(1));
}

pub(super) fn note_checkpoint_restore() {
    COUNTERS.with_borrow_mut(|s| s.checkpoint_restores = s.checkpoint_restores.saturating_add(1));
}

pub(super) fn note_engine_replayed(replayed: u64) {
    COUNTERS.with_borrow_mut(|s| s.facts_replayed = s.facts_replayed.saturating_add(replayed));
}

pub(super) fn note_case_rows(rows: usize) {
    COUNTERS.with_borrow_mut(|s| s.case_rows = s.case_rows.saturating_add(rows));
}

pub(super) fn note_status_sql(stmts: u64) {
    COUNTERS.with_borrow_mut(|s| s.status_sql_stmts = s.status_sql_stmts.saturating_add(stmts));
}

pub(super) fn note_completion_sql(stmts: u64) {
    COUNTERS
        .with_borrow_mut(|s| s.completion_sql_stmts = s.completion_sql_stmts.saturating_add(stmts));
}

pub(super) fn note_section_delta(before: (i64, i64), after: (i64, i64)) {
    COUNTERS.with(|c| {
        c.borrow_mut().section_stats.push((
            after.0.saturating_sub(before.0),
            after.1.saturating_sub(before.1),
        ));
    });
}

#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::case_view::{CaseCmd, CaseMode, PagerMode, cmd_case};
    use super::super::cases_view::{CasesCmd, cmd_cases};
    use super::super::completion::{
        CompletionStats, cases_with_prefix_env_stats, completion_vocab_in, seats_in, waiting_on_in,
    };
    use super::super::config_update::cmd_update;
    use super::super::draft::{OpenedTrail, TrailMode, open_trail_from};
    use super::super::home::{CliEnv, ENGINE_CHECKPOINT, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use super::super::plugins::InstallationSource;
    use super::super::query::{SectionTarget, evaluate_sections};
    use super::super::release::CachePolicy;
    use super::super::show::{ShowArgs, cmd_show};
    use super::super::status_view::{CheckMode, StatusCmd, StatusScope, cmd_status};
    use super::super::watch::WatchMode;
    use super::{COUNTERS, CaseCounters, FIXED_NOW};
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::{fs, io};
    use telar_core::case::{ASK_INPUT, DebtSubject, REPLY_INPUT};
    use telar_core::protocol::{
        CaseId, DataMap, NamespacedName, NonEmptyString, ProtocolName, RoleName, sha256_hex,
    };
    use telar_core::seat::{Principal, SeatId, SeatKey};
    use telar_core::trail::{
        ExtensionObservation, ExtensionPoint, InputDigest, StepIndex, WaitTarget, Work, WorkOutcome,
    };
    use telar_core::world::{Clock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;
    use telar_view::build::ShowMode;
    use telar_view::build::{CasesFilter, InstanceVocab, ListLayout, PhaseFilter, StoryMode};
    use telar_view::layout::Toggle;

    fn test_env(root: &Path, seat: Option<&str>) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: seat.map(str::to_owned),
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    fn section_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "sec-open",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "display": {
                        "sections": [
                            {"view": "sec-rm", "args": {"c": "$case"}},
                            {"view": "sec-facts", "args": {"c": "$case"}},
                            {"view": "sec-rowid", "args": {"c": "$case"}},
                            {"view": "sec-union", "args": {"c": "$case"}}
                        ]
                    },
                    "steps": [{"name": "finish", "from": "open", "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn section_module() -> String {
        let spec = section_spec();
        format!(
            r#"import {{ defineInstallation, defineView }} from "telar/spec";
const any = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => ({{ value: v }}) }} }};
const nonEmpty = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => (typeof v === "string" && v.length > 0 ? {{ value: v }} : {{ issues: [{{ message: "required" }}] }}) }} }};
const views = [
  defineView({{ name: "sec-rm", summary: "Read model section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT :c AS id, COUNT(*) AS total FROM cases", row: any, columns: {{ id: "id", total: "count" }}, show: ["id", "total"] }}),
  defineView({{ name: "sec-facts", summary: "Facts section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT seq, kind FROM facts WHERE case_id = :c ORDER BY seq ASC", row: any, columns: {{ seq: "id", kind: "text" }}, show: ["seq", "kind"] }}),
  defineView({{ name: "sec-rowid", summary: "Rowid section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT rowid, kind FROM facts WHERE case_id = :c ORDER BY rowid ASC", row: any, columns: {{ seq: "id", kind: "text" }}, show: ["seq", "kind"] }}),
  defineView({{ name: "sec-union", summary: "Compound star section", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT * FROM facts WHERE case_id = :c UNION ALL SELECT 0, 'b', 'i', 0, 'sentinel', 'x', 'v', 's', NULL, 'm', '{{}}'", row: any, columns: {{ seq: "id", batch_id: "id", id: "id", at_ms: "count", kind: "text", case_id: "id", spec_version: "text", source: "text", ref: "text", method: "text", payload: "text" }}, show: ["seq", "kind"] }}),
];
export const demo = defineInstallation({{ name: "sec-open", spec: () => ({spec}), views }});
export {{ demo as "sec-open" }};
export const declare = demo.declare;
export const call = demo.call;
"#
        )
    }

    fn setup_section_home(tag: &str, cases: usize) -> (telar_scratch::Scratch, InstallationHome) {
        let root = scratch(tag).unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"sec-open\", seating: { roles: { lead: { manual: true } } } });\n";
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        fs::write(team.join("installation.mjs"), section_module()).unwrap();
        let env = test_env(&root, None);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("sec-open", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut opened =
            open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let work = ProtocolName::new("work").unwrap();
        for _ in 0..cases {
            opened.engine.open_case(&work, DataMap::new()).unwrap();
        }
        opened.commit().unwrap();
        drop(opened);
        let mut session = HostSession::from_loaded(team, loaded, home, None);
        session.run_pass(&mut err).unwrap();
        session.close(&mut err).unwrap();
        let home = InstallationHome::resolve("sec-open", &env).unwrap();
        (root, home)
    }

    fn run_counted(
        root: &Path,
        seat: Option<&str>,
        format: Format,
        run: impl FnOnce(&CliEnv, &mut Streams<'_, Vec<u8>, Vec<u8>>) -> io::Result<ExitCode>,
    ) -> (String, CaseCounters) {
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let env = test_env(root, seat);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format,
        };
        let code = run(&env, &mut streams).unwrap();
        let stderr = String::from_utf8_lossy(&err);
        assert_eq!(code, ExitCode::SUCCESS, "stderr: {stderr}");
        let counters = COUNTERS.with(|c| c.borrow().clone());
        (String::from_utf8(out).unwrap(), counters)
    }

    fn run_counted_case(root: &Path, seat: Option<&str>, cid: &str) -> (Value, CaseCounters) {
        let cmd = CaseCmd {
            query: vec![cid.to_owned()],
            mode: CaseMode::Summary,
            fields: Vec::new(),
            pager: PagerMode::Never,
            watch: WatchMode::Once,
            format: Format::Json,
        };
        let (out, counts) =
            run_counted(root, seat, Format::Json, |env, io| cmd_case(&cmd, env, io));
        (serde_json::from_str(&out).unwrap(), counts)
    }

    fn assert_show_sections(root: &Path, small_doc: &Value) {
        use ShowMode::{Compact, Full};
        let seat = Some("sec-open/s-000001");
        for (mode, misses) in [(Compact, 4 * 4), (Full, 0), (Compact, 0)] {
            let cmd = ShowArgs::Show {
                seat: None,
                fields: vec![],
                mode,
                pager: PagerMode::Never,
                watch: WatchMode::Once,
                format: Format::Json,
            };
            let (out, counts) =
                run_counted(root, seat, Format::Json, |env, io| cmd_show(&cmd, env, io));
            let doc: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(doc["debts"][0]["sections"], small_doc["sections"]);
            assert_eq!(counts.trail_opens, 1);
            assert_eq!(counts.checkpoint_restores, 1);
            assert_eq!(counts.facts_replayed, 0);
            assert_eq!(counts.section_stats.len(), misses);
        }
    }

    #[test]
    fn warm_seat_cli_facts_section_opens_once_and_stays_constant_across_sizes() {
        let (small_root, _) = setup_section_home("cli-f1-counted-small", 5);
        let (large_root, large_home) = setup_section_home("cli-f1-counted-large", 100);

        let (small_doc, small_c) =
            run_counted_case(&small_root, Some("sec-open/s-000001"), "c-000001");
        let (large_doc, large_c) =
            run_counted_case(&large_root, Some("sec-open/s-000001"), "c-000001");

        assert_show_sections(&small_root, &small_doc);
        let (host_doc, host) = run_counted_case(&small_root, None, "c-000001");
        assert_eq!(host.section_stats.len(), 4);
        assert_eq!(small_doc["sections"], host_doc["sections"]);
        assert_eq!(small_doc["sections"][0]["rows"][0]["total"], json!(5));
        assert_eq!(large_doc["sections"][0]["rows"][0]["total"], json!(100));
        assert_eq!(
            small_doc["sections"][2]["rows"][0]["kind"],
            json!("case-opened")
        );
        assert_eq!(
            small_doc["sections"][2]["rows"][0]["seq"],
            small_doc["sections"][1]["rows"][0]["seq"]
        );

        assert_eq!((small_c.trail_opens, large_c.trail_opens), (1, 1));
        assert_eq!((small_c.facts_replayed, large_c.facts_replayed), (0, 0));
        assert_eq!((small_c.case_rows, large_c.case_rows), (1, 1));
        assert_eq!(small_c.section_stats.len(), 4);
        assert_eq!(large_c.section_stats.len(), 4);
        let union = small_doc["sections"][3]["rows"].as_array().unwrap();
        assert_eq!(union.len(), 2);
        assert_eq!(union[1]["kind"], json!("sentinel"));

        for idx in [1, 2] {
            let (s_vm, s_scan) = small_c.section_stats[idx];
            let (l_vm, l_scan) = large_c.section_stats[idx];
            assert_eq!((s_scan, l_scan), (0, 0));
            assert!(
                l_vm <= s_vm.saturating_add(30),
                "section {idx} VM steps grew with unrelated visible cases: small={s_vm}, large={l_vm}"
            );
        }

        assert_rejected_checkpoints_open_once(&large_root, &large_home);
    }

    fn assert_rejected_checkpoints_open_once(root: &Path, home: &InstallationHome) {
        let ckpt_path = home.state_dir.join(ENGINE_CHECKPOINT);
        let raw = fs::read_to_string(&ckpt_path).unwrap();
        for mutate_version in [true, false] {
            let mut v: Value = serde_json::from_str(&raw).unwrap();
            if mutate_version {
                v["format_version"] = json!(1);
            } else {
                v["body_digest"] = json!("0".repeat(64));
            }
            fs::write(&ckpt_path, serde_json::to_string(&v).unwrap()).unwrap();
            let (fb_doc, fb_c) = run_counted_case(root, Some("sec-open/s-000001"), "c-000001");
            assert_eq!(fb_c.trail_opens, 1);
            assert!(fb_c.facts_replayed > 0);
            assert_eq!(
                fb_doc["sections"][1]["rows"][0]["kind"],
                json!("case-opened")
            );
        }
    }

    #[test]
    fn sections_reuse_already_opened_store_without_second_trail_open() {
        let (_root, home) = setup_section_home("cli-single-open-sections", 10);
        let opened = open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
        assert_eq!(opened.engine.facts_replayed(), 0);
        let trail = home.share_dir.join("trail.sqlite");
        fs::remove_file(&trail).unwrap();
        for suffix in ["-wal", "-shm"] {
            let sidecar = home.share_dir.join(format!("trail.sqlite{suffix}"));
            if sidecar.exists() {
                fs::remove_file(sidecar).unwrap();
            }
        }
        assert!(!trail.exists());

        let cid = CaseId::new("c-000001").unwrap();
        let snap = opened.engine.snapshot(&cid).unwrap();
        let secs = opened
            .engine
            .spec_for_case(&cid)
            .unwrap()
            .protocols()
            .get(snap.protocol())
            .unwrap()
            .display
            .as_ref()
            .unwrap()
            .sections
            .as_slice();
        let principal = Principal::Seat(SeatId::new("s-000001").unwrap());
        let target = [SectionTarget {
            case: snap,
            sections: secs,
        }];
        let mut docs = evaluate_sections(
            &home,
            &opened,
            &principal,
            (CachePolicy::ReadOnly, TimestampMs::new(1_796_947_205_000)),
            &target,
        )
        .unwrap();
        let case_docs = docs.remove(&cid).unwrap();
        assert_eq!(case_docs.len(), 4);
        assert_eq!(case_docs[0].rows[0]["total"], json!(10));
        assert_eq!(case_docs[1].rows[0]["kind"], json!("case-opened"));
        assert_eq!(case_docs[2].rows[0]["seq"], case_docs[1].rows[0]["seq"]);
        assert_eq!(case_docs[3].rows[1]["kind"], json!("sentinel"));
    }

    fn run_counted_cases(
        root: &Path,
        seat: Option<&str>,
        cmd: &CasesCmd,
    ) -> (String, CaseCounters) {
        run_counted(root, seat, cmd.format, |env, io| cmd_cases(cmd, env, io))
    }

    fn run_counted_status(
        root: &Path,
        seat: Option<&str>,
        cmd: &StatusCmd,
    ) -> (String, CaseCounters) {
        run_counted(root, seat, cmd.format, |env, io| cmd_status(cmd, env, io))
    }

    fn base_cases_cmd(phase: PhaseFilter, format: Format, waiting_on: Option<&str>) -> CasesCmd {
        CasesCmd {
            filter: CasesFilter {
                phase,
                since: None,
                protocol: None,
                state: None,
                waiting_on: waiting_on.map(str::to_owned),
                under: None,
                stuck: Toggle::Off,
                limit: None,
                layout: ListLayout::Tree,
                match_words: Vec::new(),
                fields: Vec::new(),
            },
            since_raw: None,
            fields: Vec::new(),
            wide: Toggle::Off,
            watch: WatchMode::Once,
            format,
        }
    }

    fn seed_closed_and_ask(home: &InstallationHome) {
        let mut opened =
            open_trail_from(home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let lead = SeatId::new("s-000001").unwrap();
        let c1 = CaseId::new("c-000001").unwrap();
        let adm = opened
            .engine
            .admit_answer(&c1, &lead, DebtSubject::State, &DataMap::new())
            .unwrap();
        drop(opened.engine.submit_answer(&lead, adm).unwrap());
        let name = NamespacedName::new("telar.ask").unwrap();
        let record_val = json!({
            "seat": "s-000001",
            "role": "lead",
            "cases": ["c-000002"],
            "question": "Need confirmation?",
            "askedAtMs": 1_796_947_200_000_i64,
        });
        let digest = InputDigest::from_call(&record_val, None).unwrap();
        let obs = ExtensionObservation::new(
            StepIndex::new(0).unwrap(),
            ExtensionPoint::Input(name.clone()),
            digest,
            BTreeMap::from([(name, record_val)]),
        )
        .unwrap();
        drop(
            opened
                .engine
                .record_extension_observation(obs, Some(String::from("s-000001")))
                .unwrap(),
        );
        opened.commit().unwrap();
    }

    fn with_fixed_now<R>(at: TimestampMs, f: impl FnOnce() -> R) -> R {
        struct Guard(Option<TimestampMs>);
        impl Drop for Guard {
            fn drop(&mut self) {
                FIXED_NOW.with(|c| c.set(self.0));
            }
        }
        let prev = FIXED_NOW.with(|c| c.replace(Some(at)));
        let _guard = Guard(prev);
        f()
    }

    fn assert_warm_authorization(root: &Path) {
        let env = test_env(root, Some("sec-open/s-000001"));
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        super::super::context::authorize_cross_instance(&env).unwrap();
        COUNTERS.with(|c| {
            let auth = c.borrow();
            assert_eq!(auth.checkpoint_restores, 1);
            assert_eq!(auth.facts_replayed, 0);
        });
    }

    fn status_specs() -> [StatusCmd; 2] {
        [Format::Json, Format::Text].map(|format| StatusCmd {
            scope: StatusScope::Single,
            all_cases: false,
            since_raw: Some(String::from("24h")),
            check: CheckMode::Normal,
            watch: WatchMode::Once,
            format,
        })
    }

    fn assert_delta_replay(root: &Path, home: &InstallationHome, saved_ckpt: &[u8]) {
        let ckpt = home.state_dir.join(ENGINE_CHECKPOINT);
        fs::write(&ckpt, saved_ckpt).unwrap();
        let mut rw = open_trail_from(home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        rw.engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        rw.engine.store().handle().commit_write().unwrap();
        drop(rw);
        fs::write(&ckpt, saved_ckpt).unwrap();

        let (delta_out, delta_c) = run_counted_cases(
            root,
            None,
            &base_cases_cmd(PhaseFilter::Open, Format::Json, None),
        );
        assert_eq!((delta_c.trail_opens, delta_c.facts_replayed), (1, 1));
        assert!(delta_out.contains("c-000061"));
    }

    type CasesSpec = (Option<&'static str>, CasesCmd);

    fn cases_parity_specs() -> [CasesSpec; 4] {
        [
            (None, base_cases_cmd(PhaseFilter::Open, Format::Json, None)),
            (None, base_cases_cmd(PhaseFilter::All, Format::Text, None)),
            (
                None,
                base_cases_cmd(PhaseFilter::Closed, Format::Json, None),
            ),
            (
                Some("sec-open/s-000001"),
                base_cases_cmd(PhaseFilter::Open, Format::Json, Some("me")),
            ),
        ]
    }

    #[test]
    fn cases_and_status_warm_zero_replay_delta_and_parity_with_cold_replay() {
        let (root, home) = setup_section_home("cli-f1c2-parity", 60);
        seed_closed_and_ask(&home);
        let ckpt = home.state_dir.join(ENGINE_CHECKPOINT);
        let saved_ckpt = fs::read(&ckpt).unwrap();
        let render_at = TimestampMs::new(1_800_000_061_500);
        let cases_specs = cases_parity_specs();
        let warm_cases: Vec<String> = with_fixed_now(render_at, || {
            cases_specs
                .iter()
                .map(|(seat, cmd)| {
                    let (out, c) = run_counted_cases(&root, *seat, cmd);
                    assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
                    out
                })
                .collect()
        });
        assert_warm_authorization(&root);
        let statuses = status_specs();
        let warm_status: Vec<String> = with_fixed_now(render_at, || {
            statuses
                .iter()
                .map(|cmd| {
                    let (out, c) = run_counted_status(&root, None, cmd);
                    assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
                    assert!(cmd.format != Format::Json || out.contains("Need confirmation?"));
                    out
                })
                .collect()
        });
        fs::remove_file(&ckpt).unwrap();
        with_fixed_now(render_at, || {
            for ((seat, cmd), expected) in cases_specs.iter().zip(&warm_cases) {
                let (cold_out, c) = run_counted_cases(&root, *seat, cmd);
                assert_eq!(c.trail_opens, 1);
                assert!(c.facts_replayed >= 60);
                assert_eq!(&cold_out, expected);
            }
            for (cmd, expected) in statuses.iter().zip(&warm_status) {
                let (cold_out, c) = run_counted_status(&root, None, cmd);
                assert_eq!(c.trail_opens, 1);
                assert!(c.facts_replayed >= 60);
                assert_eq!(&cold_out, expected);
            }
        });
        assert_delta_replay(&root, &home, &saved_ckpt);
    }

    fn seed_since_cases(home: &InstallationHome) -> (CaseId, CaseId, TimestampMs) {
        let mut rw = open_trail_from(home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let now_ms = rw.engine.clock().now_utc_ms().as_i64();
        rw.engine
            .clock_mut()
            .set(TimestampMs::new(now_ms.saturating_sub(48 * 3_600_000)));
        let c_old = rw
            .engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        rw.engine
            .clock_mut()
            .set(TimestampMs::new(now_ms.saturating_sub(60_000)));
        let c_new = rw
            .engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let lead = SeatId::new("s-000001").unwrap();
        rw.engine
            .record_wait(
                &c_old,
                &lead,
                vec![WaitTarget::Case {
                    case_id: c_new.clone(),
                }],
                None,
            )
            .unwrap();
        rw.commit().unwrap();
        (c_old, c_new, TimestampMs::new(now_ms))
    }

    #[test]
    fn cases_since_uses_latest_lifecycle_event_ignoring_post_step_activity() {
        let (root, home) = setup_section_home("cli-f1c2-since-lifecycle", 1);
        let (c_old, c_new, fixed) = seed_since_cases(&home);
        let mut cmd = base_cases_cmd(PhaseFilter::Open, Format::Json, None);
        cmd.since_raw = Some(String::from("24h"));
        let (warm_out, warm_c) = with_fixed_now(fixed, || run_counted_cases(&root, None, &cmd));
        assert_eq!((warm_c.trail_opens, warm_c.facts_replayed), (1, 0));
        let warm_json: Value = serde_json::from_str(&warm_out).unwrap();
        let rows = warm_json["rows"].as_array().unwrap();
        assert!(
            rows.iter()
                .any(|r| r["case"].as_str() == Some(c_new.as_str()))
        );
        assert!(
            !rows
                .iter()
                .any(|r| r["case"].as_str() == Some(c_old.as_str()))
        );
        fs::remove_file(home.state_dir.join(ENGINE_CHECKPOINT)).unwrap();
        let (cold_out, cold_c) = with_fixed_now(fixed, || run_counted_cases(&root, None, &cmd));
        assert_eq!(cold_c.trail_opens, 1);
        assert!(cold_c.facts_replayed > 0);
        assert_eq!(cold_out, warm_out);
    }

    #[test]
    fn orphaned_nonempty_wal_without_shm_stays_readonly_and_reads_new_case() {
        let (root, home) = setup_section_home("cli-f1c2-orphan-wal", 5);
        let mut rw =
            open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        rw.engine
            .store()
            .handle()
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        let opened = rw
            .engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        rw.commit().unwrap();
        let trail_path = home.share_dir.join("trail.sqlite");
        let wal_path = home.share_dir.join("trail.sqlite-wal");
        let (db_bytes, wal_bytes) = (fs::read(&trail_path).unwrap(), fs::read(&wal_path).unwrap());
        assert_ne!(wal_bytes.len(), 0);
        drop(rw);
        fs::write(&trail_path, &db_bytes).unwrap();
        fs::write(&wal_path, &wal_bytes).unwrap();
        let shm = home.share_dir.join("trail.sqlite-shm");
        if shm.exists() {
            fs::remove_file(&shm).unwrap();
        }
        let inspected =
            open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
        let db_paths: Vec<String> = inspected
            .engine
            .store()
            .handle()
            .query_rows("PRAGMA database_list", &[], |row| row.get(2))
            .unwrap();
        assert_eq!(db_paths, vec![String::new()]);
        assert!(inspected.engine.snapshot(&opened.case_id).is_some());
        drop(inspected);
        let (cases_out, c) = run_counted_cases(
            &root,
            None,
            &base_cases_cmd(PhaseFilter::Open, Format::Json, None),
        );
        assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
        assert!(cases_out.contains(opened.case_id.as_str()));
        assert!(!shm.exists());
        assert_eq!(fs::read(&trail_path).unwrap(), db_bytes);
        assert_eq!(fs::read(&wal_path).unwrap(), wal_bytes);
    }

    #[test]
    fn live_nonempty_wal_inspect_stays_on_disk_and_reads_new_case() {
        let (root, home) = setup_section_home("cli-f1c2-live-wal", 20);
        let mut rw =
            open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        rw.engine
            .store()
            .handle()
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        let opened = rw
            .engine
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        rw.commit().unwrap();
        assert!(home.share_dir.join("trail.sqlite-shm").exists());
        assert!(
            fs::metadata(home.share_dir.join("trail.sqlite-wal"))
                .unwrap()
                .len()
                > 0
        );

        let inspected =
            open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
        let db_paths: Vec<String> = inspected
            .engine
            .store()
            .handle()
            .query_rows("PRAGMA database_list", &[], |row| row.get(2))
            .unwrap();
        let expected = home.share_dir.join("trail.sqlite").canonicalize().unwrap();
        assert_eq!(db_paths, vec![expected.to_string_lossy().into_owned()]);
        assert!(inspected.engine.snapshot(&opened.case_id).is_some());
        drop(inspected);

        let (cases_out, c) = run_counted_cases(
            &root,
            None,
            &base_cases_cmd(PhaseFilter::Open, Format::Json, None),
        );
        assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
        assert!(cases_out.contains(opened.case_id.as_str()));
        drop(rw);
    }

    #[test]
    fn unmigrated_trail_story_stays_readonly_and_rw_restores_seat_closed_index() {
        let (root, home) = setup_section_home("cli-f1c2-unmigrated-idx", 5);
        let mut rw =
            open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let sid = SeatId::new("s-000001").unwrap();
        rw.engine.close_seat(&sid).unwrap();
        rw.commit().unwrap();
        drop(rw);

        let trail = home.share_dir.join("trail.sqlite");
        let conn = Connection::open(&trail).unwrap();
        conn.execute_batch("DROP INDEX idx_facts_seat_closed_seat_seq;")
            .unwrap();
        let has_index = |path: &Path| -> bool {
            let db = Connection::open(path).unwrap();
            let n: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_facts_seat_closed_seat_seq'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            n == 1
        };
        assert!(!has_index(&trail));

        let env = test_env(&root, None);
        let cmd = CaseCmd {
            query: vec![String::from("c-000001")],
            mode: CaseMode::Story(StoryMode::Folded),
            fields: Vec::new(),
            pager: PagerMode::Never,
            watch: WatchMode::Once,
            format: Format::Json,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Json,
        };
        assert_eq!(
            cmd_case(&cmd, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!has_index(&trail));

        let rw2 = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        rw2.commit().unwrap();
        drop(rw2);
        assert!(has_index(&trail));
    }

    fn make_work(id: &str, outcome: Option<WorkOutcome>) -> Work {
        Work {
            id: NonEmptyString::new(id).unwrap(),
            started_at: NonEmptyString::new("2026-12-12T00:00:00Z").unwrap(),
            ended_at: NonEmptyString::new("2026-12-12T00:00:01Z").unwrap(),
            evidence: None,
            cases: Vec::new(),
            outcome,
            profile: None,
            session: None,
        }
    }

    fn push_input(
        opened: &mut OpenedTrail,
        step: u64,
        input: &str,
        val: Value,
        by: String,
    ) -> String {
        let name = NamespacedName::new(input).unwrap();
        let digest = InputDigest::from_call(&val, None).unwrap();
        let (step, point) = (
            StepIndex::new(step).unwrap(),
            ExtensionPoint::Input(name.clone()),
        );
        let obs = ExtensionObservation::new(step, point, digest, BTreeMap::from([(name, val)]));
        let entry = opened
            .engine
            .record_extension_observation(obs.unwrap(), Some(by));
        entry.unwrap().id().as_str().to_owned()
    }

    fn push_ask_fact(
        opened: &mut OpenedTrail,
        step: u64,
        seat: &SeatId,
        q: &str,
        at: i64,
    ) -> String {
        let (s, cases) = (seat.as_str(), ["c-000001"]);
        let val =
            json!({"seat": s, "role": "lead", "cases": cases, "question": q, "askedAtMs": at});
        push_input(opened, step, ASK_INPUT, val, s.to_owned())
    }

    fn seed_cleared_and_open_asks(home: &InstallationHome, cleared_seats: usize) {
        let mut rw = open_trail_from(home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let role = RoleName::new("lead").unwrap();
        let key = SeatKey::Case {
            case_id: CaseId::new("c-000001").unwrap(),
        };
        let bind = |rw: &mut OpenedTrail| rw.engine.bind_seat(role.clone(), key.clone());
        let mut step = 0_u64;
        for idx in 0..cleared_seats {
            let sid = bind(&mut rw).unwrap().seat_id;
            let ask = push_ask_fact(&mut rw, step, &sid, &format!("cleared-{idx}"), 1_000);
            let reply = json!({"askId": ask, "seat": sid.as_str(), "answer": "go"});
            let by = format!("{REPLY_INPUT}:{ask}");
            push_input(&mut rw, step.saturating_add(1), REPLY_INPUT, reply, by);
            step = step.saturating_add(2);
        }
        let open_sid = bind(&mut rw).unwrap().seat_id;
        push_ask_fact(&mut rw, step, &open_sid, "open-survives-asked", 2_000);
        step = step.saturating_add(1);
        for (id, outcome) in [
            ("w-asked", WorkOutcome::Asked),
            ("w-done", WorkOutcome::Done),
        ] {
            let work = make_work(id, Some(outcome));
            rw.engine.record_work(&open_sid, work).unwrap();
        }
        let closed_sid = bind(&mut rw).unwrap().seat_id;
        push_ask_fact(&mut rw, step, &closed_sid, "closed-seat-ask", 3_000);
        rw.engine.close_seat(&closed_sid).unwrap();
        rw.commit().unwrap();
    }

    fn strip_open_asks_from_checkpoint(ckpt_path: &Path) {
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(ckpt_path).unwrap()).unwrap();
        let table = doc["body"]["table"].as_object_mut().unwrap();
        table.remove("unread_replies");
        table.insert(String::from("open_asks"), json!({}));
        let canonical = serde_json::to_string(&doc["body"]).unwrap();
        doc["body_digest"] = Value::String(sha256_hex(&canonical));
        fs::write(ckpt_path, serde_json::to_string(&doc).unwrap()).unwrap();
    }

    fn assert_upgraded_trail_inbox(
        root: &Path,
        home: &InstallationHome,
        cmd: &StatusCmd,
        warm_stmts: u64,
    ) {
        let ckpt = home.state_dir.join(ENGINE_CHECKPOINT);
        strip_open_asks_from_checkpoint(&ckpt);
        let trail = home.share_dir.join("trail.sqlite");
        Connection::open(&trail)
            .unwrap()
            .execute_batch("DROP INDEX idx_facts_seat_closed_seat_seq;")
            .unwrap();
        let (trail_before, ckpt_before) = (fs::read(&trail).unwrap(), fs::read(&ckpt).unwrap());

        let (upg_out, upg_c) = run_counted_status(root, None, cmd);
        assert_eq!(upg_c.trail_opens, 1);
        assert!(upg_c.facts_replayed > 25);
        let upg_doc: Value = serde_json::from_str(&upg_out).unwrap();
        let upg_inbox = upg_doc["instances"][0]["inbox"].as_array().unwrap();
        assert_eq!(upg_inbox.len(), 1);
        assert_eq!(
            upg_inbox[0]["question"].as_str(),
            Some("open-survives-asked")
        );
        assert_eq!(fs::read(&trail).unwrap(), trail_before);
        assert_eq!(fs::read(&ckpt).unwrap(), ckpt_before);

        let rw = open_trail_from(home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        rw.commit().unwrap();
        drop(rw);
        let (after_rw_out, after_rw_c) = run_counted_status(root, None, cmd);
        assert_eq!(
            (
                after_rw_c.trail_opens,
                after_rw_c.facts_replayed,
                after_rw_c.status_sql_stmts
            ),
            (1, 0, warm_stmts)
        );
        assert!(after_rw_out.contains("open-survives-asked"));
    }

    #[test]
    fn warm_status_inbox_issues_zero_sql_probes_for_many_cleared_seats_and_handles_upgraded_trail()
    {
        let (small_root, small_home) = setup_section_home("cli-f1c2-inbox-small", 2);
        let (large_root, large_home) = setup_section_home("cli-f1c2-inbox-large", 2);
        seed_cleared_and_open_asks(&small_home, 2);
        seed_cleared_and_open_asks(&large_home, 25);

        let cmd = &status_specs()[0];
        let (small_out, small_c) = run_counted_status(&small_root, None, cmd);
        let (large_out, large_c) = run_counted_status(&large_root, None, cmd);
        assert_eq!((small_c.trail_opens, small_c.facts_replayed), (1, 0));
        assert_eq!((large_c.trail_opens, large_c.facts_replayed), (1, 0));
        assert_eq!(large_c.status_sql_stmts, small_c.status_sql_stmts);
        let large_doc: Value = serde_json::from_str(&large_out).unwrap();
        let inbox = large_doc["instances"][0]["inbox"].as_array().unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0]["question"].as_str(), Some("open-survives-asked"));
        assert!(!small_out.contains("cleared-0") && !large_out.contains("closed-seat-ask"));

        let inspected =
            open_trail_from(&large_home, TrailMode::Inspect, InstallationSource::None).unwrap();
        let before = inspected.engine.store().handle().query_count();
        let asks = inspected.engine.open_questions();
        assert_eq!(inspected.engine.store().handle().query_count(), before);
        assert_eq!(asks.len(), 1);
        drop(inspected);

        assert_upgraded_trail_inbox(&large_root, &large_home, cmd, small_c.status_sql_stmts);
    }

    type CompletionItem = (String, Option<String>);
    type CountedCaseCompletion = (Vec<CompletionItem>, CompletionStats, CaseCounters);
    type CountedSeatsVocab = (
        Vec<CompletionItem>,
        CaseCounters,
        Option<InstanceVocab>,
        CaseCounters,
    );

    fn run_counted_case_completion(
        root: &Path,
        seat: Option<&str>,
        prefix: &str,
    ) -> CountedCaseCompletion {
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let (cands, stats) = cases_with_prefix_env_stats(&test_env(root, seat), prefix);
        let entries = cands
            .into_iter()
            .map(|c| {
                (
                    c.get_value().to_string_lossy().into_owned(),
                    c.get_help().map(ToString::to_string),
                )
            })
            .collect();
        let counters = COUNTERS.with(|c| c.borrow().clone());
        (entries, stats, counters)
    }

    fn run_counted_seats_and_vocab(root: &Path, seat: Option<&str>) -> CountedSeatsVocab {
        let env = test_env(root, seat);
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let seats = seats_in(&env)
            .into_iter()
            .map(|c| {
                (
                    c.get_value().to_string_lossy().into_owned(),
                    c.get_help().map(ToString::to_string),
                )
            })
            .collect();
        let seat_c = COUNTERS.with(|c| c.borrow().clone());
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let vocab = completion_vocab_in(&env);
        let vocab_c = COUNTERS.with(|c| c.borrow().clone());
        (seats, seat_c, vocab, vocab_c)
    }

    fn assert_warm_and_cold_seats_vocab(
        small_root: &Path,
        large_root: &Path,
        seat: Option<&str>,
        ckpt: &Path,
    ) {
        let (small_seats, seat_small_c, small_vocab, vocab_small_c) =
            run_counted_seats_and_vocab(small_root, None);
        let (large_seats, seat_large_c, large_vocab, vocab_large_c) =
            run_counted_seats_and_vocab(large_root, None);
        let (scoped_seats, scoped_seat_c, scoped_vocab, scoped_vocab_c) =
            run_counted_seats_and_vocab(large_root, seat);
        for c in [
            &seat_small_c,
            &seat_large_c,
            &vocab_small_c,
            &vocab_large_c,
            &scoped_seat_c,
            &scoped_vocab_c,
        ] {
            assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
        }
        assert_eq!(
            seat_large_c.completion_sql_stmts,
            seat_small_c.completion_sql_stmts
        );
        assert_eq!(
            vocab_large_c.completion_sql_stmts,
            vocab_small_c.completion_sql_stmts
        );
        assert!(!small_seats.is_empty() && small_vocab.is_some());

        fs::remove_file(ckpt).unwrap();
        let (cold_seats, _, cold_vocab, _) = run_counted_seats_and_vocab(large_root, None);
        let (cold_scoped_seats, _, cold_scoped_vocab, _) =
            run_counted_seats_and_vocab(large_root, seat);
        assert_eq!((cold_seats, cold_vocab), (large_seats, large_vocab));
        assert_eq!(
            (cold_scoped_seats, cold_scoped_vocab),
            (scoped_seats, scoped_vocab)
        );
        assert!(!ckpt.exists());
    }

    #[test]
    fn warm_completion_opens_once_replays_zero_keeps_sql_constant_and_matches_cold() {
        let (small_root, _) = setup_section_home("cli-f1c3-comp-small", 5);
        let (large_root, large_home) = setup_section_home("cli-f1c3-comp-large", 100);
        let render_at = TimestampMs::new(1_800_000_061_500);
        let seat = Some("sec-open/s-000001");

        let (small_inst, large_inst, small_seat, large_seat) = with_fixed_now(render_at, || {
            (
                run_counted_case_completion(&small_root, None, ""),
                run_counted_case_completion(&large_root, None, ""),
                run_counted_case_completion(&small_root, seat, ""),
                run_counted_case_completion(&large_root, seat, ""),
            )
        });
        for (_, stats, c) in [&small_inst, &large_inst, &small_seat, &large_seat] {
            assert!(stats.used_fast_path);
            assert_eq!(stats.entries_read, 0);
            assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
        }
        assert_eq!(
            large_inst.2.completion_sql_stmts,
            small_inst.2.completion_sql_stmts
        );
        assert_eq!(
            large_seat.2.completion_sql_stmts,
            small_seat.2.completion_sql_stmts
        );

        let (unk, _, unk_c) =
            run_counted_case_completion(&large_root, Some("sec-open/s-999999"), "");
        assert_eq!(unk, Vec::new());
        assert_eq!((unk_c.trail_opens, unk_c.facts_replayed), (1, 0));

        let ckpt = large_home.state_dir.join(ENGINE_CHECKPOINT);
        assert_warm_and_cold_seats_vocab(&small_root, &large_root, seat, &ckpt);

        let (cold_inst, cold_seat) = with_fixed_now(render_at, || {
            (
                run_counted_case_completion(&large_root, None, ""),
                run_counted_case_completion(&large_root, seat, ""),
            )
        });
        assert!(!cold_inst.1.used_fast_path && !cold_seat.1.used_fast_path);
        assert_eq!((cold_inst.2.trail_opens, cold_seat.2.trail_opens), (1, 1));
        assert!(cold_inst.2.facts_replayed >= 100 && cold_seat.2.facts_replayed >= 100);
        assert_eq!(cold_inst.0, large_inst.0);
        assert_eq!(cold_seat.0, large_seat.0);
        assert!(!ckpt.exists());
    }

    fn run_counted_waiting_on(
        root: &Path,
        seat: Option<&str>,
    ) -> (Vec<CompletionItem>, CaseCounters) {
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let items = waiting_on_in(&test_env(root, seat))
            .into_iter()
            .map(|c| {
                (
                    c.get_value().to_string_lossy().into_owned(),
                    c.get_help().map(ToString::to_string),
                )
            })
            .collect();
        let counters = COUNTERS.with(|c| c.borrow().clone());
        (items, counters)
    }

    #[test]
    fn waiting_on_completion_opens_once_restores_once_and_preserves_order_and_scope() {
        let (small_root, _) = setup_section_home("cli-f1c3-wait-small", 5);
        let (large_root, large_home) = setup_section_home("cli-f1c3-wait-large", 100);
        let seat = Some("sec-open/s-000001");

        let (small_inst, small_c) = run_counted_waiting_on(&small_root, None);
        let (large_inst, large_c) = run_counted_waiting_on(&large_root, None);
        let (scoped, scoped_c) = run_counted_waiting_on(&large_root, seat);
        let (unknown, unknown_c) = run_counted_waiting_on(&large_root, Some("sec-open/s-999999"));

        for c in [&small_c, &large_c, &scoped_c, &unknown_c] {
            assert_eq!(
                (c.trail_opens, c.checkpoint_restores, c.facts_replayed),
                (1, 1, 0)
            );
        }
        assert_eq!(large_c.completion_sql_stmts, small_c.completion_sql_stmts);

        let expected_order = vec![
            (String::from("me"), Some(String::from("current seat"))),
            (String::from("lead"), None),
            (String::from("s-000001"), Some(String::from("lead"))),
        ];
        assert_eq!(small_inst, expected_order);
        assert_eq!(large_inst, expected_order);
        assert_eq!(scoped, expected_order);
        assert_eq!(
            unknown,
            vec![(String::from("me"), Some(String::from("current seat")))]
        );

        let ckpt = large_home.state_dir.join(ENGINE_CHECKPOINT);
        fs::remove_file(&ckpt).unwrap();
        let (cold_inst, cold_c) = run_counted_waiting_on(&large_root, None);
        let (cold_scoped, cold_scoped_c) = run_counted_waiting_on(&large_root, seat);
        assert_eq!((cold_c.trail_opens, cold_c.checkpoint_restores), (1, 0));
        assert_eq!(
            (cold_scoped_c.trail_opens, cold_scoped_c.checkpoint_restores),
            (1, 0)
        );
        assert!(cold_c.facts_replayed >= 100 && cold_scoped_c.facts_replayed >= 100);
        assert_eq!(cold_inst, large_inst);
        assert_eq!(cold_scoped, scoped);
        assert!(!ckpt.exists());
    }
}
