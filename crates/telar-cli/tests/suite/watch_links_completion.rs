#[cfg(test)]
mod tests {
    use crate::support::Home;
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;
    use telar_cli::cli::complete_cases_in;
    use telar_core::case::{CaseMove, DebtSubject, Engine, OpenCaseRequest};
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

    fn pump_stdout(stdout: ChildStdout, tx: &Sender<Option<String>>) {
        let mut buf = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            let Ok(n) = buf.read_line(&mut line) else {
                drop(tx.send(None));
                break;
            };
            if n == 0 {
                drop(tx.send(None));
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
            if tx.send(Some(trimmed)).is_err() {
                break;
            }
        }
    }

    struct WatchPipe {
        child: Child,
        lines: Receiver<Option<String>>,
        reader: Option<JoinHandle<()>>,
    }

    impl WatchPipe {
        #[expect(
            clippy::disallowed_methods,
            reason = "spawns the compiled telar --watch binary with piped stdout in an integration test"
        )]
        fn spawn(home: &Home, seat: Option<&str>, args: &[&str]) -> Self {
            let mut cmd = Command::new(bin());
            cmd.current_dir(&home.config)
                .env_clear()
                .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
                .env("XDG_DATA_HOME", home.root.join("xdg-data"))
                .env("XDG_STATE_HOME", home.root.join("xdg-state"))
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(seat_env) = seat {
                cmd.env("TELAR_SEAT", seat_env);
            }
            let mut child = cmd.spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            let reader = thread::spawn(move || pump_stdout(stdout, &tx));
            Self {
                child,
                lines: rx,
                reader: Some(reader),
            }
        }

        fn next_json(&self) -> Value {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .expect("timed out waiting for watch line")
                .expect("watch stdout closed unexpectedly");
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("invalid JSON ({e}): {line}"))
        }

        fn expect_eof(&mut self) {
            self.expect_eof_code(0);
        }

        fn expect_eof_code(&mut self, expected: i32) {
            let item = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .expect("timed out waiting for watch EOF");
            assert_eq!(item, None, "expected EOF, got extra line: {item:?}");
            let status = self.child.wait().unwrap();
            assert_eq!(
                status.code(),
                Some(expected),
                "unexpected watch exit: {status}"
            );
            if let Some(handle) = self.reader.take() {
                handle.join().unwrap();
            }
        }

        fn stop(&mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
            if let Some(handle) = self.reader.take() {
                handle.join().unwrap();
            }
        }
    }

    impl Drop for WatchPipe {
        fn drop(&mut self) {
            self.stop();
        }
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

    fn build_large_trail(home: &Home, count: u32) {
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
        drop(store.append_batch(&entries).unwrap());
        store.handle().commit_write().unwrap();
    }

    #[test]
    fn completion_over_500_cases_returns_open_first_and_meets_300ms_in_process() {
        let home = Home::fixture("s5-comp-501");
        build_large_trail(&home, 501);
        let (cfg, data, state) = (
            home.root.join("xdg-config"),
            home.root.join("xdg-data"),
            home.root.join("xdg-state"),
        );

        let start = Instant::now();
        let all = complete_cases_in(&home.config, &cfg, &data, &state, "");
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(300),
            "in-process D17 completion took {elapsed:?} (>= 300ms)"
        );
        assert_eq!(all.first().map(|(id, _)| id.as_str()), Some("c-000501"));
        assert_eq!(all.get(1).map(|(id, _)| id.as_str()), Some("c-000001"));
        assert_eq!(all.get(2).map(|(id, _)| id.as_str()), Some("c-000500"));
        assert!(
            all.iter().any(
                |(id, t)| id == "c-000480" && t.as_deref() == Some("Recorded closed title 480")
            ),
            "closed-case recorded title missing: {all:?}"
        );

        let pref = complete_cases_in(&home.config, &cfg, &data, &state, "c-000");
        assert_eq!(pref.first().map(|(id, _)| id.as_str()), Some("c-000501"));
        assert_eq!(pref.get(1).map(|(id, _)| id.as_str()), Some("c-000001"));
        assert_eq!(pref.get(2).map(|(id, _)| id.as_str()), Some("c-000500"));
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

    fn assert_watch_ends_with_error(pipe: &mut WatchPipe, code: Option<&str>, label: &str) {
        let end = pipe.next_json();
        if let Some(expected) = code {
            assert_eq!(
                end["error"]["code"], expected,
                "trailing duplicate frame on {label}: {end}"
            );
        } else {
            assert!(
                end["error"]["code"].is_string(),
                "trailing duplicate frame on {label}: {end}"
            );
        }
        pipe.expect_eof_code(1);
    }

    #[test]
    fn watch_streams_exactly_one_line_per_change_ignores_heartbeat_and_exits_on_close() {
        let home = base("s5-watch-ndjson");
        seed_last_pass(&home, 1_700_000_000_000);
        let mut case_w = WatchPipe::spawn(&home, None, &["case", "c-000002", "--watch", "--json"]);
        let mut show_w = WatchPipe::spawn(
            &home,
            Some("fixture/s-000002"),
            &["show", "--watch", "--json"],
        );
        let mut status_w = WatchPipe::spawn(&home, None, &["status", "--watch", "--json"]);

        let (case_0, show_0, status_0) =
            (case_w.next_json(), show_w.next_json(), status_w.next_json());
        assert_eq!(case_0["state"], "asked");
        assert_eq!(status_0["format"], "telar.status/2");
        assert!(status_0["instances"][0]["error"].is_null(), "{status_0}");
        assert_eq!(
            status_0["instances"][0]["lastPassAt"],
            1_700_000_000_000_i64
        );

        seed_last_pass(&home, 1_700_000_005_000);
        mark_read(
            &home,
            "s-000002",
            show_0["unread"][0]["message"].as_str().unwrap(),
        );
        let show_1 = show_w.next_json();
        assert_ne!(show_0["digest"], show_1["digest"]);
        assert_eq!(show_1["unread"].as_array().map(Vec::len), Some(0));

        answer_verdict(&home, "s-000002", "c-000002");

        assert_eq!(case_w.next_json()["state"], "done");
        case_w.expect_eof();

        let show_2 = show_w.next_json();
        assert_ne!(show_1["digest"], show_2["digest"]);
        assert_eq!(show_2["debts"].as_array().map(Vec::len), Some(0));
        let status_1 = status_w.next_json().to_string();
        assert!(
            !status_1.contains("c-000002") && status_1.contains("c-000003"),
            "idle heartbeat emitted before change 1: {status_1}"
        );

        answer_verdict(&home, "s-000003", "c-000003");
        let status_2 = status_w.next_json().to_string();
        assert!(
            !status_2.contains("c-000003"),
            "change 1 emitted a duplicate frame before change 2: {status_2}"
        );

        end_status_watch(&home, 1_700_000_010_000);
        assert_watch_ends_with_error(&mut status_w, Some("HOME_ERROR"), "status watch");

        end_show_watch(&home);
        assert_watch_ends_with_error(&mut show_w, None, "show watch");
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

        let mut status_watch = WatchPipe::spawn(&home, None, &["status", "--watch", "--json"]);
        let status_0 = status_watch.next_json();
        assert_eq!(status_0["stuck"].as_array().map(Vec::len), Some(0));

        let turns_dir = state_dir.join("turns");
        fs::create_dir_all(&turns_dir).unwrap();
        let rec = TurnRecord {
            seat: String::from("s-000002"),
            thread: String::from("thread-late-1"),
            digest: String::from("d-1"),
            told_turn: String::from("t-1"),
            phase: TurnPhase::Stuck,
            cases: vec![String::from("c-000002")],
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: Some(StuckReason::EndedIdleWithoutActing),
            notified_episode: None,
            started_at_ms: None,
        };
        write_atomic(
            &turns_dir.join("s-000002.json"),
            &serde_json::to_string(&rec).unwrap(),
        );

        let status_1 = status_watch.next_json();
        let stuck = status_1["stuck"].as_array().unwrap();
        assert!(
            stuck.iter().any(|row| row["case"] == "c-000002"),
            "state-only change in late-created turns/ was missed: {status_1}"
        );

        end_status_watch(&home, 1_700_000_005_000);
        assert_watch_ends_with_error(&mut status_watch, Some("HOME_ERROR"), "late-turns watch");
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
