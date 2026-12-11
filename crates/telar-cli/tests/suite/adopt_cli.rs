#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command as StdCommand, Output, Stdio};
    use std::time::Duration;
    use telar_core::case::{DebtSubject, Engine};
    use telar_core::protocol::{
        CaseId, ExactJson, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json, sha256_bytes_hex,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::TrailStore;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::{Scratch, scratch, wait_until};
    use telar_store::sqlite::SqliteTrailStore;

    const CONFIG: &str = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";

    fn work_steps(reopen_max: u64, finish_step: &str) -> Value {
        json!([
            {
                "name": "retry",
                "from": "open",
                "to": "open",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Retry"]}],
                "then": [],
                "bound": {"max": reopen_max, "onLimit": "lead"}
            },
            {
                "name": finish_step,
                "from": "open",
                "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}],
                "then": []
            }
        ])
    }

    fn spec_json(reopen_max: u64, finish_step: &str) -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "adopt-cli-demo",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "choice": {
                    "kind": "union",
                    "tag": "_tag",
                    "variants": {
                        "Retry": {"kind": "struct", "fields": {}},
                        "Done": {"kind": "struct", "fields": {}}
                    }
                }
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "empty",
                    "children": [],
                    "steps": work_steps(reopen_max, finish_step)
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn installation_module(spec: &Value) -> String {
        installation_module_with(spec, "[]", "")
    }

    fn installation_module_with(spec: &Value, fills: &str, calls: &str) -> String {
        format!(
            r#"export const declare = {{
  type: "declare",
  v: 1,
  name: "adopt-cli-demo",
  capabilities: [],
  opens: [],
  fills: {fills},
  wraps: [],
}};
export const demo = {{ config: (c) => c }};
export {{ demo as "adopt-cli-demo" }};
export function call(frame) {{
  if (frame.point === "install:admit") return {{ type: "answer", id: frame.id, value: [] }};
  if (frame.point === "install:spec") return {{ type: "answer", id: frame.id, value: {spec} }};
  if (frame.point === "install:pack") return {{ type: "answer", id: frame.id, value: [] }};
  {calls}
  return {{ type: "error", id: frame.id, code: "UNKNOWN", message: frame.point }};
}}
"#
        )
    }

    struct AdoptEnv {
        _root: Scratch,
        team: PathBuf,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        trail: PathBuf,
    }

    impl AdoptEnv {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let team = root.join("team");
            let xdg_config = root.join("xdg-config");
            let xdg_data = root.join("xdg-data");
            let xdg_state = root.join("xdg-state");
            fs::create_dir_all(&team).unwrap();
            fs::create_dir_all(xdg_data.join("telar/adopt-cli-demo")).unwrap();
            let trail = xdg_data.join("telar/adopt-cli-demo/trail.sqlite");
            Self {
                _root: root,
                team,
                xdg_config,
                xdg_data,
                xdg_state,
                trail,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.team)
                .env_clear()
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                );
            cmd
        }

        fn spawn_host_all_loop(&self) -> Child {
            #[expect(
                clippy::disallowed_methods,
                reason = "spawns the compiled telar host --all loop binary in an integration test"
            )]
            StdCommand::new(env!("CARGO_BIN_EXE_telar"))
                .args(["host", "--all"])
                .current_dir(&self.team)
                .env_clear()
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                )
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        }

        fn spawn_host_loop(&self) -> Child {
            #[expect(
                clippy::disallowed_methods,
                reason = "spawns the compiled telar host loop binary in an integration test"
            )]
            StdCommand::new(env!("CARGO_BIN_EXE_telar"))
                .arg("host")
                .current_dir(&self.team)
                .env_clear()
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                )
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        }
    }

    fn open_store(trail: &Path) -> SqliteTrailStore {
        let parent = trail.parent().unwrap();
        let name = trail.file_name().unwrap().to_str().unwrap();
        let kind = PowerKind::Files {
            root: parent.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        SqliteTrailStore::open_granted(files.open_sqlite(name).unwrap()).unwrap()
    }

    fn admit(raw: &Value) -> InstallationSpec {
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn seed_v1_trail(trail: &Path, v1: InstallationSpec) -> (SeatId, CaseId) {
        seed_v1_trail_with(trail, v1, BTreeMap::new())
    }

    fn seed_v1_trail_with(
        trail: &Path,
        v1: InstallationSpec,
        data: BTreeMap<String, ExactJson>,
    ) -> (SeatId, CaseId) {
        let mut eng = Engine::new(
            v1,
            open_store(trail),
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let _gov = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(&ProtocolName::new("work").unwrap(), data)
            .unwrap()
            .case_id;
        (worker, c1)
    }

    fn assert_moved_and_replay(
        env: &AdoptEnv,
        v2: &InstallationSpec,
        (c1, worker): (&CaseId, &SeatId),
    ) {
        let mut reopened = Engine::open_existing(
            open_store(&env.trail),
            ManualClock::new(TimestampMs::new(20)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(reopened.cases_spec().cases_hash(), v2.cases().cases_hash());
        let c2 = reopened
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        for case in [c1, &c2] {
            assert_eq!(
                reopened.snapshot(case).unwrap().spec_version(),
                v2.cases().cases_hash()
            );
        }
        let retry = parse_exact_json(r#"{"_tag":"Retry"}"#)
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        for case in [c1, &c2] {
            for _ in 0..2 {
                let adm = reopened
                    .admit_answer(case, worker, DebtSubject::State, &retry)
                    .unwrap();
                reopened.submit_answer(worker, adm).unwrap();
            }
            let over = reopened
                .admit_answer(case, worker, DebtSubject::State, &retry)
                .unwrap();
            assert!(reopened.submit_answer(worker, over).is_err());
        }
        drop(reopened);
        env.telar()
            .arg("replay")
            .assert()
            .success()
            .stdout(contains("REPLAY_OK adopt-cli-demo"));
    }

    fn opened_protocols(trail: &Path) -> Vec<String> {
        open_store(trail)
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "case-opened")
            .filter_map(|e| e.payload.to_value()["protocol"].as_str().map(str::to_owned))
            .collect()
    }

    fn rules_adopted(trail: &Path) -> Vec<Value> {
        let stored = open_store(trail).read_all().unwrap();
        let rules = stored.into_iter().filter(|e| e.kind == "rules-adopted");
        rules.map(|e| e.payload.to_value()).collect()
    }

    fn with_rules(tone: &str) -> Value {
        let mut spec = spec_json(1, "finish-v1");
        spec["rules"] = json!({"conventions": {"tone": tone}});
        spec
    }

    fn install_with_config(env: &AdoptEnv, spec: &Value, cfg: &str) {
        fs::write(env.team.join("installation.mjs"), installation_module(spec)).unwrap();
        fs::write(env.team.join("telar.config.ts"), cfg).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();
    }

    fn install(env: &AdoptEnv, spec: &Value) {
        install_with_config(env, spec, CONFIG);
    }

    fn json_stdout(env: &AdoptEnv, args: &[&str]) -> Value {
        let out = env.telar().args(args).assert().success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    #[test]
    fn host_auto_adopts_upgraded_spec_moves_open_cases_and_replays() {
        let env = AdoptEnv::new("adopt-cli");
        let v1_val = spec_json(1, "finish-v1");
        let v2_val = spec_json(2, "finish-v2");
        let v1 = admit(&v1_val);
        let v2 = admit(&v2_val);
        let (worker, c1) = seed_v1_trail(&env.trail, v1.clone());

        fs::write(
            env.team.join("installation.mjs"),
            installation_module(&v2_val),
        )
        .unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        let update = env.telar().arg("update").assert().success();
        let update_out = String::from_utf8(update.get_output().stdout.clone()).unwrap();
        let (from, to) = (v1.cases().cases_hash(), v2.cases().cases_hash());
        assert!(
            update_out.contains(&format!("cases {from} -> {to}")),
            "{update_out}"
        );
        assert!(
            update_out.contains(&format!("MOVE {c1} {from} -> {to}")),
            "{update_out}"
        );
        let check = env.telar().arg("check").assert().success();
        let check_out = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        assert!(!check_out.contains("MOVE "), "{check_out}");
        assert_moved_and_replay(&env, &v2, (&c1, &worker));
    }

    #[test]
    fn a_case_whose_data_fails_the_adopted_schema_stays_pinned_and_is_listed() {
        let env = AdoptEnv::new("adopt-cli-pinned");
        let v1 = admit(&spec_json(1, "finish-v1"));
        let (_worker, c1) = seed_v1_trail(&env.trail, v1.clone());
        let mut v2_val = spec_json(2, "finish-v2");
        v2_val["schemas"]["empty"]["fields"] =
            json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}}});
        fs::write(
            env.team.join("installation.mjs"),
            installation_module(&v2_val),
        )
        .unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        let update = env.telar().arg("update").assert().success();
        let update_out = String::from_utf8(update.get_output().stdout.clone()).unwrap();
        let pinned = format!("PINNED {c1} data invalid under the adopted schema: owner");
        assert!(update_out.contains(&pinned), "{update_out}");
        let check = env.telar().arg("check").assert().success();
        let check_out = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        assert!(check_out.contains(&pinned), "{check_out}");
        env.telar().args(["host", "--once"]).assert().success();
        let status = env.telar().arg("status").assert().success();
        let status = String::from_utf8(status.get_output().stdout.clone()).unwrap();
        assert!(
            status
                .lines()
                .any(|l| l.contains("pinned") && l.contains(c1.as_str()) && l.contains("owner")),
            "{status}"
        );
        let reopened = Engine::open_existing(
            open_store(&env.trail),
            ManualClock::new(TimestampMs::new(20)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        let version = reopened.snapshot(&c1).unwrap().spec_version();
        assert_eq!(version, v1.cases().cases_hash());
        drop(reopened);
        env.telar().arg("replay").assert().success();
    }

    const UPCASTER: &str = "adopt-cli-demo/upcaster/work/1";

    fn owner_spec_with_upcaster() -> Value {
        let mut v2 = spec_json(2, "finish-v2");
        v2["schemas"]["empty"]["fields"] =
            json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}}});
        v2["protocols"]["work"]["upcaster"] = json!(UPCASTER);
        v2
    }

    #[test]
    fn a_case_whose_data_fails_the_adopted_schema_moves_with_the_declared_upcaster() {
        let env = AdoptEnv::new("adopt-cli-upcast");
        let v1 = admit(&spec_json(1, "finish-v1"));
        let (_worker, c1) = seed_v1_trail(&env.trail, v1.clone());
        let v2_val = owner_spec_with_upcaster();
        let fills = format!("[\"upcaster:{UPCASTER}\"]");
        let calls = format!(
            "if (frame.point === \"upcaster:{UPCASTER}\") {{ const a = frame.args; return {{ type: \"answer\", id: frame.id, value: {{ data: {{ ...a.data, owner: [a.case, a.protocol, a.state, a.facts[0].kind].join(\":\") }} }} }}; }}"
        );
        let module = installation_module_with(&v2_val, &fills, &calls);
        fs::write(env.team.join("installation.mjs"), module).unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        let update = env.telar().arg("update").assert().success();
        let update_out = String::from_utf8(update.get_output().stdout.clone()).unwrap();
        let (from, to) = (
            v1.cases().cases_hash(),
            admit(&v2_val).cases().cases_hash().clone(),
        );
        let line = format!("MOVE {c1} {from} -> {to} upcast {UPCASTER}");
        assert!(update_out.contains(&line), "{update_out}");
        let check = env.telar().arg("check").assert().success();
        let check_out = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        assert!(!check_out.contains("MOVE "), "{check_out}");
        let reopened = Engine::open_existing(
            open_store(&env.trail),
            ManualClock::new(TimestampMs::new(20)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        let snap = reopened.snapshot(&c1).unwrap();
        assert_eq!(snap.spec_version(), &to);
        let owner = snap.data()["owner"].to_value();
        assert_eq!(owner, json!(format!("{c1}:work:open:case-opened")));
        drop(reopened);
        env.telar().arg("replay").assert().success();
    }

    fn upcast_scored_case(tag: &str, score: &str) -> (AdoptEnv, CaseId, String, String) {
        let env = AdoptEnv::new(tag);
        let mut v1_val = spec_json(1, "finish-v1");
        let number = json!({"schema": {"kind": "number"}});
        v1_val["schemas"]["empty"]["fields"] = json!({"score": number});
        let old = parse_exact_json(r#"{"score":1e0}"#).unwrap();
        let data = old.as_object().unwrap().clone();
        let (_worker, c1) = seed_v1_trail_with(&env.trail, admit(&v1_val), data);
        let mut v2_val = owner_spec_with_upcaster();
        v2_val["schemas"]["empty"]["fields"]["score"] = number;
        let fills = format!("[\"upcaster:{UPCASTER}\"]");
        let calls = format!(
            "if (frame.point === \"upcaster:{UPCASTER}\") return {{ type: \"answer\", id: frame.id, value: {{ data: {{ ...frame.args.data, score: {score}, owner: \"x\" }} }} }};"
        );
        let module = installation_module_with(&v2_val, &fills, &calls);
        fs::write(env.team.join("installation.mjs"), module).unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        let update = env.telar().arg("update").assert().success();
        let update_out = String::from_utf8(update.get_output().stdout.clone()).unwrap();
        let check = env.telar().arg("check").assert().success();
        let check_out = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        (env, c1, update_out, check_out)
    }

    #[test]
    fn an_upcast_that_passes_a_number_through_moves_and_keeps_its_stored_spelling() {
        let (env, c1, update_out, check_out) =
            upcast_scored_case("adopt-cli-upcast-1e0", "frame.args.data.score");
        assert!(update_out.contains(&format!("MOVE {c1}")), "{update_out}");
        assert!(!check_out.contains("MOVE "), "{check_out}");
        let reopened = Engine::open_existing(
            open_store(&env.trail),
            ManualClock::new(TimestampMs::new(20)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        let data = reopened.snapshot(&c1).unwrap().data();
        assert_eq!(data["score"].to_json_string(), "1e0");
        assert_eq!(data["owner"].to_json_string(), "\"x\"");
        drop(reopened);
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn an_upcast_that_changes_an_accepted_number_stays_pinned() {
        let (_env, c1, update_out, check_out) = upcast_scored_case("adopt-cli-upcast-score", "2");
        let pinned = format!("PINNED {c1} upcaster {UPCASTER} changes field score");
        assert!(update_out.contains(&pinned), "{update_out}");
        assert!(check_out.contains(&pinned), "{check_out}");
    }

    #[test]
    fn check_refuses_a_protocol_whose_upcaster_the_installation_does_not_declare() {
        let env = AdoptEnv::new("adopt-cli-upcaster-unknown");
        let module = installation_module(&owner_spec_with_upcaster());
        fs::write(env.team.join("installation.mjs"), module).unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        env.telar().arg("update").assert().success();
        env.telar()
            .arg("check")
            .assert()
            .failure()
            .stdout(contains("UNKNOWN_UPCASTER"));
    }

    #[test]
    fn host_and_check_refuse_a_retired_action_id_locked_by_an_older_telar() {
        let env = AdoptEnv::new("adopt-cli-action");
        drop(seed_v1_trail(&env.trail, admit(&spec_json(1, "finish-v1"))));
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        let admitted = installation_module(&spec_json(2, "finish-v2"));
        fs::write(env.team.join("installation.mjs"), &admitted).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();

        let mut retired = spec_json(2, "finish-v2");
        retired["actions"] = json!({"telar.process": {"input": "empty", "output": "empty"}});
        let module = installation_module(&retired);
        fs::write(env.team.join("installation.mjs"), &module).unwrap();
        let lock = fs::read_to_string(env.team.join("telar.lock"))
            .unwrap()
            .replace(
                &sha256_bytes_hex(admitted.as_bytes()),
                &sha256_bytes_hex(module.as_bytes()),
            );
        fs::write(env.team.join("telar.lock"), lock).unwrap();

        for args in [vec!["check"], vec!["host", "--once"]] {
            let out = env.telar().args(&args).assert().failure();
            let refusal = parse_refusal(&out.get_output().stdout);
            assert_eq!(refusal["code"], "ACTION_ID_RENAMED", "{args:?}: {refusal}");
            assert!(
                refusal["fix"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("telar.std/action/process/1"),
                "{args:?}: {refusal}"
            );
        }
    }

    #[derive(Clone, Copy)]
    enum GuideVersion {
        V1,
        V2WithArea,
    }

    fn guide_spec(version: GuideVersion) -> Value {
        let mut roles = json!({"user": {"view": "all"}, "chief-of-staff": {"view": "all"}});
        let mut bindings = json!({"user": {"by": "all"}, "chief-of-staff": {"by": "all"}});
        let mut protocols = json!({
            "conversation": {
                "states": ["open", "waiting", "done"],
                "start": "open",
                "final": ["done"],
                "data": "empty",
                "children": [],
                "steps": [
                    {"name": "ask", "from": "open", "to": "waiting", "needs": [{"kind": "answer", "roles": ["user"], "shape": "empty"}], "then": []},
                    {"name": "reply", "from": "waiting", "to": "done", "needs": [{"kind": "answer", "roles": ["chief-of-staff"], "shape": "empty"}], "then": []}
                ]
            }
        });
        if matches!(version, GuideVersion::V2WithArea) {
            roles["area"] = json!({"view": "all"});
            bindings["area"] = json!({"by": "all"});
            protocols["area"] = json!({
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "empty",
                "children": [],
                "steps": [
                    {"name": "close", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["area"], "shape": "empty"}], "then": []}
                ]
            });
        }
        json!({
            "format": "telar.spec/1",
            "name": "adopt-cli-demo",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["user"], "requires": [], "admitsImpossible": false}},
            "roles": roles,
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "conversation",
            "protocols": protocols,
            "roster": {"seating": {}, "bindings": bindings, "caps": {}, "grants": {}}
        })
    }

    fn seat_holder(trail: &Path, seat: &str) -> Value {
        open_store(trail)
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "seat-bound")
            .map(|e| e.payload.to_value())
            .rfind(|p| p["seat_id"] == json!(seat))
            .unwrap()["holder"]
            .clone()
    }

    fn setup_manual_v1_home(env: &AdoptEnv) {
        fs::write(
            env.team.join("installation.mjs"),
            installation_module(&guide_spec(GuideVersion::V1)),
        )
        .unwrap();
        env.telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        let init_cfg = fs::read_to_string(env.team.join("telar.config.ts")).unwrap();
        assert!(init_cfg.contains("manual: true"), "{init_cfg}");
        let v1_cfg = init_cfg.replace(
            "name: \"adopt-cli-demo\",",
            "name: \"adopt-cli-demo\",\n  initialCases: [{ kind: \"open\", protocol: \"conversation\", data: {} }],",
        );
        fs::write(env.team.join("telar.config.ts"), v1_cfg).unwrap();
        env.telar().arg("check").assert().success();
        env.telar().args(["host", "--once"]).assert().success();
    }

    #[test]
    fn manual_only_team_inits_answers_without_telar_seat_and_auto_adopts_on_host() {
        let env = AdoptEnv::new("manual-e2e-upgrade");
        setup_manual_v1_home(&env);

        let status = json_stdout(&env, &["status", "--json"]);
        assert_eq!(status["format"], json!("telar.status/2"));
        assert_eq!(status["stuck"], json!([]));
        assert_eq!(
            seat_holder(&env.trail, "s-000001"),
            json!({"runner": "manual"})
        );
        assert_eq!(
            json_stdout(&env, &["show", "--json"])["seat"]["id"],
            json!("s-000001")
        );
        fs::write(env.team.join("ask.json"), "{}").unwrap();
        env.telar()
            .args(["answer", "c-000001", "ask.json"])
            .assert()
            .success()
            .stdout(contains("ANSWER_RECORDED c-000001 s-000001"));

        let v2_cfg = "import { \"adopt-cli-demo\" as installation } from \"./installation.mjs\";\nexport default installation.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"conversation\", data: {} }, { kind: \"open\", protocol: \"area\", data: {} }], seating: { roles: { area: { manual: true }, \"chief-of-staff\": { manual: true }, user: { manual: true } } } });\n";
        install_with_config(&env, &guide_spec(GuideVersion::V2WithArea), v2_cfg);
        env.telar().args(["host", "--once"]).assert().success();
        assert_eq!(
            opened_protocols(&env.trail),
            vec![String::from("conversation"), String::from("area")]
        );
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn host_once_on_a_new_trail_records_the_configured_rules_once() {
        let env = AdoptEnv::new("rules-new-trail");
        let spec = with_rules("plain");
        install(&env, &spec);
        env.telar().args(["host", "--once"]).assert().success();
        let hash = admit(&spec).rules().hash().as_str().to_owned();
        assert_eq!(rules_adopted(&env.trail), vec![json!({"rules": hash})]);
    }

    fn write_and_update(env: &AdoptEnv, spec: &Value) -> String {
        fs::write(env.team.join("installation.mjs"), installation_module(spec)).unwrap();
        let out = env.telar().arg("update").assert().success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct HostLivenessInstance {
        host: String,
        last_pass_at: Option<i64>,
    }

    #[derive(Deserialize)]
    struct HostLivenessDoc {
        instances: Vec<HostLivenessInstance>,
    }

    struct HostLiveness {
        host_ok: bool,
        last_pass_at: Option<i64>,
    }

    fn host_liveness(env: &AdoptEnv) -> Option<HostLiveness> {
        let out = env.telar().args(["status", "--json"]).output().ok()?;
        let doc: HostLivenessDoc = out
            .status
            .success()
            .then(|| serde_json::from_slice(&out.stdout).ok())
            .flatten()?;
        let inst = doc.instances.first()?;
        Some(HostLiveness {
            host_ok: inst.host == "ok",
            last_pass_at: inst.last_pass_at,
        })
    }

    fn verify_live_reload(env: &AdoptEnv, base: &Value) {
        env.telar()
            .args(["resume", "adopt-cli-demo"])
            .assert()
            .success();
        let initial_pass = host_liveness(env).and_then(|s| s.last_pass_at).unwrap_or(0);
        let mut child = env.spawn_host_all_loop();
        let ready = wait_until(Duration::from_secs(5), "host loop running", || {
            host_liveness(env)
                .is_some_and(|s| s.host_ok && s.last_pass_at.is_some_and(|at| at > initial_pass))
        });
        if let Err(err) = ready {
            drop(child.kill());
            drop(child.wait());
            panic!("{err}");
        }
        let mut v5_live = base.clone();
        v5_live["rules"] = json!({"conventions": {"tone": "live"}});
        let live_hash = admit(&v5_live).rules().hash().as_str().to_owned();
        drop(write_and_update(env, &v5_live));
        let pass_before = host_liveness(env).and_then(|s| s.last_pass_at).unwrap_or(0);
        let settled = wait_until(
            Duration::from_secs(5),
            "host loop pass after update",
            || {
                host_liveness(env)
                    .and_then(|s| s.last_pass_at)
                    .is_some_and(|at| at > pass_before)
            },
        );
        drop(child.kill());
        drop(child.wait());
        settled.unwrap();
        assert_eq!(
            rules_adopted(&env.trail).last(),
            Some(&json!({"rules": live_hash}))
        );
    }

    fn verify_cases_and_roster_auto_adopt(env: &AdoptEnv, v1_val: &Value) -> Value {
        let mut v2_val = spec_json(2, "finish-v2");
        v2_val["rules"] = json!({"conventions": {"tone": "plain"}});
        let v1_hash = admit(v1_val).cases().cases_hash().as_str().to_owned();
        let v2_hash = admit(&v2_val).cases().cases_hash().as_str().to_owned();
        let update_stdout = write_and_update(env, &v2_val);
        assert!(
            update_stdout.contains(&format!("{v1_hash} -> {v2_hash}")),
            "{update_stdout}"
        );
        let check = env.telar().arg("check").assert().success();
        let check_stdout = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        assert!(!check_stdout.contains("MOVE "), "{check_stdout}");
        let reopened = Engine::open_existing(
            open_store(&env.trail),
            ManualClock::new(TimestampMs::new(20)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(reopened.cases_spec().cases_hash().as_str(), v2_hash);
        let c1 = CaseId::new("c-000001").unwrap();
        assert_eq!(
            reopened.snapshot(&c1).unwrap().spec_version().as_str(),
            v2_hash
        );
        drop(reopened);

        let mut v3_roster = v2_val;
        v3_roster["roster"]["caps"] = json!({"acct": 0.5});
        let roster_hash = admit(&v3_roster)
            .version()
            .roster_hash()
            .as_str()
            .to_owned();
        drop(write_and_update(env, &v3_roster));
        let last_spec = open_store(&env.trail)
            .read_all()
            .unwrap()
            .into_iter()
            .rfind(|e| e.kind == "spec-adopted")
            .unwrap();
        assert_eq!(last_spec.payload.to_value()["roster"], json!(roster_hash));
        v3_roster
    }

    #[test]
    fn host_auto_adopts_cases_roster_rules_and_reloads_live_in_run_loop() {
        let env = AdoptEnv::new("auto-adopt-loop");
        let v1_val = with_rules("plain");
        let v1_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", pollIntervalMs: 50, initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &v1_val, v1_cfg);
        env.telar().args(["host", "--once"]).assert().success();

        let mut v4_rules = verify_cases_and_roster_auto_adopt(&env, &v1_val);
        v4_rules["rules"] = json!({"conventions": {"tone": "terse"}});
        let terse_hash = admit(&v4_rules).rules().hash().as_str().to_owned();
        drop(write_and_update(&env, &v4_rules));
        assert_eq!(
            rules_adopted(&env.trail).last().unwrap()["rules"],
            json!(terse_hash)
        );

        verify_live_reload(&env, &v4_rules);
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn host_reloads_live_when_imported_parent_local_module_changes() {
        let env = AdoptEnv::new("live-reload-parent-import");
        let shared = env.team.parent().unwrap().join("shared.ts");
        fs::write(&shared, "export const tone = \"plain\";\n").unwrap();
        let base_spec = with_rules("plain");
        let module = format!(
            "const base = {base_spec};\nexport const declare = {{ type: \"declare\", v: 1, name: \"adopt-cli-demo\", capabilities: [], opens: [], fills: [], wraps: [] }};\nexport const demo = {{ config: (s) => s }};\nexport {{ demo as \"adopt-cli-demo\" }};\nexport function call(frame) {{\n  if (frame.point === \"install:admit\" || frame.point === \"install:pack\") return {{ type: \"answer\", id: frame.id, value: [] }};\n  if (frame.point === \"install:spec\") return {{ type: \"answer\", id: frame.id, value: {{ ...base, rules: {{ conventions: {{ tone: frame.args.config.tone }} }} }} }};\n  return {{ type: \"error\", id: frame.id, code: \"UNKNOWN_POINT\", message: frame.point }};\n}}\n"
        );
        let cfg = "import { demo } from \"./installation.mjs\";\nimport { tone } from \"../shared.ts\";\nexport default demo.config({ name: \"adopt-cli-demo\", pollIntervalMs: 50, tone, seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        fs::write(env.team.join("installation.mjs"), module).unwrap();
        fs::write(env.team.join("telar.config.ts"), cfg).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();
        env.telar().args(["host", "--once"]).assert().success();
        let plain_hash = admit(&with_rules("plain"))
            .rules()
            .hash()
            .as_str()
            .to_owned();
        assert_eq!(
            rules_adopted(&env.trail),
            vec![json!({"rules": plain_hash})]
        );

        env.telar()
            .args(["resume", "adopt-cli-demo"])
            .assert()
            .success();
        let mut child = env.spawn_host_loop();
        let ready = wait_until(Duration::from_secs(5), "host loop running", || {
            host_liveness(&env).is_some_and(|s| s.host_ok)
        });
        if let Err(err) = ready {
            drop(child.kill());
            drop(child.wait());
            panic!("{err}");
        }
        let next_hash = admit(&with_rules("parent-edited"))
            .rules()
            .hash()
            .as_str()
            .to_owned();
        fs::write(&shared, "export const tone = \"parent-edited\";\n").unwrap();
        let reloaded = wait_until(Duration::from_secs(5), "parent import live reload", || {
            rules_adopted(&env.trail)
                .last()
                .is_some_and(|r| r["rules"] == json!(next_hash))
        });
        drop(child.kill());
        drop(child.wait());
        reloaded.unwrap();
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn incompatible_change_with_open_cases_is_refused_by_check_and_host_leaving_trail_unchanged() {
        let env = AdoptEnv::new("incompatible-open-cases");
        let v1_val = spec_json(1, "finish-v1");
        let v1_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &v1_val, v1_cfg);
        env.telar().args(["host", "--once"]).assert().success();
        let before = open_store(&env.trail).read_all().unwrap();
        let lock_before = fs::read_to_string(env.team.join("telar.lock")).unwrap();
        let v1_mod = fs::read_to_string(env.team.join("installation.mjs")).unwrap();

        let mut v2_val = spec_json(1, "finish-v1");
        v2_val["hooks"] = json!({"send": "adopt-cli-demo.send"});
        let module = installation_module(&v2_val)
            .replace("fills: [],", "fills: [\"hook:adopt-cli-demo.send\"],");
        fs::write(env.team.join("installation.mjs"), &module).unwrap();
        let upd_err = env.telar().arg("update").assert().failure();
        let upd_body = parse_refusal(&upd_err.get_output().stdout);
        assert_eq!(upd_body["code"], json!("ADOPTION_REFUSED"), "{upd_body}");
        assert_eq!(
            fs::read_to_string(env.team.join("telar.lock")).unwrap(),
            lock_before
        );
        assert_eq!(open_store(&env.trail).read_all().unwrap(), before);

        let patched_lock = lock_before.replace(
            &sha256_bytes_hex(v1_mod.as_bytes()),
            &sha256_bytes_hex(module.as_bytes()),
        );
        fs::write(env.team.join("telar.lock"), patched_lock).unwrap();
        for args in [vec!["check"], vec!["host", "--once"]] {
            let err = env.telar().args(&args).assert().failure();
            let body = parse_refusal(&err.get_output().stdout);
            assert_eq!(body["code"], json!("ADOPTION_REFUSED"), "{args:?}: {body}");
            assert!(
                !body["fix"].as_str().unwrap_or_default().is_empty(),
                "{args:?}: {body}"
            );
            assert_eq!(open_store(&env.trail).read_all().unwrap(), before);
        }
    }

    fn escalate_v2_spec() -> Value {
        let mut v2_val = spec_json(1, "finish-v1");
        v2_val["schemas"]["choice"]["variants"]["Escalate"] =
            json!({"kind": "struct", "fields": {}});
        v2_val["protocols"]["work"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "escalate", "from": "open", "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Escalate"]}],
                "then": []
            }));
        v2_val
    }

    fn assert_foreign_update_refused(env: &AdoptEnv, cfg: &str, next: &Value) {
        let foreign = env.team.parent().unwrap().join("foreign");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("telar.config.ts"), cfg).unwrap();
        let lock_before = fs::read_to_string(env.team.join("telar.lock")).unwrap();
        fs::write(foreign.join("telar.lock"), &lock_before).unwrap();
        fs::write(foreign.join("installation.mjs"), installation_module(next)).unwrap();
        let trail_before = open_store(&env.trail).read_all().unwrap();
        let err = env
            .telar()
            .current_dir(&foreign)
            .arg("update")
            .assert()
            .failure();
        assert_eq!(
            parse_refusal(&err.get_output().stdout)["code"],
            json!("INSTANCE_ELSEWHERE")
        );
        assert_eq!(
            fs::read_to_string(foreign.join("telar.lock")).unwrap(),
            lock_before
        );
        assert_eq!(open_store(&env.trail).read_all().unwrap(), trail_before);
    }

    #[test]
    fn update_moves_open_case_exposing_new_step_and_refuses_foreign_checkout() {
        let env = AdoptEnv::new("adopt-cli-update-new-step");
        let v1_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &spec_json(1, "finish-v1"), v1_cfg);
        env.telar().args(["host", "--once"]).assert().success();
        let v2_val = escalate_v2_spec();
        assert_foreign_update_refused(&env, v1_cfg, &v2_val);

        drop(write_and_update(&env, &v2_val));
        let check = env.telar().arg("check").assert().success();
        let check_out = String::from_utf8(check.get_output().stdout.clone()).unwrap();
        assert!(!check_out.contains("MOVE "), "{check_out}");
        let view = json_stdout(&env, &["case", "c-000001", "--json"]);
        assert!(
            view["nextSteps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["step"] == "escalate"),
            "{view}"
        );
        fs::write(env.team.join("escalate.json"), r#"{"_tag":"Escalate"}"#).unwrap();
        env.telar()
            .args(["answer", "c-000001", "escalate.json"])
            .assert()
            .success()
            .stdout(contains("ANSWER_RECORDED c-000001"));
        env.telar().arg("replay").assert().success();
    }

    #[derive(Clone, Copy)]
    enum ChainVersion {
        V1,
        V2,
    }

    fn chained_parent_child_spec(version: ChainVersion) -> Value {
        let pdata = match version {
            ChainVersion::V1 => json!({"kind": "struct", "fields": {}}),
            ChainVersion::V2 => {
                json!({"kind": "struct", "fields": {"flag": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}}})
            }
        };
        let mut sub_steps = vec![json!({
            "name": "close", "from": "asked", "to": "closed",
            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []
        })];
        if matches!(version, ChainVersion::V2) {
            sub_steps.push(json!({
                "name": "auto", "from": "asked", "to": "closed",
                "needs": [{"kind": "parent", "parentField": "flag", "op": "eq", "childField": "flag"}], "then": []
            }));
        }
        json!({
            "format": "telar.spec/1", "name": "adopt-cli-demo",
            "schemas": {"empty": {"kind": "struct", "fields": {}}, "pdata": pdata,
                "cdata": {"kind": "struct", "fields": {"flag": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}}, "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "waiting", "done"], "start": "open", "final": ["done"],
                    "data": "pdata", "children": ["sub"],
                    "steps": [
                        {"name": "ask", "from": "open", "to": "waiting",
                         "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}],
                         "then": [{"kind": "open-child", "protocol": "sub", "forRole": "lead", "dataMap": {}}]},
                        {"name": "finish", "from": "waiting", "to": "done",
                         "needs": [{"kind": "children", "protocol": "sub", "condition": "ended", "allowEmpty": false}], "then": []}
                    ]
                },
                "sub": {"states": ["asked", "closed"], "start": "asked", "final": ["closed"], "data": "cdata", "children": [], "steps": sub_steps}
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn host_auto_adopts_and_moves_chained_parent_and_child_in_one_pass() {
        let env = AdoptEnv::new("adopt-cli-chain-host");
        let (v1, v2) = (
            chained_parent_child_spec(ChainVersion::V1),
            chained_parent_child_spec(ChainVersion::V2),
        );
        let module = format!(
            "const v1 = {v1};\nconst v2 = {v2};\nexport const declare = {{ type: \"declare\", v: 1, name: \"adopt-cli-demo\", capabilities: [], opens: [], fills: [], wraps: [] }};\nexport const demo = {{ config: (c) => c }};\nexport {{ demo as \"adopt-cli-demo\" }};\nexport function call(frame) {{\n  if (frame.point === \"install:admit\" || frame.point === \"install:pack\") return {{ type: \"answer\", id: frame.id, value: [] }};\n  if (frame.point === \"install:spec\") return {{ type: \"answer\", id: frame.id, value: frame.args.config.v2 ? v2 : v1 }};\n  return {{ type: \"error\", id: frame.id, code: \"UNKNOWN\", message: frame.point }};\n}}\n"
        );
        let cfg = |flag: bool| {
            format!(
                "import {{ demo }} from \"./installation.mjs\";\nexport default demo.config({{ name: \"adopt-cli-demo\", v2: {flag}, initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{}} }}], seating: {{ roles: {{ lead: {{ manual: true }} }} }} }});\n"
            )
        };
        fs::write(env.team.join("installation.mjs"), module).unwrap();
        fs::write(env.team.join("telar.config.ts"), cfg(false)).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().args(["host", "--once"]).assert().success();
        fs::write(env.team.join("go.json"), "{}").unwrap();
        env.telar()
            .args(["answer", "c-000001", "go.json"])
            .assert()
            .success();

        fs::write(env.team.join("telar.config.ts"), cfg(true)).unwrap();
        env.telar().args(["host", "--once"]).assert().success();
        let moved: usize = open_store(&env.trail)
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "case-moved")
            .count();
        assert_eq!(moved, 2);
        let check_out = String::from_utf8(
            env.telar()
                .arg("check")
                .assert()
                .success()
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        assert!(!check_out.contains("MOVE "), "{check_out}");
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn update_foreign_checkout_allows_paused_pre_trail_and_refuses_active_or_trailed() {
        let env = AdoptEnv::new("adopt-cli-foreign-modes");
        let v1_val = spec_json(1, "finish-v1");
        let v2_val = spec_json(2, "finish-v2");
        install(&env, &v1_val);
        let foreign = env.team.parent().unwrap().join("foreign-pre-trail");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("telar.config.ts"), CONFIG).unwrap();
        fs::write(
            foreign.join("installation.mjs"),
            installation_module(&v2_val),
        )
        .unwrap();
        let lock_v1 = fs::read_to_string(env.team.join("telar.lock")).unwrap();
        fs::write(foreign.join("telar.lock"), &lock_v1).unwrap();

        env.telar()
            .current_dir(&foreign)
            .arg("update")
            .assert()
            .success()
            .stdout(contains("UPDATED telar.lock"));
        assert!(!env.trail.exists());
        assert_ne!(
            fs::read_to_string(foreign.join("telar.lock")).unwrap(),
            lock_v1
        );

        env.telar()
            .args(["resume", "adopt-cli-demo"])
            .assert()
            .success();
        let lock_before = fs::read_to_string(foreign.join("telar.lock")).unwrap();
        fs::write(
            foreign.join("installation.mjs"),
            installation_module(&v1_val),
        )
        .unwrap();
        let active_err = env
            .telar()
            .current_dir(&foreign)
            .arg("update")
            .assert()
            .failure();
        assert_eq!(
            parse_refusal(&active_err.get_output().stdout)["code"],
            json!("INSTANCE_ELSEWHERE")
        );
        assert_eq!(
            fs::read_to_string(foreign.join("telar.lock")).unwrap(),
            lock_before
        );
    }

    #[test]
    fn plain_update_on_renamed_registered_checkout_refuses_leaving_lock_and_trail_unchanged() {
        let env = AdoptEnv::new("adopt-cli-renamed-update");
        let v1_val = spec_json(1, "finish-v1");
        let v1_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &v1_val, v1_cfg);
        env.telar().args(["host", "--once"]).assert().success();
        let lock_before = fs::read_to_string(env.team.join("telar.lock")).unwrap();
        let trail_before = fs::read(&env.trail).unwrap();

        let mut renamed_spec = spec_json(2, "finish-v2");
        renamed_spec["name"] = json!("renamed-demo");
        let renamed_mod =
            installation_module(&renamed_spec).replace("\"adopt-cli-demo\"", "\"renamed-demo\"");
        let renamed_cfg = v1_cfg.replace("\"adopt-cli-demo\"", "\"renamed-demo\"");
        fs::write(env.team.join("installation.mjs"), renamed_mod).unwrap();
        fs::write(env.team.join("telar.config.ts"), renamed_cfg).unwrap();

        let err = env.telar().arg("update").assert().failure();
        assert_eq!(
            parse_refusal(&err.get_output().stdout)["code"],
            json!("CONFIG_NAME_CHANGED")
        );
        assert_eq!(
            fs::read_to_string(env.team.join("telar.lock")).unwrap(),
            lock_before
        );
        assert_eq!(fs::read(&env.trail).unwrap(), trail_before);

        let stub_dir = env.xdg_config.join("telar/renamed-demo");
        fs::create_dir_all(&stub_dir).unwrap();
        let stub_meta = json!({
            "format": "telar.home/1",
            "name": "renamed-demo",
            "configDir": env.team,
            "paused": true
        });
        fs::write(stub_dir.join("host.json"), stub_meta.to_string()).unwrap();
        let stub_err = env.telar().arg("update").assert().failure();
        assert_eq!(
            parse_refusal(&stub_err.get_output().stdout)["code"],
            json!("CONFIG_NAME_CHANGED")
        );
        assert_eq!(
            fs::read_to_string(env.team.join("telar.lock")).unwrap(),
            lock_before
        );
        assert_eq!(fs::read(&env.trail).unwrap(), trail_before);
    }

    #[test]
    fn plain_update_on_renamed_paused_pre_trail_checkout_refuses_without_lock_or_trail() {
        let env = AdoptEnv::new("adopt-cli-renamed-pre-trail");
        fs::write(
            env.team.join("installation.mjs"),
            installation_module(&spec_json(1, "finish-v1")),
        )
        .unwrap();
        env.telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        let lock_before = fs::read_to_string(env.team.join("telar.lock")).unwrap();
        let mut renamed_spec = spec_json(2, "finish-v2");
        renamed_spec["name"] = json!("renamed-demo");
        let renamed_mod =
            installation_module(&renamed_spec).replace("\"adopt-cli-demo\"", "\"renamed-demo\"");
        let renamed_cfg = CONFIG.replace("\"adopt-cli-demo\"", "\"renamed-demo\"");
        fs::write(env.team.join("installation.mjs"), renamed_mod).unwrap();
        fs::write(env.team.join("telar.config.ts"), renamed_cfg).unwrap();

        let err = env.telar().arg("update").assert().failure();
        assert_eq!(
            parse_refusal(&err.get_output().stdout)["code"],
            json!("CONFIG_NAME_CHANGED")
        );
        assert_eq!(
            fs::read_to_string(env.team.join("telar.lock")).unwrap(),
            lock_before
        );
        assert!(!env.trail.exists());
        assert!(
            !env.xdg_data
                .join("telar/renamed-demo/trail.sqlite")
                .exists()
        );
    }

    fn bound_move_spec(reopen_max: u64, mode: &str) -> Value {
        let mut steps = vec![
            json!({"name": "reopen", "from": "open", "to": "open", "bound": {"max": reopen_max, "onLimit": "lead"}, "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Reopen"]}], "then": []}),
            json!({"name": "retry", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"}, "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Retry"]}], "then": []}),
        ];
        match mode {
            "one" => steps.push(json!({"name": "loop-escalation", "from": "open", "to": "done", "needs": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["LoopEscalation"]}], "then": []})),
            "and" => {
                steps.push(json!({"name": "esc-reopen", "from": "open", "to": "done", "needs": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["EscReopen"]}], "then": []}));
                steps.push(json!({"name": "both", "from": "open", "to": "done", "needs": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "bound-reached", "step": "retry"}, {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Both"]}], "then": []}));
            }
            "any" => steps.push(json!({"name": "esc-any", "from": "open", "to": "done", "needs": [{"kind": "any", "of": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "bound-reached", "step": "retry"}]}, {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["EscAny"]}], "then": []})),
            other => panic!("unexpected mode {other}"),
        }
        let unit = json!({"kind": "struct", "fields": {}});
        json!({
            "format": "telar.spec/1", "name": "adopt-cli-demo",
            "schemas": {
                "empty": unit,
                "choice": {"kind": "union", "tag": "_tag", "variants": {
                    "Reopen": unit, "Retry": unit, "LoopEscalation": unit, "EscReopen": unit, "Both": unit, "EscAny": unit
                }}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {"work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [], "steps": steps
            }},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn init_bound_cli(tag: &str, v1: &Value) -> AdoptEnv {
        let env = AdoptEnv::new(tag);
        let cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true } } } });\n";
        install_with_config(&env, v1, cfg);
        env.telar().args(["host", "--once"]).assert().success();
        env
    }

    fn cli_answer(env: &AdoptEnv, name: &str, body: &Value) -> Output {
        let path = env.team.join(format!("{name}.json"));
        fs::write(&path, body.to_string()).unwrap();
        env.telar()
            .env("TELAR_SEAT", "adopt-cli-demo/s-000001")
            .args(["answer", "c-000001", path.to_str().unwrap()])
            .output()
            .unwrap()
    }

    fn cli_lead_debts(env: &AdoptEnv) -> Value {
        let out = env
            .telar()
            .env("TELAR_SEAT", "adopt-cli-demo/s-000001")
            .args(["show", "--json"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let view: Value = serde_json::from_slice(&out.stdout).unwrap();
        view["debts"].clone()
    }

    fn cli_update_spec(env: &AdoptEnv, next: &Value) {
        fs::write(env.team.join("installation.mjs"), installation_module(next)).unwrap();
        env.telar().arg("update").assert().success();
    }

    #[test]
    fn cli_direct_loop_escalation_at_limit_without_extra_hit_replays() {
        let env = init_bound_cli("cli-bound-direct-at-limit", &bound_move_spec(1, "one"));
        assert!(
            !cli_lead_debts(&env)[0]["variants"]
                .to_string()
                .contains("LoopEscalation")
        );
        assert!(
            cli_answer(&env, "r1", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            cli_lead_debts(&env)[0]["variants"]
                .to_string()
                .contains("LoopEscalation")
        );
        assert!(
            cli_answer(&env, "esc", &json!({"_tag": "LoopEscalation"}))
                .status
                .success()
        );
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn cli_direct_loop_escalation_across_move_and_limit_lowered_replays() {
        let env = init_bound_cli("cli-bound-direct-lower", &bound_move_spec(3, "one"));
        assert!(
            cli_answer(&env, "r1", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            cli_answer(&env, "r2", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            !cli_lead_debts(&env)[0]["variants"]
                .to_string()
                .contains("LoopEscalation")
        );

        cli_update_spec(&env, &bound_move_spec(1, "one"));
        assert!(
            cli_lead_debts(&env)[0]["variants"]
                .to_string()
                .contains("LoopEscalation")
        );

        let hit = cli_answer(&env, "r3", &json!({"_tag": "Reopen"}));
        assert!(!hit.status.success());
        assert!(String::from_utf8_lossy(&hit.stdout).contains("BOUND_REACHED"));
        env.telar().arg("replay").assert().success();

        assert!(
            cli_answer(&env, "esc", &json!({"_tag": "LoopEscalation"}))
                .status
                .success()
        );
        env.telar().arg("replay").assert().success();
    }

    #[test]
    fn cli_legacy_one_bound_hit_limit_raised_replays() {
        let one = init_bound_cli("cli-legacy-one-bound", &bound_move_spec(1, "one"));
        assert!(
            cli_answer(&one, "r1", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            !cli_answer(&one, "r2", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        cli_update_spec(&one, &bound_move_spec(3, "one"));
        assert!(
            cli_lead_debts(&one)[0]["variants"]
                .to_string()
                .contains("LoopEscalation")
        );
        assert!(
            cli_answer(&one, "esc", &json!({"_tag": "LoopEscalation"}))
                .status
                .success()
        );
        one.telar().arg("replay").assert().success();
    }

    #[test]
    fn cli_legacy_two_bound_hit_limit_raised_both_replays() {
        let two = init_bound_cli("cli-legacy-two-bound", &bound_move_spec(1, "and"));
        assert!(
            cli_answer(&two, "r1", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            !cli_answer(&two, "r2", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        cli_update_spec(&two, &bound_move_spec(3, "and"));
        assert!(
            cli_answer(&two, "t1", &json!({"_tag": "Retry"}))
                .status
                .success()
        );
        assert!(
            !cli_answer(&two, "t2", &json!({"_tag": "Retry"}))
                .status
                .success()
        );
        assert!(
            cli_lead_debts(&two)[0]["variants"]
                .to_string()
                .contains("Both")
        );
        two.telar().arg("replay").assert().success();
        assert!(
            cli_answer(&two, "both", &json!({"_tag": "Both"}))
                .status
                .success()
        );
        two.telar().arg("replay").assert().success();
    }

    #[test]
    fn cli_legacy_any_reopen_retry_remedy_replays_hold() {
        let any = init_bound_cli("cli-legacy-any-bound", &bound_move_spec(1, "any"));
        assert!(
            cli_answer(&any, "r1", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        assert!(
            !cli_answer(&any, "r2", &json!({"_tag": "Reopen"}))
                .status
                .success()
        );
        cli_update_spec(&any, &bound_move_spec(3, "any"));
        assert!(
            cli_answer(&any, "t1", &json!({"_tag": "Retry"}))
                .status
                .success()
        );
        assert!(
            !cli_answer(&any, "t2", &json!({"_tag": "Retry"}))
                .status
                .success()
        );
        assert_eq!(cli_lead_debts(&any)[0]["shape"], json!("bound-resolution"));
        assert!(
            cli_answer(&any, "hold", &json!({"_tag": "Hold", "rationale": "ok"}))
                .status
                .success()
        );
        any.telar().arg("replay").assert().success();
    }
}
