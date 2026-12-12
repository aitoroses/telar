use core::cell::RefCell;

#[derive(Default, Clone)]
struct CaseCounters {
    trail_opens: u64,
    case_rows: usize,
    facts_replayed: u64,
    section_stats: Vec<(i64, i64)>,
}

thread_local! {
    static COUNTERS: RefCell<CaseCounters> = RefCell::new(CaseCounters::default());
}

pub(super) fn note_trail_open() {
    COUNTERS.with(|c| {
        let mut s = c.borrow_mut();
        s.trail_opens = s.trail_opens.saturating_add(1);
    });
}

pub(super) fn note_case_rows(rows: usize, replayed: u64) {
    COUNTERS.with(|c| {
        let mut s = c.borrow_mut();
        s.case_rows = s.case_rows.saturating_add(rows);
        s.facts_replayed = s.facts_replayed.saturating_add(replayed);
    });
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
    use super::super::config_update::cmd_update;
    use super::super::draft::{TrailMode, open_trail_from};
    use super::super::home::{CliEnv, ENGINE_CHECKPOINT, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use super::super::plugins::InstallationSource;
    use super::super::query::{SectionTarget, evaluate_sections};
    use super::super::release::CachePolicy;
    use super::super::watch::WatchMode;
    use super::{COUNTERS, CaseCounters};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::{CaseId, DataMap, ProtocolName};
    use telar_core::seat::{Principal, SeatId};
    use telar_core::world::TimestampMs;
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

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
                            {"view": "sec-rowid", "args": {"c": "$case"}}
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

    fn run_counted_case(root: &Path, seat: Option<&str>, cid: &str) -> (Value, CaseCounters) {
        COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
        let env = test_env(root, seat);
        let cmd = CaseCmd {
            query: vec![cid.to_owned()],
            mode: CaseMode::Summary,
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
        let code = cmd_case(&cmd, &env, &mut streams).unwrap();
        assert_eq!(
            code,
            ExitCode::SUCCESS,
            "stderr: {}",
            String::from_utf8_lossy(&err)
        );
        let counters = COUNTERS.with(|c| c.borrow().clone());
        let doc: Value = serde_json::from_slice(&out).unwrap();
        (doc, counters)
    }

    #[test]
    fn warm_seat_cli_facts_section_opens_once_and_stays_constant_across_sizes() {
        let (small_root, _) = setup_section_home("cli-f1-counted-small", 5);
        let (large_root, large_home) = setup_section_home("cli-f1-counted-large", 100);

        let (small_doc, small_c) =
            run_counted_case(&small_root, Some("sec-open/s-000001"), "c-000001");
        let (large_doc, large_c) =
            run_counted_case(&large_root, Some("sec-open/s-000001"), "c-000001");

        let (host_doc, _) = run_counted_case(&small_root, None, "c-000001");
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
        assert_eq!(
            (small_c.section_stats.len(), large_c.section_stats.len()),
            (3, 3)
        );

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
        let read_snap = opened.engine.read_snapshot(&principal);
        let last_at = opened.engine.last_at().map(TimestampMs::as_i64);
        let pre = Some((opened.engine.store(), &read_snap, last_at));
        let target = [SectionTarget {
            case: snap,
            sections: secs,
        }];
        let mut docs = evaluate_sections(
            &home,
            pre,
            &principal,
            (CachePolicy::ReadOnly, TimestampMs::new(1_796_947_205_000)),
            &target,
        )
        .unwrap();
        let case_docs = docs.remove(&cid).unwrap();
        assert_eq!(case_docs.len(), 3);
        assert_eq!(case_docs[0].rows[0]["total"], json!(10));
        assert_eq!(case_docs[1].rows[0]["kind"], json!("case-opened"));
        assert_eq!(case_docs[2].rows[0]["seq"], case_docs[1].rows[0]["seq"]);
    }
}
