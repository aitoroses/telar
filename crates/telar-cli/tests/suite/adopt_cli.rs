#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::case::{DebtSubject, Engine};
    use telar_core::protocol::{
        CaseId, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json, sha256_bytes_hex,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::TrailStore;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::{Scratch, scratch};
    use telar_store::sqlite::SqliteTrailStore;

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
            "governedBy": "ops",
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
        format!(
            r#"export const declare = {{
  type: "declare",
  v: 1,
  name: "adopt-cli-demo",
  capabilities: [],
  opens: [],
  fills: [],
  wraps: [],
}};
export const demo = {{ config: (c) => c }};
export {{ demo as "adopt-cli-demo" }};
export function call(frame) {{
  if (frame.point === "install:admit") return {{ type: "answer", id: frame.id, value: [] }};
  if (frame.point === "install:spec") return {{ type: "answer", id: frame.id, value: {spec} }};
  if (frame.point === "install:pack") return {{ type: "answer", id: frame.id, value: [] }};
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
                .env("XDG_STATE_HOME", &self.xdg_state);
            cmd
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

    fn seed_v1_trail(trail: &Path, v1: InstallationSpec) -> (SeatId, SeatId, CaseId) {
        let mut eng = Engine::new(
            v1,
            open_store(trail),
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let gov = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        (gov, worker, c1)
    }

    fn assert_version_isolation_and_replay(
        env: &AdoptEnv,
        (v1, v2): (&InstallationSpec, &InstallationSpec),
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
        assert_eq!(
            reopened.snapshot(c1).unwrap().spec_version(),
            v1.cases().cases_hash()
        );
        assert_eq!(
            reopened.snapshot(&c2).unwrap().spec_version(),
            v2.cases().cases_hash()
        );

        let retry = parse_exact_json(r#"{"_tag":"Retry"}"#)
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        let adm1 = reopened
            .admit_answer(c1, worker, DebtSubject::State, &retry)
            .unwrap();
        reopened.submit_answer(worker, adm1).unwrap();
        let adm2 = reopened
            .admit_answer(c1, worker, DebtSubject::State, &retry)
            .unwrap();
        assert!(reopened.submit_answer(worker, adm2).is_err());

        for _ in 0..2 {
            let adm = reopened
                .admit_answer(&c2, worker, DebtSubject::State, &retry)
                .unwrap();
            reopened.submit_answer(worker, adm).unwrap();
        }
        drop(reopened);

        env.telar()
            .arg("replay")
            .assert()
            .success()
            .stdout(contains("REPLAY_OK adopt-cli-demo"));
    }

    #[test]
    fn telar_adopt_updates_version_pins_open_cases_and_replays() {
        let env = AdoptEnv::new("adopt-cli");
        let v1_val = spec_json(1, "finish-v1");
        let v2_val = spec_json(2, "finish-v2");
        let v1 = admit(&v1_val);
        let v2 = admit(&v2_val);
        let (gov, worker, c1) = seed_v1_trail(&env.trail, v1.clone());

        fs::write(
            env.team.join("installation.mjs"),
            installation_module(&v2_val),
        )
        .unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();

        let bad_seat = env
            .telar()
            .env("TELAR_SEAT", format!("adopt-cli-demo/{worker}"))
            .arg("adopt")
            .assert()
            .failure();
        let bad_json: Value = serde_json::from_slice(&bad_seat.get_output().stderr).unwrap();
        assert_eq!(bad_json["code"], "UNAUTHORIZED_CLASS");

        let out = env
            .telar()
            .env("TELAR_SEAT", format!("adopt-cli-demo/{gov}"))
            .arg("adopt")
            .assert()
            .success();
        let adopted: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(adopted["adopted"], json!(true));
        assert_eq!(
            adopted["previousCasesHash"],
            json!(v1.cases().cases_hash().as_str())
        );
        assert_eq!(
            adopted["casesHash"],
            json!(v2.cases().cases_hash().as_str())
        );
        assert_eq!(
            adopted["openCasesByVersion"][v1.cases().cases_hash().as_str()],
            json!(1)
        );
        assert_eq!(adopted["class"], json!("ops"));

        assert_version_isolation_and_replay(&env, (&v1, &v2), (&c1, &worker));
    }

    #[test]
    fn telar_adopt_refuses_a_retired_action_id_locked_by_an_older_telar() {
        let env = AdoptEnv::new("adopt-cli-action");
        let (gov, _, _) = seed_v1_trail(&env.trail, admit(&spec_json(1, "finish-v1")));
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

        let out = env
            .telar()
            .env("TELAR_SEAT", format!("adopt-cli-demo/{gov}"))
            .arg("adopt")
            .assert()
            .failure();
        let refusal: Value = serde_json::from_slice(&out.get_output().stderr).unwrap();
        assert_eq!(refusal["code"], "ACTION_ID_RENAMED", "{refusal}");
        assert!(
            refusal["fix"]
                .as_str()
                .unwrap_or_default()
                .contains("telar.std/action/process/1"),
            "{refusal}"
        );
    }

    const CONFIG: &str = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";

    fn spec_with_area() -> Value {
        let mut spec = spec_json(1, "finish-v1");
        spec["roles"]["area"] = json!({"view": "all"});
        spec["roster"]["bindings"]["area"] = json!({"by": "all"});
        spec["protocols"]["area"] = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "empty",
            "children": [],
            "steps": [{
                "name": "close",
                "from": "open",
                "to": "done",
                "needs": [{"kind": "answer", "roles": ["area"], "shape": "empty"}],
                "then": []
            }]
        });
        spec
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

    fn install_with_config(env: &AdoptEnv, spec: &Value, cfg: &str) {
        fs::write(env.team.join("installation.mjs"), installation_module(spec)).unwrap();
        fs::write(env.team.join("telar.config.ts"), cfg).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();
    }

    #[test]
    fn host_refuses_with_adopt_needed_until_upgraded_spec_is_adopted() {
        let env = AdoptEnv::new("adopt-needed-host");
        let (v1_val, v2_val) = (spec_json(1, "finish-v1"), spec_with_area());
        let v1_hash = admit(&v1_val).cases().cases_hash().as_str().to_owned();
        let v2_hash = admit(&v2_val).cases().cases_hash().as_str().to_owned();
        let v1_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &v1_val, v1_cfg);
        env.telar().args(["host", "--once"]).assert().success();
        assert_eq!(opened_protocols(&env.trail), vec![String::from("work")]);
        let gov = bind_governor(&env.trail);

        let v2_cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"adopt-cli-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }, { kind: \"open\", protocol: \"area\", data: {} }], seating: { roles: { area: { manual: true }, lead: { manual: true }, worker: { manual: true } } } });\n";
        install_with_config(&env, &v2_val, v2_cfg);

        let refused = env.telar().args(["host", "--once"]).assert().failure();
        let err: Value = serde_json::from_slice(&refused.get_output().stderr).unwrap();
        assert_eq!(err["code"], json!("ADOPT_NEEDED"), "{err}");
        assert_eq!(err["fix"], json!("run telar adopt"), "{err}");
        let msg = err["message"].as_str().unwrap();
        assert!(msg.contains(&v2_hash) && msg.contains(&v1_hash), "{msg}");
        assert_eq!(opened_protocols(&env.trail), vec![String::from("work")]);

        env.telar()
            .env("TELAR_SEAT", format!("adopt-cli-demo/{gov}"))
            .arg("adopt")
            .assert()
            .success();
        env.telar().args(["host", "--once"]).assert().success();
        assert_eq!(
            opened_protocols(&env.trail),
            vec![String::from("work"), String::from("area")]
        );
        env.telar().arg("replay").assert().success();
    }

    #[derive(Clone, Copy)]
    enum GuideVersion {
        V1,
        V2WithArea,
    }

    fn guide_spec(version: GuideVersion) -> Value {
        let mut roles = json!({
            "user": {"view": "all"},
            "chief-of-staff": {"view": "all"}
        });
        let mut bindings = json!({
            "user": {"by": "all"},
            "chief-of-staff": {"by": "all"}
        });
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
            "governedBy": "ops",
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

    fn json_stdout(env: &AdoptEnv, args: &[&str]) -> Value {
        let out = env.telar().args(args).assert().success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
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
    fn manual_only_team_inits_answers_without_telar_seat_adopts_and_runs_host() {
        let env = AdoptEnv::new("manual-e2e-upgrade");
        setup_manual_v1_home(&env);

        let status = json_stdout(&env, &["status"]);
        assert_eq!(
            status["seats"],
            json!([{"seat": "s-000001", "role": "user"}])
        );
        assert_eq!(status["unseatedDebts"], json!([]));
        assert_eq!(
            seat_holder(&env.trail, "s-000001"),
            json!({"runner": "manual"})
        );

        assert_eq!(
            json_stdout(&env, &["show"])["seat"]["id"],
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
        let refused = env.telar().args(["host", "--once"]).assert().failure();
        let err: Value = serde_json::from_slice(&refused.get_output().stderr).unwrap();
        assert_eq!(err["code"], json!("ADOPT_NEEDED"), "{err}");
        assert_eq!(err["fix"], json!("run telar adopt"), "{err}");

        let adopted = json_stdout(&env, &["adopt"]);
        assert_eq!(adopted["adopted"], json!(true));
        assert_eq!(adopted["seat"], json!("s-000001"));
        env.telar().args(["host", "--once"]).assert().success();
        assert_eq!(
            opened_protocols(&env.trail),
            vec![String::from("conversation"), String::from("area")]
        );
        env.telar().arg("replay").assert().success();
    }

    fn with_rules(tone: &str) -> Value {
        let mut spec = spec_json(1, "finish-v1");
        spec["rules"] = json!({"conventions": {"tone": tone}});
        spec
    }

    fn install(env: &AdoptEnv, spec: &Value) {
        fs::write(env.team.join("installation.mjs"), installation_module(spec)).unwrap();
        fs::write(env.team.join("telar.config.ts"), CONFIG).unwrap();
        env.telar().arg("update").assert().success();
        env.telar().arg("check").assert().success();
    }

    fn rules_adopted(trail: &Path) -> Vec<Value> {
        let stored = open_store(trail).read_all().unwrap();
        let rules = stored.into_iter().filter(|e| e.kind == "rules-adopted");
        rules.map(|e| e.payload.to_value()).collect()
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

    fn bind_governor(trail: &Path) -> SeatId {
        let (store, clock) = (open_store(trail), ManualClock::new(TimestampMs::new(10)));
        let validators = ValidatorRegistry::new();
        let eng = Engine::open_existing(
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), |_| Ok(None)),
        );
        let bindings = admit(&spec_json(1, "finish-v1")).roster().bindings.clone();
        let lead = RoleName::new("lead").unwrap();
        let mut eng = eng.unwrap().with_role_bindings(bindings);
        eng.bind_seat(lead, SeatKey::All).unwrap().seat_id
    }

    #[test]
    fn host_once_never_records_rules_on_an_existing_trail_and_adopt_does() {
        let env = AdoptEnv::new("rules-old-trail");
        let bare = spec_json(1, "finish-v1");
        install(&env, &bare);
        env.telar().args(["host", "--once"]).assert().success();
        let spec = with_rules("plain");
        install(&env, &spec);
        env.telar().args(["host", "--once"]).assert().success();
        assert_eq!(rules_adopted(&env.trail).len(), 0);

        let gov = bind_governor(&env.trail);
        let out = env
            .telar()
            .env("TELAR_SEAT", format!("adopt-cli-demo/{gov}"))
            .arg("adopt")
            .assert()
            .success();
        let adopted: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        let hash = admit(&spec).rules().hash().as_str().to_owned();
        let empty = admit(&bare).rules().hash().as_str().to_owned();
        assert_eq!(adopted["previousRulesHash"], json!(empty));
        assert_eq!(adopted["rulesHash"], json!(hash));
        assert_eq!(adopted["previousCasesHash"], adopted["casesHash"]);
        assert_eq!(
            rules_adopted(&env.trail),
            vec![json!({"rules": hash, "by_seat": gov.as_str()})]
        );
        env.telar().arg("replay").assert().success();
    }
}
