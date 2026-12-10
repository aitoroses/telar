#[cfg(test)]
mod tests {
    use crate::support::Home;
    use rusqlite::{Connection, params};
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use telar_cli::cli::{
        WatchEnv, WatchSource, complete_cases_in, complete_cases_with_stats_for_seat,
        complete_cases_with_stats_in, watch_case_with_source, watch_show_with_source,
        watch_status_with_source,
    };
    use telar_core::case::{CaseMove, DebtSubject, Engine, OpenCaseRequest, Refusal};
    use telar_core::protocol::{
        CasesHash, DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName,
        StoredInstallationSpec, UpcasterId, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{
        CaseUpcast, Entry, MemoryTrailStore, StoredEntry, StoredSpecArtifact, TrailStore,
    };
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_powers::process::ExitCode;
    use telar_std::host::{StuckReason, TurnPhase, TurnRecord};
    use telar_store::sqlite::SqliteTrailStore;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    fn base(tag: &str) -> Home {
        let home = Home::fixture(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn bin() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_telar"))
    }

    type WatchStep<'a> = Box<dyn FnMut() -> Result<bool, Refusal> + 'a>;

    struct ScriptedSource<'a> {
        steps: VecDeque<WatchStep<'a>>,
    }

    impl<'a> ScriptedSource<'a> {
        fn new(steps: Vec<WatchStep<'a>>) -> Self {
            Self {
                steps: VecDeque::from(steps),
            }
        }
    }

    impl WatchSource for ScriptedSource<'_> {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            self.steps.pop_front().map_or(Ok(false), |mut step| step())
        }
    }

    fn watch_env(home: &Home, seat: Option<&str>) -> WatchEnv {
        WatchEnv {
            cwd: home.config.clone(),
            xdg_config: home.root.join("xdg-config"),
            xdg_data: home.root.join("xdg-data"),
            xdg_state: home.root.join("xdg-state"),
            seat: seat.map(str::to_owned),
        }
    }

    fn parse_ndjson(bytes: &[u8]) -> Vec<Value> {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        text.lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|e| panic!("invalid JSON ({e}): {line}"))
            })
            .collect()
    }

    struct ChildGuard {
        child: Child,
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    fn read_json_line(reader: &mut impl BufRead) -> Value {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "watch stdout closed before expected frame");
        let trimmed = line.trim_end_matches(['\r', '\n']);
        serde_json::from_str(trimmed).unwrap_or_else(|e| panic!("invalid JSON ({e}): {trimmed}"))
    }

    fn complete(home: &Home, seat: Option<&str>, args: &[&str]) -> String {
        let mut cmd = home.telar();
        if let Some(seat_env) = seat {
            cmd.env("TELAR_SEAT", seat_env);
        }
        cmd.env("COMPLETE", "fish")
            .arg("--")
            .arg("telar")
            .args(args);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn answer_verdict(home: &Home, seat: &str, case_id: &str) {
        let ans_file = home.root.join(format!("verdict-{case_id}.json"));
        fs::write(&ans_file, "{}").unwrap();
        let ans = home
            .seat(seat)
            .args(["answer", case_id, ans_file.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(ans.status.success(), "{ans:?}");
    }

    fn write_atomic(path: &Path, body: &str) {
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, body).unwrap();
        fs::rename(&tmp, path).unwrap();
    }

    #[test]
    fn completion_scripts_print_for_supported_shells_with_no_hidden_verb() {
        let home = base("s5-comp-scripts");
        for shell in ["zsh", "bash", "fish"] {
            let out = home.telar().args(["completion", shell]).output().unwrap();
            assert!(out.status.success(), "{shell}: {out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.lines().count() > 5, "{shell} too short:\n{text}");
        }
        assert!(
            !home
                .telar()
                .args(["completion", "tcsh"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            !home
                .telar()
                .args(["__complete"])
                .output()
                .unwrap()
                .status
                .success()
        );
        let help = home.telar().arg("--help").output().unwrap();
        let help_text = String::from_utf8(help.stdout).unwrap();
        assert!(help_text.contains("\n  completion "), "{help_text}");
    }

    fn assert_silent_outside_instance() {
        let empty = telar_scratch::scratch("s5-comp-empty").unwrap();
        let out = assert_cmd::cargo::cargo_bin_cmd!("telar")
            .current_dir(&empty)
            .env_clear()
            .env("COMPLETE", "fish")
            .env("XDG_CONFIG_HOME", empty.join("cfg"))
            .env("XDG_DATA_HOME", empty.join("data"))
            .env("XDG_STATE_HOME", empty.join("state"))
            .args(["--", "telar", "case", ""])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stderr, Vec::<u8>::new());
        let empty_text = String::from_utf8(out.stdout).unwrap();
        assert!(
            !empty_text.contains("c-") && !empty_text.contains("error:"),
            "{empty_text}"
        );
    }

    #[test]
    fn dynamic_completion_respects_cursor_fields_and_silence_outside_instance() {
        let home = base("s5-comp-dynamic");
        let case_out = complete(&home, None, &["case", ""]);
        assert!(
            case_out.contains("c-000001\t") && case_out.contains("c-000002\t"),
            "{case_out}"
        );

        let mid_cursor = home
            .telar()
            .env("COMPLETE", "zsh")
            .env("_CLAP_COMPLETE_INDEX", "2")
            .args(["--", "telar", "case", "c-000", "--fields", "title"])
            .output()
            .unwrap();
        assert!(mid_cursor.status.success(), "{mid_cursor:?}");
        let mid_text = String::from_utf8(mid_cursor.stdout).unwrap();
        assert!(
            mid_text.contains("c-000001") && mid_text.contains("c-000002"),
            "cursor completion before trailing flags failed: {mid_text}"
        );

        let verb_out = complete(&home, None, &["sta"]);
        assert!(
            verb_out.lines().any(|l| l.starts_with("status")),
            "{verb_out}"
        );

        let fields_out = complete(&home, None, &["cases", "--fields", ""]);
        for name in ["case", "title", "state"] {
            assert!(
                fields_out
                    .lines()
                    .any(|l| l.split('\t').next() == Some(name)),
                "missing {name} in {fields_out}"
            );
        }
        let comma_out = complete(&home, None, &["cases", "--fields", "case,"]);
        assert!(
            comma_out
                .lines()
                .any(|l| l.split('\t').next() == Some("case,title")),
            "{comma_out}"
        );
        assert_silent_outside_instance();
    }

    fn setup_blind_fixture() -> Home {
        let module = r#"
export const fixture = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit" || frame.point === "install:pack" || frame.point === "install:test") return answer([]);
  if (frame.point === "install:spec") return answer(null);
  if (frame.point === "install:views") return answer({ views: [{ name: "factlog", summary: "Fact lookup", args: [{ name: "fact", completes: "fact" }], columns: { id: "id" }, show: ["id"] }] });
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;
        let home = Home::installed("s5-comp-blind", "fixture", module);
        let mut spec: Value = serde_json::from_str(
            &fs::read_to_string(format!("{FIXTURES}/show.spec.json")).unwrap(),
        )
        .unwrap();
        spec["roles"]["secret-auditor"] = json!({"view": "lineage"});
        spec["roster"]["bindings"]["secret-auditor"] = json!({"by": "case"});
        spec["protocols"]["secret-case"] = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "reading-data",
            "children": [],
            "steps": [{"name": "end", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["secret-auditor"], "shape": "verdict"}], "then": []}]
        });
        drop(home.apply(
            Some(&spec),
            &[
                json!({"kind": "open", "protocol": "outcome", "data": {"head": "abc123"}}),
                json!({"kind": "open", "protocol": "reading", "parent": "c-000001", "data": {}}),
                json!({"kind": "open", "protocol": "reading", "parent": "c-000001", "data": {}}),
                json!({"kind": "open", "protocol": "secret-case", "data": {}}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000002", "role": "reader"}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000003", "role": "reader"}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000004", "role": "secret-auditor"}),
            ],
        ));
        home
    }

    #[test]
    fn blind_seat_completion_leaks_no_out_of_view_ids_roles_seats_or_facts() {
        let home = setup_blind_fixture();
        let blind = Some("fixture/s-000001");

        let blind_cases = complete(&home, blind, &["case", ""]);
        assert!(blind_cases.contains("c-000002\t"), "{blind_cases}");
        assert!(
            !blind_cases.contains("c-000003") && !blind_cases.contains("c-000004"),
            "blind seat saw out-of-view case: {blind_cases}"
        );
        let blind_roles = complete(&home, blind, &["send", "c-000002", "--as", ""]);
        assert!(
            blind_roles
                .lines()
                .any(|l| l.split('\t').next() == Some("reader")),
            "expected in-view role reader in --as completion: {blind_roles}"
        );
        assert!(
            !blind_roles.contains("secret-auditor"),
            "blind seat saw out-of-view role: {blind_roles}"
        );
        let blind_seats = complete(&home, blind, &["show", "--seat", ""]);
        assert!(
            !blind_seats.contains("s-000002") && !blind_seats.contains("s-000003"),
            "blind seat saw out-of-view seat: {blind_seats}"
        );
        let all_facts = complete(&home, None, &["query", "factlog", ""]);
        let blind_facts = complete(&home, blind, &["query", "factlog", ""]);
        let opened_facts: Vec<&str> = all_facts
            .lines()
            .filter(|l| l.ends_with("\tcase-opened"))
            .filter_map(|l| l.split('\t').next())
            .collect();
        assert!(opened_facts.len() >= 4, "{opened_facts:?}");
        assert!(
            !blind_facts.contains(opened_facts[0]),
            "blind seat saw out-of-view secret-case fact {}: {blind_facts}",
            opened_facts[0]
        );
        let lineage_cases = complete(&home, Some("fixture/s-000003"), &["case", ""]);
        assert!(lineage_cases.contains("c-000004\t"), "{lineage_cases}");
        assert!(
            !lineage_cases.contains("c-000001")
                && !lineage_cases.contains("c-000002")
                && !lineage_cases.contains("c-000003"),
            "lineage seat saw out-of-view case: {lineage_cases}"
        );
    }

    fn large_trail_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "large-comp",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "item",
            "protocols": {
                "item": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "data",
                    "display": {"title": "{{title}}"},
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                        "then": [{"kind": "record-data", "targetField": "title", "mode": "set", "fromAnswerField": "title"}]
                    }]
                }
            },
            "roster": {"bindings": {"lead": {"by": "all"}}, "seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn large_title(i: u32) -> String {
        if i == 480 {
            String::from("Recorded closed title 480")
        } else {
            format!("Item {i}")
        }
    }

    fn stamp_case_entry(
        template: &StoredEntry,
        case_id: &str,
        batch_id: &str,
        fact_id: &str,
        title: &str,
    ) -> Entry {
        let mut raw = template.clone();
        raw.seq = None;
        raw.batch_id = batch_id.to_owned();
        raw.id = fact_id.to_owned();
        raw.case_id = Some(case_id.to_owned());
        let text = raw
            .payload
            .to_json_string()
            .replace("c-000002", case_id)
            .replace("c-000001", case_id)
            .replace("__TITLE__", title);
        raw.payload = parse_exact_json(&text).unwrap();
        raw.check().unwrap()
    }

    fn seed_template_entries() -> (StoredSpecArtifact, Vec<StoredEntry>) {
        let mut eng = Engine::new(
            admit_spec(&large_trail_spec()),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let open_item = |e: &mut Engine<MemoryTrailStore, ManualClock>, t: &str| {
            e.open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("item").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: title_data(t),
            })
            .unwrap()
            .case_id
        };
        drop(open_item(&mut eng, "Item 1"));
        let c2 = open_item(&mut eng, "__TITLE__");
        let adm = eng
            .admit_answer(&c2, &seat, DebtSubject::State, &title_data("__TITLE__"))
            .unwrap();
        drop(eng.submit_answer(&seat, adm).unwrap());
        let art = eng.store().read_spec_artifacts().unwrap().remove(0);
        let all = eng.store().read_all().unwrap();
        (art, all)
    }

    fn push_stamped_batch(
        tmpls: &[StoredEntry],
        (cid, title): (&str, &str),
        (bid, fid): (&mut u64, &mut u64),
        out: &mut Vec<Entry>,
    ) {
        let batch = format!("b-{:06}", *bid);
        *bid = bid.saturating_add(1);
        for tmpl in tmpls {
            out.push(stamp_case_entry(
                tmpl,
                cid,
                &batch,
                &format!("f-{:06}", *fid),
                title,
            ));
            *fid = fid.saturating_add(1);
        }
    }

    fn build_large_trail(home: &Home, count: u32) -> usize {
        let (art, tmpl) = seed_template_entries();
        let mut store = open_granted_store(home.trail().parent().unwrap());
        let hash = CasesHash::new(&art.cases_hash).unwrap();
        store
            .put_spec_artifact(&hash, &art.canonical_json, TimestampMs::new(1_000))
            .unwrap();
        let cap = usize::try_from(count).unwrap().saturating_mul(5);
        let mut entries: Vec<Entry> = Vec::with_capacity(cap);
        for raw in &tmpl[..2] {
            let mut copy = raw.clone();
            copy.seq = None;
            entries.push(copy.check().unwrap());
        }
        let (mut fid, mut bid): (u64, u64) = (10, 10);
        for i in 2..=count {
            let cid = format!("c-{i:06}");
            push_stamped_batch(
                &tmpl[2..3],
                (&cid, &format!("Item {i}")),
                (&mut bid, &mut fid),
                &mut entries,
            );
            if i < count {
                push_stamped_batch(
                    &tmpl[3..],
                    (&cid, &large_title(i)),
                    (&mut bid, &mut fid),
                    &mut entries,
                );
            }
        }
        let total = entries.len();
        drop(store.append_batch(&entries).unwrap());
        store.handle().commit_write().unwrap();
        total
    }

    #[test]
    fn completion_over_500_cases_returns_open_first_via_bounded_work() {
        let home = Home::fixture("s5-comp-501");
        let total_facts = build_large_trail(&home, 501);
        let (cfg, data, state) = (
            home.root.join("xdg-config"),
            home.root.join("xdg-data"),
            home.root.join("xdg-state"),
        );

        let all_report = complete_cases_with_stats_in(&home.config, &cfg, &data, &state, "");
        assert!(all_report.stats.used_fast_path);
        assert!(all_report.stats.candidate_ids <= 200);
        assert!(all_report.stats.entries_read > 0);
        assert!(
            all_report.stats.entries_read < total_facts,
            "expected bounded entries_read < {total_facts}, got {}",
            all_report.stats.entries_read
        );
        let all = all_report.entries;
        assert_eq!(all.first().map(|(id, _)| id.as_str()), Some("c-000501"));
        assert_eq!(all.get(1).map(|(id, _)| id.as_str()), Some("c-000001"));
        assert_eq!(all.get(2).map(|(id, _)| id.as_str()), Some("c-000500"));
        assert!(
            all.iter().any(
                |(id, t)| id == "c-000480" && t.as_deref() == Some("Recorded closed title 480")
            ),
            "closed-case recorded title missing: {all:?}"
        );

        let pref_report = complete_cases_with_stats_in(&home.config, &cfg, &data, &state, "c-000");
        assert!(pref_report.stats.used_fast_path);
        assert!(pref_report.stats.candidate_ids <= 200);
        assert!(pref_report.stats.entries_read > 0);
        assert!(
            pref_report.stats.entries_read < total_facts,
            "expected bounded entries_read < {total_facts}, got {}",
            pref_report.stats.entries_read
        );
        let pref = pref_report.entries;
        assert_eq!(pref.first().map(|(id, _)| id.as_str()), Some("c-000501"));
        assert_eq!(pref.get(1).map(|(id, _)| id.as_str()), Some("c-000001"));
        assert_eq!(pref.get(2).map(|(id, _)| id.as_str()), Some("c-000500"));

        let seated = complete(&home, Some("fixture/s-000001"), &["case", ""]);
        let lines: Vec<&str> = seated.lines().filter(|l| l.starts_with("c-")).collect();
        assert_eq!(lines.len(), 200, "{}", lines.len());
        assert!(lines.first().is_some_and(|l| l.starts_with("c-000501\t")));
        assert!(lines.get(1).is_some_and(|l| l.starts_with("c-000001\t")));
        assert!(lines.contains(&"c-000480\tRecorded closed title 480"));
    }

    fn upcast_spec_v1() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "upcast-comp",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "item",
            "protocols": {
                "item": {
                    "states": ["open", "mid", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "data",
                    "display": {"title": "{{title}}"},
                    "children": [],
                    "steps": [
                        {
                            "name": "rename",
                            "from": "open",
                            "to": "mid",
                            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                            "then": [{"kind": "record-data", "targetField": "title", "mode": "set", "fromAnswerField": "title"}]
                        },
                        {
                            "name": "finish",
                            "from": "mid",
                            "to": "done",
                            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                            "then": []
                        }
                    ]
                }
            },
            "roster": {"bindings": {"lead": {"by": "all"}}, "seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn upcast_spec_v2() -> Value {
        let mut spec = upcast_spec_v1();
        spec["schemas"]["data"]["fields"]["title"] =
            json!({"schema": {"kind": "enum", "values": ["upcasted-title", "other"]}});
        spec["protocols"]["item"]["upcaster"] = json!("upcast-comp/upcaster/item/1");
        spec
    }

    fn open_granted_store(dir: &Path) -> SqliteTrailStore {
        fs::create_dir_all(dir).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_sqlite("trail.sqlite").unwrap();
        SqliteTrailStore::open_granted(db).unwrap()
    }

    fn admit_spec(val: &Value) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(&val.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn title_data(title: &str) -> DataMap {
        DataMap::from([(String::from("title"), ExactJson::String(title.to_owned()))])
    }

    fn seed_upcast_case(home: &Home) -> String {
        let store = open_granted_store(home.trail().parent().unwrap());
        let mut eng = Engine::new(
            admit_spec(&upcast_spec_v1()),
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let case_id = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("item").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: title_data("v1-initial"),
            })
            .unwrap()
            .case_id;
        let admitted = eng
            .admit_answer(
                &case_id,
                &seat,
                DebtSubject::State,
                &title_data("pre-move-recorded"),
            )
            .unwrap();
        drop(eng.submit_answer(&seat, admitted).unwrap());
        drop(eng.adopt_spec(admit_spec(&upcast_spec_v2()), None).unwrap());
        let upcast = CaseUpcast {
            upcaster: UpcasterId::new("upcast-comp/upcaster/item/1").unwrap(),
            data: title_data("upcasted-title"),
        };
        drop(
            eng.move_cases(&[CaseMove {
                case: case_id.clone(),
                upcast: Some(upcast),
            }])
            .unwrap(),
        );
        case_id.as_str().to_owned()
    }

    #[test]
    fn completion_title_matches_telar_case_across_pre_move_record_and_upcast() {
        let home = Home::fixture("s5-comp-upcast");
        let case_id = seed_upcast_case(&home);
        let shown = home
            .telar()
            .args(["case", &case_id, "--json"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let doc: Value = serde_json::from_slice(&shown.stdout).unwrap();
        let cands = complete_cases_in(
            &home.config,
            &home.root.join("xdg-config"),
            &home.root.join("xdg-data"),
            &home.root.join("xdg-state"),
            &case_id,
        );
        assert_eq!(doc["title"], "upcasted-title");
        assert_eq!(
            cands.first(),
            Some(&(case_id, Some(String::from("upcasted-title"))))
        );
    }

    fn non_string_title_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "typed-comp",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "data": {
                    "kind": "struct",
                    "fields": {
                        "tag": {"schema": {"kind": "ref", "schema": "str"}},
                        "active": {"schema": {"kind": "boolean"}},
                        "count": {"schema": {"kind": "number"}}
                    }
                },
                "ans": {
                    "kind": "struct",
                    "fields": {
                        "active": {"schema": {"kind": "boolean"}},
                        "count": {"schema": {"kind": "number"}}
                    }
                }
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "item",
            "protocols": {
                "item": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "data",
                    "display": {"title": "{{tag}} active={{active}} count={{count}}"},
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                        "then": [
                            {"kind": "record-data", "targetField": "active", "mode": "set", "fromAnswerField": "active"},
                            {"kind": "record-data", "targetField": "count", "mode": "set", "fromAnswerField": "count"}
                        ]
                    }]
                }
            },
            "roster": {"bindings": {"lead": {"by": "all"}}, "seating": {}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn completion_title_matches_telar_case_for_boolean_and_numeric_fields() {
        let home = Home::fixture("s5-comp-typed");
        let spec = non_string_title_spec();
        drop(home.apply(
            Some(&spec),
            &[
                json!({"kind": "bind-seat", "binding": "all", "role": "lead"}),
                json!({"kind": "open", "protocol": "item", "data": {"tag": "deploy", "active": false, "count": 1}}),
                json!({"kind": "answer", "seat": "s-000001", "case": "c-000001", "payload": {"active": true, "count": 42}}),
            ],
        ));
        let shown = home
            .telar()
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let doc: Value = serde_json::from_slice(&shown.stdout).unwrap();
        let expected = "deploy active=true count=42";
        assert_eq!(doc["title"], expected);
        let cands = complete_cases_in(
            &home.config,
            &home.root.join("xdg-config"),
            &home.root.join("xdg-data"),
            &home.root.join("xdg-state"),
            "c-000001",
        );
        assert_eq!(
            cands.first(),
            Some(&(String::from("c-000001"), Some(String::from(expected))))
        );
    }

    fn lineage_field_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "lineage-comp",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "data": {"kind": "struct", "fields": {
                    "project": {"schema": {"kind": "ref", "schema": "str"}},
                    "title": {"schema": {"kind": "ref", "schema": "str"}}
                }},
                "ans": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}}
            },
            "classes": {},
            "roles": {"lead": {"view": "lineage"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "item",
            "protocols": {
                "item": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "data",
                    "display": {"title": "{{title}}"},
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                        "then": [{"kind": "record-data", "targetField": "title", "mode": "set", "fromAnswerField": "title"}]
                    }]
                }
            },
            "roster": {"bindings": {"lead": {"by": "field", "field": "project"}}, "seating": {}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn lineage_seat_completion_includes_closed_root_with_recorded_title() {
        let home = Home::fixture("s5-comp-lineage-closed");
        let spec = lineage_field_spec();
        drop(home.apply(
            Some(&spec),
            &[
                json!({"kind": "bind-seat", "binding": "field", "field": "project", "value": "alpha", "role": "lead"}),
                json!({"kind": "open", "protocol": "item", "data": {"project": "alpha", "title": "Initial title"}}),
                json!({"kind": "answer", "seat": "s-000001", "case": "c-000001", "payload": {"title": "Recorded title"}}),
                json!({"kind": "open", "protocol": "item", "data": {"project": "alpha", "title": "Open root"}}),
                json!({"kind": "open", "protocol": "item", "data": {"project": "beta", "title": "Other project"}}),
            ],
        ));
        let seat = Some("fixture/s-000001");
        let shown = home
            .seat("s-000001")
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let doc: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(doc["title"], "Recorded title");
        let exact = complete(&home, seat, &["case", "c-000001"]);
        assert!(exact.contains("c-000001\tRecorded title"), "{exact}");
        let all = complete(&home, seat, &["case", ""]);
        let cases: Vec<&str> = all.lines().filter(|l| l.starts_with("c-")).collect();
        assert_eq!(
            cases,
            vec!["c-000002\tOpen root", "c-000001\tRecorded title"]
        );
        let hidden = complete(&home, seat, &["case", "c-000003"]);
        assert!(!hidden.contains("c-000003"), "{hidden}");
    }

    fn seed_mixed_spec_trail(home: &Home) -> String {
        let v1 = large_trail_spec();
        let mut v2 = v1.clone();
        v2["roles"]["observer"] = json!({"view": "all"});
        v2["roster"]["bindings"]["observer"] = json!({"by": "all"});
        let store = open_granted_store(home.trail().parent().unwrap());
        let mut eng = Engine::new(
            admit_spec(&v1),
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let open_item = |e: &mut Engine<SqliteTrailStore, ManualClock>, t: &str| {
            e.open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("item").unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: title_data(t),
            })
            .unwrap()
        };
        drop(open_item(&mut eng, "Legacy v1 case"));
        drop(eng.adopt_spec(admit_spec(&v2), None).unwrap());
        drop(open_item(&mut eng, "Modern v2 case"));
        eng.bind_seat(RoleName::new("observer").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
            .as_str()
            .to_owned()
    }

    #[test]
    fn mixed_spec_all_view_seat_completion_matches_telar_case_scope() {
        let home = Home::fixture("s5-comp-mixed-spec");
        let obs = seed_mixed_spec_trail(&home);
        let seat_env = format!("fixture/{obs}");
        let ok = home
            .seat(&obs)
            .args(["case", "c-000002", "--json"])
            .output()
            .unwrap();
        assert!(ok.status.success(), "{ok:?}");
        let denied = home
            .seat(&obs)
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        assert!(!denied.status.success(), "{denied:?}");
        let host_all = complete(&home, None, &["case", ""]);
        assert!(host_all.contains("c-000001\tLegacy v1 case"), "{host_all}");
        assert!(host_all.contains("c-000002\tModern v2 case"), "{host_all}");
        let seated_all = complete(&home, Some(&seat_env), &["case", ""]);
        assert!(
            seated_all.contains("c-000002\tModern v2 case"),
            "{seated_all}"
        );
        assert!(!seated_all.contains("c-000001"), "{seated_all}");
        let seated_old = complete(&home, Some(&seat_env), &["case", "c-000001"]);
        assert!(!seated_old.contains("c-000001"), "{seated_old}");
    }

    fn seed_mixed_anchor_trail(home: &Home) -> String {
        let mut v1 = large_trail_spec();
        v1["roles"]["observer"] = json!({"view": "all"});
        v1["roster"]["bindings"]["observer"] = json!({"by": "all"});
        let mut v2 = v1.clone();
        let base_proto = v1["protocols"]["item"].clone();
        v2["protocols"]["item"]["roleViews"] = json!({"observer": {"view": "lineage"}});
        v2["protocols"]["other"] = base_proto.clone();
        v2["protocols"]["private"] = base_proto;
        v2["protocols"]["private"]["roleViews"] = json!({"observer": {"view": "blind"}});
        let store = open_granted_store(home.trail().parent().unwrap());
        let mut eng = Engine::new(
            admit_spec(&v1),
            store,
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let open_proto = |e: &mut Engine<SqliteTrailStore, ManualClock>, p: &str, t: &str| {
            e.open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new(p).unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data: title_data(t),
            })
            .unwrap()
        };
        drop(open_proto(&mut eng, "item", "v1 all witness"));
        drop(eng.adopt_spec(admit_spec(&v2), None).unwrap());
        drop(open_proto(&mut eng, "item", "v2 lineage item"));
        drop(open_proto(&mut eng, "private", "v2 blind private"));
        eng.bind_seat(RoleName::new("observer").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
            .as_str()
            .to_owned()
    }

    #[test]
    fn mixed_spec_exact_prefix_keeps_v1_all_anchor_for_v2_blind_case() {
        let home = Home::fixture("s5-comp-mixed-anchor");
        let obs = seed_mixed_anchor_trail(&home);
        let seat_env = format!("fixture/{obs}");
        let shown = home
            .seat(&obs)
            .args(["case", "c-000003", "--json"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let doc: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(doc["title"], "v2 blind private");
        let exact = complete(&home, Some(&seat_env), &["case", "c-000003"]);
        assert!(exact.contains("c-000003\tv2 blind private"), "{exact}");
    }

    fn seed_32767_field_roots(home: &Home) {
        let spec = lineage_field_spec();
        drop(home.apply(
            Some(&spec),
            &[
                json!({"kind": "bind-seat", "binding": "field", "field": "project", "value": "alpha", "role": "lead"}),
                json!({"kind": "open", "protocol": "item", "data": {"project": "alpha", "title": "Initial root 1"}}),
                json!({"kind": "answer", "seat": "s-000001", "case": "c-000001", "payload": {"title": "Recorded root 1"}}),
            ],
        ));
        let conn = Connection::open(home.trail()).unwrap();
        let sv: String = conn
            .query_row("SELECT spec_version FROM facts LIMIT 1", [], |r| r.get(0))
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        {
            let mut stmt = tx
                .prepare("INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload) VALUES (?1, ?2, 2000, 'case-opened', ?3, ?4, 'host', NULL, 'case-opened', ?5)")
                .unwrap();
            for i in 2_u32..=32_767 {
                let cid = format!("c-{i:06}");
                let bid = format!("b-bulk-{i:06}");
                let fid = format!("f-bulk-{i:06}");
                let payload = format!(
                    "{{\"case_id\":\"{cid}\",\"data\":{{\"project\":\"alpha\",\"title\":\"Root {i}\"}},\"protocol\":\"item\"}}"
                );
                stmt.execute(params![bid, fid, cid, sv, payload]).unwrap();
            }
        }
        tx.commit().unwrap();
    }

    #[test]
    fn field_lineage_completion_over_32767_roots_finds_exact_closed_root() {
        let home = Home::fixture("s5-comp-32767");
        seed_32767_field_roots(&home);
        let (cfg, data, state) = (
            home.root.join("xdg-config"),
            home.root.join("xdg-data"),
            home.root.join("xdg-state"),
        );
        let run = |prefix: &str| {
            complete_cases_with_stats_for_seat(
                (&home.config, &cfg, &data, &state),
                Some("fixture/s-000001"),
                prefix,
            )
        };

        let exact = run("c-000001");
        assert!(exact.stats.used_fast_path);
        assert!(exact.stats.candidate_ids <= 2, "{:?}", exact.stats);
        assert!(exact.stats.entries_read <= 10, "{:?}", exact.stats);
        assert_eq!(
            exact.entries,
            vec![(
                String::from("c-000001"),
                Some(String::from("Recorded root 1"))
            )]
        );

        let miss = run("c-999999");
        assert!(miss.entries.is_empty(), "{:?}", miss.entries);
        assert_eq!(miss.stats.candidate_ids, 0);
        assert_eq!(miss.stats.entries_read, 0);

        let all = run("");
        assert!(all.stats.used_fast_path);
        assert!(all.stats.candidate_ids <= 200, "{:?}", all.stats);
        assert!(all.stats.entries_read <= 210, "{:?}", all.stats);
        assert_eq!(all.entries.len(), 200);
        assert_eq!(
            all.entries.first(),
            Some(&(String::from("c-032767"), Some(String::from("Root 32767"))))
        );
    }

    #[test]
    fn completion_reports_trail_read_error_on_stderr() {
        let home = Home::fixture("s5-comp-corrupt");
        let trail = home.trail();
        fs::create_dir_all(trail.parent().unwrap()).unwrap();
        fs::write(&trail, b"not a valid sqlite database").unwrap();
        let out = home
            .telar()
            .env("COMPLETE", "fish")
            .args(["--", "telar", "case", ""])
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("error:") && stderr.contains("TRAIL_ERROR"),
            "expected TRAIL_ERROR on stderr, got: {stderr:?}"
        );
    }

    fn mark_read(home: &Home, seat: &str, msg_id: &str) {
        let out = home.seat(seat).args(["read", msg_id]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn seed_last_pass(home: &Home, ts: i64) {
        let state_dir = home.state_dir();
        fs::create_dir_all(&state_dir).unwrap();
        write_atomic(
            &state_dir.join("last-pass.json"),
            &format!("{{\"lastPassAt\":{ts}}}\n"),
        );
    }

    fn end_status_watch(home: &Home, ts: i64) {
        let host_json = home
            .root
            .join("xdg-config/telar")
            .join(&home.name)
            .join("host.json");
        fs::write(&host_json, "{invalid").unwrap();
        seed_last_pass(home, ts);
    }

    fn end_show_watch(home: &Home) {
        let trail_dir = home.trail().parent().unwrap().to_path_buf();
        for name in ["trail.sqlite", "trail.sqlite-wal", "trail.sqlite-shm"] {
            let path = trail_dir.join(name);
            if path.exists() {
                fs::remove_file(&path).unwrap();
            }
        }
    }

    fn first_unread_message_id(home: &Home, seat: &str) -> String {
        let out = home.seat(seat).args(["show", "--json"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["unread"][0]["message"].as_str().unwrap().to_owned()
    }

    fn assert_case_watch_in_process() {
        let home = base("s5-watch-case-inproc");
        seed_last_pass(&home, 1_700_000_000_000);
        let source = ScriptedSource::new(vec![
            Box::new(|| {
                seed_last_pass(&home, 1_700_000_005_000);
                Ok(true)
            }),
            Box::new(|| {
                answer_verdict(&home, "s-000002", "c-000002");
                Ok(true)
            }),
            Box::new(|| panic!("watch_case should exit on WatchFlow::Done")),
        ]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let query = vec![String::from("c-000002")];
        let code =
            watch_case_with_source(watch_env(&home, None), &query, source, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let frames = parse_ndjson(&out);
        assert_eq!(frames.len(), 2, "expected 2 case frames: {frames:?}");
        assert_eq!(frames[0]["state"], "asked");
        assert_eq!(frames[1]["state"], "done");
    }

    fn assert_show_watch_in_process() {
        let home = base("s5-watch-show-inproc");
        let msg_id = first_unread_message_id(&home, "s-000002");
        let source = ScriptedSource::new(vec![
            Box::new(|| {
                seed_last_pass(&home, 1_700_000_005_000);
                Ok(true)
            }),
            Box::new(|| {
                mark_read(&home, "s-000002", &msg_id);
                Ok(true)
            }),
            Box::new(|| Ok(true)),
            Box::new(|| {
                answer_verdict(&home, "s-000002", "c-000002");
                Ok(true)
            }),
            Box::new(|| {
                end_show_watch(&home);
                Ok(true)
            }),
        ]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = watch_show_with_source(
            watch_env(&home, Some("fixture/s-000002")),
            None,
            source,
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, ExitCode::from(1));
        let frames = parse_ndjson(&out);
        assert_eq!(frames.len(), 4, "expected 4 show frames: {frames:?}");
        assert_ne!(frames[0]["digest"], frames[1]["digest"]);
        assert_eq!(frames[1]["unread"].as_array().map(Vec::len), Some(0));
        assert_ne!(frames[1]["digest"], frames[2]["digest"]);
        assert_eq!(frames[2]["debts"].as_array().map(Vec::len), Some(0));
        assert!(frames[3]["error"]["code"].is_string(), "{:?}", frames[3]);
    }

    fn assert_status_watch_in_process() {
        let home = base("s5-watch-status-inproc");
        seed_last_pass(&home, 1_700_000_000_000);
        let source = ScriptedSource::new(vec![
            Box::new(|| {
                seed_last_pass(&home, 1_700_000_005_000);
                Ok(true)
            }),
            Box::new(|| {
                answer_verdict(&home, "s-000002", "c-000002");
                Ok(true)
            }),
            Box::new(|| {
                seed_last_pass(&home, 1_700_000_008_000);
                Ok(true)
            }),
            Box::new(|| {
                answer_verdict(&home, "s-000003", "c-000003");
                Ok(true)
            }),
            Box::new(|| {
                end_status_watch(&home, 1_700_000_010_000);
                Ok(true)
            }),
        ]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code =
            watch_status_with_source(watch_env(&home, None), source, &mut out, &mut err).unwrap();
        assert_eq!(code, ExitCode::from(1));
        let frames = parse_ndjson(&out);
        assert_eq!(frames.len(), 4, "expected 4 status frames: {frames:?}");
        assert_eq!(frames[0]["format"], "telar.status/2");
        assert!(frames[0]["instances"][0]["error"].is_null());
        assert_eq!(
            frames[0]["instances"][0]["lastPassAt"],
            1_700_000_000_000_i64
        );
        let s1 = frames[1].to_string();
        assert!(!s1.contains("c-000002") && s1.contains("c-000003"), "{s1}");
        let s2 = frames[2].to_string();
        assert!(!s2.contains("c-000003"), "{s2}");
        assert_eq!(frames[3]["error"]["code"], "HOME_ERROR");
    }

    fn assert_watch_eof_and_source_error() {
        let home = base("s5-watch-eof-err");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let eof_code = watch_status_with_source(
            watch_env(&home, None),
            ScriptedSource::new(vec![Box::new(|| Ok(false))]),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(eof_code, ExitCode::SUCCESS);
        assert_eq!(parse_ndjson(&out).len(), 1);

        let (mut err_out, mut err_err) = (Vec::new(), Vec::new());
        let refusal = Refusal::new(
            "TRAIL_ERROR",
            String::from("injected watch failure"),
            String::from("retry"),
            None,
        );
        let err_code = watch_status_with_source(
            watch_env(&home, None),
            ScriptedSource::new(vec![Box::new(|| Err(refusal.clone()))]),
            &mut err_out,
            &mut err_err,
        )
        .unwrap();
        assert_eq!(err_code, ExitCode::from(1));
        let err_frames = parse_ndjson(&err_out);
        assert_eq!(err_frames.len(), 2);
        assert_eq!(err_frames[1]["error"]["code"], "TRAIL_ERROR");
    }

    #[test]
    fn watch_streams_exactly_one_line_per_change_ignores_heartbeat_and_exits_on_close() {
        assert_case_watch_in_process();
        assert_show_watch_in_process();
        assert_status_watch_in_process();
        assert_watch_eof_and_source_error();
    }

    fn write_stuck_turn(turns_dir: &Path, seat: &str, case_id: &str) {
        fs::create_dir_all(turns_dir).unwrap();
        let rec = TurnRecord {
            seat: seat.to_owned(),
            thread: String::from("thread-late-1"),
            digest: String::from("d-1"),
            told_turn: String::from("t-1"),
            phase: TurnPhase::Stuck,
            cases: vec![case_id.to_owned()],
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: Some(StuckReason::EndedIdleWithoutActing),
            notified_episode: None,
            started_at_ms: None,
        };
        write_atomic(
            &turns_dir.join(format!("{seat}.json")),
            &serde_json::to_string(&rec).unwrap(),
        );
    }

    #[test]
    fn watch_attaches_turns_directory_created_after_start_and_emits_state_only_change() {
        let home = base("s5-watch-late-turns");
        let state_dir = home.state_dir();
        fs::create_dir_all(&state_dir).unwrap();
        write_atomic(
            &state_dir.join("last-pass.json"),
            "{\"lastPassAt\":1700000000000}\n",
        );
        assert!(!state_dir.join("turns").exists());

        let turns_dir = state_dir.join("turns");
        let source = ScriptedSource::new(vec![
            Box::new(|| {
                write_stuck_turn(&turns_dir, "s-000002", "c-000002");
                Ok(true)
            }),
            Box::new(|| {
                end_status_watch(&home, 1_700_000_005_000);
                Ok(true)
            }),
        ]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code =
            watch_status_with_source(watch_env(&home, None), source, &mut out, &mut err).unwrap();
        assert_eq!(code, ExitCode::from(1));
        let frames = parse_ndjson(&out);
        assert_eq!(frames.len(), 3, "expected 3 status frames: {frames:?}");
        assert_eq!(frames[0]["stuck"].as_array().map(Vec::len), Some(0));
        let stuck = frames[1]["stuck"].as_array().unwrap();
        assert!(
            stuck.iter().any(|row| row["case"] == "c-000002"),
            "state-only change in late-created turns/ was missed: {:?}",
            frames[1]
        );
        assert_eq!(frames[2]["error"]["code"], "HOME_ERROR");
    }

    struct CommitDuringRenderSource<'a> {
        home: &'a Home,
        probe: SqliteTrailStore,
        wakes: usize,
        seq_reads: usize,
        committed: bool,
    }

    impl WatchSource for CommitDuringRenderSource<'_> {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            self.wakes = self.wakes.saturating_add(1);
            if self.wakes > 1 {
                return Err(Refusal::new(
                    "EXTRA_WAKE",
                    String::from("expected stable re-read on first wake"),
                    String::from("check render_stable"),
                    None,
                ));
            }
            Ok(true)
        }

        fn trail_seq(&mut self) -> Vec<Option<u64>> {
            self.seq_reads = self.seq_reads.saturating_add(1);
            if self.wakes == 1 && !self.committed && self.seq_reads == 4 {
                answer_verdict(self.home, "s-000002", "c-000002");
                self.committed = true;
            }
            vec![self.probe.watch_state().ok().map(|(_, seq)| seq)]
        }
    }

    fn open_ro_trail(dir: &Path) -> SqliteTrailStore {
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        SqliteTrailStore::open_existing_granted(db).unwrap()
    }

    #[test]
    fn watch_rereads_until_last_seq_is_stable_after_pre_commit_wake() {
        let home = base("s5-watch-stable-seq");
        let probe = open_ro_trail(home.trail().parent().unwrap());
        let (_, pre_seq) = probe.watch_state().unwrap();
        let source = CommitDuringRenderSource {
            home: &home,
            probe,
            wakes: 0,
            seq_reads: 0,
            committed: false,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let query = vec![String::from("c-000002")];
        let code =
            watch_case_with_source(watch_env(&home, None), &query, source, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let (_, post_seq) = open_ro_trail(home.trail().parent().unwrap())
            .watch_state()
            .unwrap();
        assert!(post_seq > pre_seq);
        let frames = parse_ndjson(&out);
        assert_eq!(frames.len(), 2, "expected 2 frames: {frames:?}");
        assert_eq!(frames[0]["state"], "asked");
        assert_eq!(frames[1]["state"], "done");
    }

    struct IdleWriterCloseWriteSource<'a> {
        home: &'a Home,
        probe: SqliteTrailStore,
        last_state: Option<(i64, u64)>,
        idle_wakes_left: usize,
        probes: &'a mut usize,
        dropped_close_writes: &'a mut usize,
    }

    impl IdleWriterCloseWriteSource<'_> {
        fn probe_idle_wake(&mut self) -> bool {
            let _ro_reader = open_ro_trail(self.home.trail().parent().unwrap());
            *self.probes = self.probes.saturating_add(1);
            let sampled = self.probe.watch_state().ok();
            let changed = sampled != self.last_state;
            self.last_state = sampled;
            if !changed {
                *self.dropped_close_writes = self.dropped_close_writes.saturating_add(1);
            }
            changed
        }
    }

    impl WatchSource for IdleWriterCloseWriteSource<'_> {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            let remaining = self.idle_wakes_left;
            self.idle_wakes_left = 0;
            Ok((0..remaining).any(|_| self.probe_idle_wake()))
        }

        fn trail_seq(&mut self) -> Vec<Option<u64>> {
            *self.probes = self.probes.saturating_add(1);
            let sampled = self.probe.watch_state().ok();
            self.last_state = sampled;
            vec![sampled.map(|(_, seq)| seq)]
        }
    }

    #[test]
    fn watch_idle_wal_writer_bounds_probes_and_emits_no_extra_frames() {
        let home = base("s5-watch-idle-wal");
        let trail_dir = home.trail().parent().unwrap().to_path_buf();
        let idle_writer = open_granted_store(&trail_dir);
        let probe = open_ro_trail(&trail_dir);
        let last_state = probe.watch_state().ok();
        let (mut probes, mut dropped) = (0_usize, 0_usize);
        let source = IdleWriterCloseWriteSource {
            home: &home,
            probe,
            last_state,
            idle_wakes_left: 5,
            probes: &mut probes,
            dropped_close_writes: &mut dropped,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let query = vec![String::from("c-000002")];
        let code =
            watch_case_with_source(watch_env(&home, None), &query, source, &mut out, &mut err)
                .unwrap();
        drop(idle_writer);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(dropped, 5);
        assert_eq!(probes, 7);
        let frames = parse_ndjson(&out);
        assert_eq!(
            frames.len(),
            1,
            "idle writer emitted extra frames: {frames:?}"
        );
        assert_eq!(frames[0]["state"], "asked");
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "spawns one real telar --watch binary in a minimal smoke test"
    )]
    fn watch_binary_emits_first_frame_and_exits_on_close() {
        let home = base("s5-watch-bin-smoke");
        let mut child = Command::new(bin())
            .current_dir(&home.config)
            .env_clear()
            .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
            .env("XDG_DATA_HOME", home.root.join("xdg-data"))
            .env("XDG_STATE_HOME", home.root.join("xdg-state"))
            .args(["case", "c-000002", "--watch", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut guard = ChildGuard { child };
        let mut reader = BufReader::new(stdout);

        let first = read_json_line(&mut reader);
        assert_eq!(first["state"], "asked");

        answer_verdict(&home, "s-000002", "c-000002");

        let done = read_json_line(&mut reader);
        assert_eq!(done["state"], "done");

        let mut eof = String::new();
        assert_eq!(reader.read_line(&mut eof).unwrap(), 0);
        let status = guard.child.wait().unwrap();
        assert_eq!(status.code(), Some(0), "unexpected watch exit: {status}");
    }

    #[test]
    fn pipe_case_never_emits_osc8_even_when_telar_hyperlinks_is_1() {
        let home = base("s5-pipe-osc8");
        let out = home
            .telar()
            .env("TELAR_HYPERLINKS", "1")
            .args(["case", "c-000001"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(
            !out.stdout.contains(&0x1b),
            "pipe output must never emit escapes: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
