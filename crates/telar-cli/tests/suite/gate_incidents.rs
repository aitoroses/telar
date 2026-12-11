#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    struct GateWorld {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        wake_log: PathBuf,
        check_script: PathBuf,
        wake_fail: PathBuf,
    }

    impl GateWorld {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            Self {
                wake_log: root.join("wakes.log"),
                check_script: root.join("check.sh"),
                wake_fail: root.join("wake-fail.txt"),
                _root: root,
                dir,
                bin,
                xdg,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            cmd
        }

        fn host_once(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn status_text(&self) -> String {
            let out = self.telar().arg("status").assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn status_json(&self) -> Value {
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn cases_stuck_text(&self) -> String {
            let out = self.telar().args(["cases", "--stuck"]).assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn cases_json(&self, args: &[&str]) -> Value {
            let mut cmd = self.telar();
            cmd.arg("cases").args(args).arg("--json");
            let out = cmd.assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn trail_payloads(&self) -> String {
            let conn = Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = conn.prepare("SELECT payload FROM facts").unwrap();
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows.join("\n")
        }

        fn case_text(&self, cid: &str) -> String {
            let out = self.telar().args(["case", cid]).assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn case_json(&self, cid: &str) -> Value {
            let out = self.telar().args(["case", cid, "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn seat_show_json(&self, seat: &str) -> Value {
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["show", "--json"])
                .assert()
                .code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn seat_show_full_json(&self, seat: &str) -> Value {
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["show", "--full", "--json"])
                .assert()
                .code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn seat_show_text(&self, seat: &str) -> String {
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .arg("show")
                .assert()
                .code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn read_seat_message(&self, seat: &str, msg_id: &str) {
            self.telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["read", msg_id])
                .assert()
                .code(0);
        }

        fn wakes(&self) -> String {
            fs::read_to_string(&self.wake_log).unwrap_or_default()
        }

        fn set_check_script(&self, body: &str) {
            write_exec(&self.check_script, body);
        }

        fn stuck_notices_raw(&self) -> String {
            fs::read_to_string(self.xdg[2].join("telar/acme/stuck-notices.json"))
                .unwrap_or_default()
        }
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn write_runner_helper(w: &GateWorld) -> PathBuf {
        let helper = w.bin.join("gate-runner");
        let wake_log = w.wake_log.display();
        let wake_fail = w.wake_fail.display();
        write_exec(
            &helper,
            &format!(
                "#!/bin/sh\nset -eu\nact=\"$1\"\nseat=\"$2\"\nrole=\"$3\"\nif [ \"$act\" = \"wake\" ]; then\n  if [ -f \"{wake_fail}\" ]; then\n    fail_role=\"$(head -n 1 \"{wake_fail}\")\"\n    if [ \"$fail_role\" = \"$role\" ]; then\n      tail -n +2 \"{wake_fail}\" >&2\n      exit 1\n    fi\n  fi\n  printf 'wake:%s:%s\\n' \"$role\" \"$seat\" >> \"{wake_log}\"\n  printf 'ref-%s' \"$seat\"\n  exit 0\nfi\nif [ \"$act\" = \"poll\" ]; then\n  printf 'idle'\n  exit 0\nfi\nexit 0\n"
            ),
        );
        helper
    }

    fn build_check_installation(check_name: &str, runner_bin: &Path, obs_js: &str) -> String {
        let bin = runner_bin.display();
        format!(
            concat!(
                "import {{ answer, check, contract, defineClass, defineInstallation, defineObserver, defineRunner, fields, installation, protocol, role, step, t, ObserverError, type StandardSchema }} from \"telar/spec\";\n",
                "const operator = role(\"operator\", {{ view: \"all\" }});\n",
                "const worker = role(\"worker\", {{ view: \"blind\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [operator, worker] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const refInput = contract(\"ref-input\", {{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const gateObs = defineObserver({{ id: \"acme/observe/gate/1\", params: anySchema, observe: ({obs_js}) }});\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => {{\n",
                "    const out = p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat, req.seat.role] }});\n",
                "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"wake failed\");\n",
                "    return {{ ref: out.stdout.trim(), state: \"idle\" }};\n",
                "  }},\n",
                "  poll: (req, p) => {{\n",
                "    p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref, \"poll\"] }});\n",
                "    return {{ ref: req.ref, state: \"idle\" }};\n",
                "  }},\n",
                "  end: (_req, _p) => {{}},\n",
                "}});\n",
                "const gate = check(\"{check_name}\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const data = fields({{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const work = protocol(\"work\", {{ data, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"pass\", {{ from: \"waiting\", to: \"done\", needs: [gate({{ target: data.target }})] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [gateObs], runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [operator, worker], classes: [ops], root: work, protocols: [work],\n",
                "    roster: {{ seating: {{}}, bindings: {{ operator: {{ by: \"all\" }}, worker: {{ by: \"case\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}, {{ executable: \"__CHECK__\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            obs_js = obs_js,
            bin = bin,
            check_name = check_name,
        )
    }

    fn setup_gate_case(w: &GateWorld, check_name: &str, obs_js: &str, targets: &[&str]) {
        let runner = write_runner_helper(w);
        let inst = build_check_installation(check_name, &runner, obs_js)
            .replace("__CHECK__", &w.check_script.display().to_string());
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cases: Vec<String> = targets
            .iter()
            .map(|t| format!(r#"{{ kind: "open", protocol: "work", data: {{ target: "{t}" }} }}"#))
            .collect();
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", seating: {{ runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" }}, initialCases: [{}] }} as never);\n",
            cases.join(", ")
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    fn script_observer_js() -> &'static str {
        concat!(
            "({ args }, p) => {\n",
            "  const out = p.process({ executable: \"__CHECK__\", args: [], stdin: String(args[\"target\"]) });\n",
            "  if (out.exitCode !== 0) throw new ObserverError(\"CHECK_ERROR\", out.stderr.trim() || \"observer exited non-zero\");\n",
            "  return JSON.parse(out.stdout);\n",
            "}",
        )
    }

    fn assert_operator_received_notice(
        w: &GateWorld,
        case_id: &str,
        check_name: &str,
        reason_part: &str,
    ) {
        let show = w.seat_show_json("s-000001");
        let notices: Vec<&Value> = show["unread"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == json!("stuck-notice") && m["case"] == json!(case_id))
            .collect();
        assert_eq!(notices.len(), 1, "{show}");
        let text = notices[0]["text"].as_str().unwrap();
        assert!(text.contains(case_id), "{text}");
        assert!(text.contains("gate broken"), "{text}");
        assert!(text.contains(check_name), "{text}");
        assert!(text.contains(reason_part), "{text}");
    }

    #[test]
    fn incident_1_ruleset_check_guild_on_release_tick_hands_off_to_named_seat() {
        let w = GateWorld::new("inc1-ruleset");
        w.set_check_script(
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null,\"unobservable\":\"workflow_dispatch release tick missing check-guild status\"}'\n",
        );
        setup_gate_case(&w, "release.check-guild", script_observer_js(), &["v6.3.2"]);

        let stderr = w.host_once();
        assert!(
            stderr.contains("STUCK_NOTICE target=role:operator"),
            "{stderr}"
        );
        assert!(
            w.wakes().contains("wake:operator:s-000001"),
            "{}",
            w.wakes()
        );
        assert_operator_received_notice(
            &w,
            "c-000001",
            "release.check-guild",
            "missing check-guild status",
        );
        let status = w.status_text();
        assert!(
            status.contains("[gate broken]") && status.contains("release.check-guild"),
            "{status}"
        );
        let cases_stuck = w.cases_stuck_text();
        assert!(
            cases_stuck.contains("c-000001") && cases_stuck.contains("[gate broken]"),
            "{cases_stuck}"
        );

        let stderr2 = w.host_once();
        assert!(!stderr2.contains("gate:c-000001"), "{stderr2}");
        assert_operator_received_notice(
            &w,
            "c-000001",
            "release.check-guild",
            "missing check-guild status",
        );

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n");
        w.host_once();
        assert!(
            !w.stuck_notices_raw().contains("gate:c-000001"),
            "{}",
            w.stuck_notices_raw()
        );
    }

    fn coded_observer_js() -> &'static str {
        concat!(
            "({ args }, p) => {\n",
            "  const out = p.process({ executable: \"__CHECK__\", args: [], stdin: String(args[\"target\"]) });\n",
            "  if (out.exitCode !== 0) {\n",
            "    const raw = out.stderr.trim();\n",
            "    const sep = raw.indexOf(\":\");\n",
            "    const code = sep > 0 ? raw.slice(0, sep) : \"CHECK_ERROR\";\n",
            "    const msg = sep > 0 ? raw.slice(sep + 1).trim() : (raw || \"observer exited non-zero\");\n",
            "    throw new ObserverError(code, msg);\n",
            "  }\n",
            "  return JSON.parse(out.stdout);\n",
            "}",
        )
    }

    fn assert_incident_2_pass1_and_pass2(w: &GateWorld) {
        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        assert!(!w.wakes().contains("wake:operator"), "{}", w.wakes());
        let status1 = w.status_json();
        assert_eq!(status1["stuck"], json!([]), "{status1}");
        assert!(
            status1["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after PROCESS_ERROR)"),
            "{status1}"
        );
        let case1 = w.case_text("c-000001");
        assert!(
            case1.contains("(retrying after PROCESS_ERROR)") && !case1.contains("[gate broken]"),
            "{case1}"
        );

        let pass2 = w.host_once();
        assert!(
            pass2.contains("STUCK_NOTICE target=role:operator"),
            "{pass2}"
        );
        assert_eq!(w.wakes().lines().count(), 1, "{}", w.wakes());
        assert_operator_received_notice(w, "c-000001", "ci.pr-title", "PROCESS_ERROR");
        let case_out = w.case_text("c-000001");
        assert!(
            case_out.contains("stuck [gate broken]: gate broken (ci.pr-title")
                && case_out.contains("PROCESS_ERROR"),
            "{case_out}"
        );
    }

    #[test]
    fn incident_2_pr_title_startup_failure_hands_off_to_named_seat() {
        let w = GateWorld::new("inc2-startup");
        w.set_check_script(
            "#!/bin/sh\ncat >/dev/null\necho 'PROCESS_ERROR: pr-title.yml startup_failure: workflow never started' >&2\nexit 1\n",
        );
        setup_gate_case(&w, "ci.pr-title", coded_observer_js(), &["pr-502"]);

        assert_incident_2_pass1_and_pass2(&w);
        let msg_id = w.seat_show_json("s-000001")["unread"][0]["message"]
            .as_str()
            .unwrap()
            .to_owned();
        w.read_seat_message("s-000001", &msg_id);

        w.set_check_script(
            "#!/bin/sh\ncat >/dev/null\necho 'NETWORK_ERROR: upstream reset during startup check' >&2\nexit 1\n",
        );
        let pass3 = w.host_once();
        assert!(!pass3.contains("STUCK_NOTICE"), "{pass3}");
        assert_eq!(w.wakes().lines().count(), 1, "{}", w.wakes());
        assert_eq!(w.seat_show_json("s-000001")["unread"], json!([]));
        let case3 = w.case_text("c-000001");
        assert!(
            case3.contains("stuck [gate broken]: gate broken (ci.pr-title")
                && case3.contains("NETWORK_ERROR"),
            "{case3}"
        );
        assert!(
            w.stuck_notices_raw().contains("NETWORK_ERROR"),
            "{}",
            w.stuck_notices_raw()
        );

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        w.host_once();
        assert!(
            !w.stuck_notices_raw().contains("gate:c-000001"),
            "{}",
            w.stuck_notices_raw()
        );
        assert_eq!(w.status_json()["stuck"], json!([]));
    }

    #[test]
    fn incident_3_check_guild_timeout_cancel_hands_off_to_named_seat() {
        let w = GateWorld::new("inc3-timeout");
        w.set_check_script(
            "#!/bin/sh\nread target\nif [ \"$target\" = \"slow-pr\" ]; then\n  echo 'check-guild timed out before 10m job ceiling' >&2\n  exit 1\nfi\nprintf '{\"ok\":null}'\n",
        );
        setup_gate_case(
            &w,
            "ci.check-guild",
            script_observer_js(),
            &["slow-pr", "pending-pr"],
        );

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        let status1 = w.status_json();
        assert_eq!(status1["stuck"], json!([]), "{status1}");
        assert_eq!(status1["waiting"].as_array().unwrap().len(), 2, "{status1}");
        let c1_wait = status1["waiting"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["case"] == json!("c-000001"))
            .unwrap();
        assert!(
            c1_wait["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after CHECK_ERROR)"),
            "{status1}"
        );

        let pass2 = w.host_once();
        assert!(
            pass2.contains("STUCK_NOTICE target=role:operator"),
            "{pass2}"
        );
        assert!(
            w.wakes().contains("wake:operator:s-000001"),
            "{}",
            w.wakes()
        );
        assert_operator_received_notice(&w, "c-000001", "ci.check-guild", "CHECK_ERROR");

        let status = w.status_json();
        assert_eq!(status["stuck"].as_array().unwrap().len(), 1, "{status}");
        assert_eq!(status["stuck"][0]["case"], json!("c-000001"), "{status}");
        assert_eq!(status["waiting"].as_array().unwrap().len(), 1, "{status}");
        assert_eq!(status["waiting"][0]["case"], json!("c-000002"), "{status}");
    }

    #[test]
    fn incident_4_result_prod_size_anonymous_403_hands_off_to_named_seat() {
        let w = GateWorld::new("inc4-anon-403");
        let obs = "() => { throw new ObserverError(\"GITHUB_AUTH_MISSING\", \"GitHub API returned 403 with no credential\"); }";
        setup_gate_case(&w, "result.prod-size", obs, &["pr-505"]);

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        let status1 = w.status_json();
        assert_eq!(
            status1["instances"][0]["checkErrors"][0]["code"],
            json!("GITHUB_AUTH_MISSING"),
            "{status1}"
        );
        assert_eq!(status1["stuck"], json!([]), "{status1}");
        assert!(
            status1["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after GITHUB_AUTH_MISSING)"),
            "{status1}"
        );

        let pass2 = w.host_once();
        assert!(
            pass2.contains("STUCK_NOTICE target=role:operator"),
            "{pass2}"
        );
        assert!(
            w.wakes().contains("wake:operator:s-000001"),
            "{}",
            w.wakes()
        );
        assert_operator_received_notice(&w, "c-000001", "result.prod-size", "GITHUB_AUTH_MISSING");

        let status_json = w.status_json();
        assert_eq!(
            status_json["instances"][0]["checkErrors"][0]["code"],
            json!("GITHUB_AUTH_MISSING"),
            "{status_json}"
        );
        assert_eq!(
            status_json["stuck"][0]["case"],
            json!("c-000001"),
            "{status_json}"
        );
        let show_text = w.seat_show_text("s-000001");
        assert!(show_text.contains("GITHUB_AUTH_MISSING"), "{show_text}");
    }

    fn build_wake_installation(runner_bin: &Path) -> String {
        let bin = runner_bin.display();
        format!(
            concat!(
                "import {{ answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, type StandardSchema }} from \"telar/spec\";\n",
                "const operator = role(\"operator\", {{ view: \"all\" }});\n",
                "const worker = role(\"worker\", {{ view: \"blind\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [operator, worker] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => {{\n",
                "    const out = p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat, req.seat.role] }});\n",
                "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"wake failed\");\n",
                "    return {{ ref: out.stdout.trim(), state: \"idle\" }};\n",
                "  }},\n",
                "  poll: (req, p) => {{\n",
                "    p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref, \"poll\"] }});\n",
                "    return {{ ref: req.ref, state: \"idle\" }};\n",
                "  }},\n",
                "  end: (_req, _p) => {{}},\n",
                "}});\n",
                "const work = protocol(\"work\", {{ data: fields({{}}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
                "  step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(worker, empty)] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [operator, worker], classes: [ops], root: work, protocols: [work],\n",
                "    roster: {{ seating: {{}}, bindings: {{ operator: {{ by: \"all\" }}, worker: {{ by: \"case\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            bin = bin,
        )
    }

    #[test]
    fn incident_5_show_v2_wake_timeout_hands_off_to_named_seat() {
        let w = GateWorld::new("inc5-wake-timeout");
        let runner = write_runner_helper(&w);
        fs::write(&w.wake_fail, "worker\nshow/2 wake timeout after 10000ms\n").unwrap();
        fs::write(
            w.dir.join("installation.ts"),
            build_wake_installation(&runner),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" }, initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        let err_path = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut errs: Value =
            serde_json::from_str(&fs::read_to_string(&err_path).unwrap()).unwrap();
        errs["s-000001"]["nextRetryAtMs"] = json!(0);
        fs::write(&err_path, serde_json::to_string_pretty(&errs).unwrap()).unwrap();
        let pass2 = w.host_once();
        assert!(
            pass2.contains("STUCK_NOTICE target=role:operator"),
            "{pass2}"
        );
        let show = w.seat_show_json("s-000002");
        let notices: Vec<&Value> = show["unread"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == json!("stuck-notice") && m["case"] == json!("c-000001"))
            .collect();
        assert_eq!(notices.len(), 1, "{show}");
        let text = notices[0]["text"].as_str().unwrap();
        assert!(text.contains("show/2 wake timeout"), "{text}");
    }

    fn build_optional_and_conjunctive_installation(runner_bin: &Path) -> String {
        let bin = runner_bin.display();
        format!(
            concat!(
                "import {{ answer, check, contract, defineClass, defineInstallation, defineObserver, defineRunner, fields, installation, protocol, role, step, t, ObserverError, type StandardSchema }} from \"telar/spec\";\n",
                "const operator = role(\"operator\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [operator] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const refInput = contract(\"ref-input\", {{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const gateObs = defineObserver({{ id: \"acme/observe/gate/1\", params: anySchema, observe: ({{ check: name, args }}) => {{\n",
                "  const target = String(args[\"target\"] ?? \"\");\n",
                "  if (name === \"gate.pending\" || target === \"pending\") return {{ ok: null }};\n",
                "  throw new ObserverError(\"CHECK_ERROR\", `broken ${{name}} ${{target}}`);\n",
                "}} }});\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => {{\n",
                "    const out = p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat, req.seat.role] }});\n",
                "    return {{ ref: out.stdout.trim(), state: \"idle\" }};\n",
                "  }},\n",
                "  poll: (req, p) => {{ p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref, \"poll\"] }}); return {{ ref: req.ref, state: \"idle\" }}; }},\n",
                "  end: (_req, _p) => {{}},\n",
                "}});\n",
                "const pendingCheck = check(\"gate.pending\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const brokenCheck = check(\"gate.broken\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const data = fields({{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const optWork = protocol(\"opt-work\", {{ data, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"pass\", {{ from: \"waiting\", to: \"done\", needs: [brokenCheck({{ target: data.target }})] }}),\n",
                "  step(\"cancel\", {{ from: \"waiting\", to: \"done\", optional: true, needs: [answer(operator, empty)] }}),\n",
                "] }});\n",
                "const idleOpt = protocol(\"idle-opt\", {{ data: fields({{}}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
                "  step(\"close\", {{ from: \"open\", to: \"done\", optional: true, needs: [answer(operator, empty)] }}),\n",
                "] }});\n",
                "const conjWork = protocol(\"conj-work\", {{ data, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"ship\", {{ from: \"waiting\", to: \"done\", needs: [pendingCheck({{ target: data.target }}), brokenCheck({{ target: data.target }})] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [gateObs], runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [operator], classes: [ops], root: optWork, protocols: [optWork, idleOpt, conjWork],\n",
                "    roster: {{ seating: {{}}, bindings: {{ operator: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            bin = bin,
        )
    }

    #[test]
    fn broken_gate_hands_off_with_optional_step_and_keeps_idle_optional_case_live() {
        let w = GateWorld::new("gate-optional-step");
        let runner = write_runner_helper(&w);
        fs::write(
            w.dir.join("installation.ts"),
            build_optional_and_conjunctive_installation(&runner),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" }, initialCases: [{ kind: \"open\", protocol: \"opt-work\", data: { target: \"broken\" } }, { kind: \"open\", protocol: \"idle-opt\", data: {} }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        let status1 = w.status_json();
        assert_eq!(status1["stuck"], json!([]), "{status1}");
        assert!(
            status1["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after CHECK_ERROR)"),
            "{status1}"
        );

        let stderr = w.host_once();
        assert!(
            stderr.contains("STUCK_NOTICE target=role:operator") && stderr.contains("c-000001"),
            "{stderr}"
        );
        assert!(
            w.wakes().contains("wake:operator:s-000001"),
            "{}",
            w.wakes()
        );
        assert_operator_received_notice(&w, "c-000001", "gate.broken", "CHECK_ERROR");
        let status = w.status_json();
        let stuck_ids: Vec<&str> = status["stuck"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["case"].as_str())
            .collect();
        assert_eq!(stuck_ids, vec!["c-000001"], "{status}");
    }

    fn assert_conjunctive_cases_broken(w: &GateWorld) {
        let all_cases = w.cases_json(&[]);
        let stuck_cases = w.cases_json(&["--stuck"]);
        for doc in [&all_cases, &stuck_cases] {
            assert_eq!(doc["rows"][0]["waitingOn"], json!(["operator"]), "{doc}");
            assert_eq!(doc["rows"][0]["gateBroken"], json!(true), "{doc}");
        }
        assert!(w.cases_stuck_text().contains("[gate broken]"));
    }

    #[test]
    fn broken_gate_hands_off_on_mixed_pending_and_broken_conjunctive_step_and_clean_cases_json() {
        let w = GateWorld::new("gate-conjunctive");
        let runner = write_runner_helper(&w);
        fs::write(
            w.dir.join("installation.ts"),
            build_optional_and_conjunctive_installation(&runner),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" }, initialCases: [{ kind: \"open\", protocol: \"conj-work\", data: { target: \"pr-7\" } }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        assert!(
            w.cases_json(&[])["rows"][0].get("gateBroken").is_none(),
            "{}",
            w.cases_json(&[])
        );
        assert_eq!(w.cases_json(&["--stuck"])["rows"], json!([]));

        let stderr = w.host_once();
        assert!(
            stderr.contains("STUCK_NOTICE target=role:operator") && stderr.contains("c-000001"),
            "{stderr}"
        );
        assert_operator_received_notice(&w, "c-000001", "gate.broken", "CHECK_ERROR");
        assert_conjunctive_cases_broken(&w);
    }

    #[test]
    fn gate_notice_never_persists_or_logs_raw_observer_diagnostics() {
        let w = GateWorld::new("gate-safe-sentinel");
        let code_sentinel = "SYNTHETIC_CODE_SENTINEL_8841";
        let err_sentinel = "SENSITIVE_ERR_CRED_9f3a";
        let unobs_sentinel = "SENSITIVE_UNOBS_CRED_7c2e";
        let obs = format!(
            "({{ args }}) => {{ if (args[\"target\"] === \"err\") throw new ObserverError(\"{code_sentinel}\", \"leaked {err_sentinel}\"); return {{ ok: null, unobservable: \"leaked {unobs_sentinel}\" }}; }}"
        );
        setup_gate_case(&w, "gate.secret", &obs, &["err", "unobs"]);

        let pass1 = w.host_once();
        assert!(
            pass1.contains("STUCK_NOTICE target=role:operator") && pass1.contains("c-000002"),
            "{pass1}"
        );
        assert!(!pass1.contains("cases=c-000001"), "{pass1}");
        let pass1_case = w.case_text("c-000001");
        assert!(
            pass1_case.contains("(retrying after OBSERVER_ERROR)")
                && !pass1_case.contains(code_sentinel)
                && !pass1_case.contains(err_sentinel),
            "{pass1_case}"
        );

        let stderr = w.host_once();
        assert!(
            stderr.contains("STUCK_NOTICE target=role:operator") && stderr.contains("c-000001"),
            "{stderr}"
        );
        let payloads = w.trail_payloads();
        let stored = w.stuck_notices_raw();
        let show_json = w.seat_show_json("s-000001").to_string();
        let err_file =
            fs::read_to_string(w.xdg[2].join("telar/acme/check-errors.json")).unwrap_or_default();
        for (label, text) in [
            ("pass1-stderr", pass1.as_str()),
            ("stderr", stderr.as_str()),
            ("trail", payloads.as_str()),
            ("stuck-notices", stored.as_str()),
        ] {
            assert!(!text.contains(code_sentinel), "{label}: {text}");
            assert!(!text.contains(err_sentinel), "{label}: {text}");
            assert!(!text.contains(unobs_sentinel), "{label}: {text}");
        }
        assert!(!show_json.contains(code_sentinel), "{show_json}");
        assert!(!show_json.contains(err_sentinel), "{show_json}");
        assert!(!err_file.contains(code_sentinel), "{err_file}");
        assert!(payloads.contains("OBSERVER_ERROR"), "{payloads}");
        assert!(payloads.contains("unobservable"), "{payloads}");
    }

    fn build_anyof_and_lent_move_installation(runner_bin: &Path) -> String {
        let bin = runner_bin.display();
        format!(
            concat!(
                "import {{ anyOf, answer, caseRef, casesEnded, check, contract, defineClass, defineInstallation, defineObserver, defineRunner, fields, installation, openChild, protocol, role, step, t, ObserverError, type StandardSchema }} from \"telar/spec\";\n",
                "const gate = role(\"gate\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [gate] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const refInput = contract(\"ref-input\", {{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const gateObs = defineObserver({{ id: \"acme/observe/gate/1\", params: anySchema, observe: ({{ check: name, args }}) => {{\n",
                "  if (name === \"gate.pending\") return {{ ok: null }};\n",
                "  if (name === \"gate.denied\") return {{ ok: false }};\n",
                "  if (String(args[\"target\"]) === \"unobs\") return {{ ok: null, unobservable: \"child missing upstream ref\" }};\n",
                "  throw new ObserverError(\"CHECK_ERROR\", \"broken check\");\n",
                "}} }});\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => ({{ ref: p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat, req.seat.role] }}).stdout.trim(), state: \"idle\" }}),\n",
                "  poll: (req, p) => {{ p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref, \"poll\"] }}); return {{ ref: req.ref, state: \"idle\" }}; }},\n",
                "  end: (_req, _p) => {{}},\n",
                "}});\n",
                "const pCheck = check(\"gate.pending\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const dCheck = check(\"gate.denied\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const bCheck = check(\"gate.broken\", {{ input: refInput, observe: {{ observer: \"acme/observe/gate/1\", params: {{}} }} }});\n",
                "const anyData = fields({{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const anyWork = protocol(\"any-work\", {{ data: anyData, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"ship\", {{ from: \"waiting\", to: \"done\", needs: [anyOf(bCheck({{ target: anyData.target }}), dCheck({{ target: anyData.target }})), pCheck({{ target: anyData.target }})] }}),\n",
                "] }});\n",
                "const dep = protocol(\"dep\", {{ data: fields({{}}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
                "  step(\"close\", {{ from: \"open\", to: \"done\", needs: [answer(gate, empty)] }}),\n",
                "] }});\n",
                "const waitData = fields({{ target: t.string({{ nonEmpty: true }}), deps: t.array(caseRef) }});\n",
                "const waitWork = protocol(\"wait-work\", {{ data: waitData, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"finish\", {{ from: \"waiting\", to: \"done\", needs: [bCheck({{ target: waitData.target }}), casesEnded({{ field: waitData.deps }})] }}),\n",
                "] }});\n",
                "const childProto = protocol(\"child\", {{ data: anyData, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"done\", {{ from: \"waiting\", to: \"done\", needs: [bCheck({{ target: anyData.target }})] }}),\n",
                "] }});\n",
                "const parentProto = protocol(\"parent\", {{ data: fields({{}}), states: [\"start\", \"open\", \"done\"], start: \"start\", final: [\"done\"], steps: [\n",
                "  step(\"spawn\", {{ from: \"start\", to: \"open\", needs: [answer(gate, empty)], then: [openChild(childProto, {{ for: gate, data: {{ target: \"unobs\" }} }})] }}),\n",
                "  step(\"close\", {{ from: \"open\", to: \"done\", optional: true, needs: [answer(gate, empty)] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [gateObs], runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [gate], classes: [ops], root: anyWork, protocols: [anyWork, dep, waitWork, parentProto, childProto],\n",
                "    roster: {{ seating: {{}}, bindings: {{ gate: {{ by: \"ancestor\", protocol: \"parent\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            bin = bin,
        )
    }

    #[test]
    fn anyof_broken_denied_plus_pending_and_lent_move_and_gate_role_hand_off() {
        let w = GateWorld::new("gate-anyof-lent");
        let runner = write_runner_helper(&w);
        let inst = build_anyof_and_lent_move_installation(&runner)
            .replace("by: \"ancestor\", protocol: \"parent\"", "by: \"all\"");
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"gate\" }, initialCases: [{ kind: \"open\", protocol: \"dep\", data: {} }, { kind: \"open\", protocol: \"any-work\", data: { target: \"pr-1\" } }, { kind: \"open\", protocol: \"wait-work\", data: { target: \"pr-2\", deps: [\"c-000001\"] } }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);

        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        assert_eq!(w.status_json()["stuck"], json!([]));

        let stderr = w.host_once();
        assert!(
            stderr.contains("STUCK_NOTICE target=role:gate")
                && stderr.contains("c-000002")
                && stderr.contains("c-000003"),
            "{stderr}"
        );
        let status = w.status_json();
        let stuck_ids: Vec<&str> = status["stuck"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["case"].as_str())
            .collect();
        assert!(stuck_ids.contains(&"c-000002"), "{status}");
        assert!(stuck_ids.contains(&"c-000003"), "{status}");

        fs::write(w.xdg[2].join("telar/acme/check-errors.json"), "{").unwrap();
        let torn = w.status_json();
        let torn_stuck: Vec<&str> = torn["stuck"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["case"].as_str())
            .collect();
        assert!(torn_stuck.contains(&"c-000002"), "{torn}");
        assert!(torn_stuck.contains(&"c-000003"), "{torn}");
    }

    #[test]
    fn ancestor_bound_all_view_seat_enriches_child_unobservable_notice_in_show() {
        let w = GateWorld::new("gate-ancestor-show");
        let runner = write_runner_helper(&w);
        let inst = build_anyof_and_lent_move_installation(&runner).replace(
            "root: anyWork, protocols: [anyWork, dep, waitWork, parentProto, childProto]",
            "root: parentProto, protocols: [parentProto, childProto]",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"gate\" }, initialCases: [{ kind: \"open\", protocol: \"parent\", data: {} }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let draft = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001"])
            .assert()
            .code(0);
        let ans_path = w.dir.join("spawn.json");
        fs::write(&ans_path, &draft.get_output().stdout).unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001"])
            .arg(&ans_path)
            .assert()
            .code(0);
        w.host_once();

        let show_text = w.seat_show_text("s-000001");
        assert!(
            show_text.contains("child missing upstream ref"),
            "{show_text}"
        );
    }

    fn build_release_published_installation(
        runner_bin: &Path,
        check_bin: &Path,
        block_bin: &Path,
    ) -> String {
        let bin = runner_bin.display();
        let chk = check_bin.display();
        let blk = block_bin.display();
        format!(
            concat!(
                "import {{ answer, check, contract, defineClass, defineInstallation, defineObserver, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "const operator = role(\"operator\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [operator] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const relIn = contract(\"rel-in\", {{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const relObs = defineObserver({{ id: \"acme/observe/release/1\", params: anySchema, observe: ({{ args }}, p) => {{\n",
                "  const out = p.process({{ executable: \"{chk}\", args: [], stdin: String(args[\"version\"]) }});\n",
                "  if (out.stdout.trim() === \"block\") {{\n",
                "    p.process({{ executable: \"{blk}\", args: [], timeoutMs: 120 }});\n",
                "  }}\n",
                "  return JSON.parse(out.stdout);\n",
                "}} }});\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => ({{ ref: p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat, req.seat.role] }}).stdout.trim(), state: \"idle\" }}),\n",
                "  poll: (req, p) => {{ p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref, \"poll\"] }}); return {{ ref: req.ref, state: \"idle\" }}; }},\n",
                "  end: (_req, _p) => {{}},\n",
                "}});\n",
                "const published = check(\"release.published\", {{ input: relIn, observe: {{ observer: \"acme/observe/release/1\", params: {{}} }} }});\n",
                "const data = fields({{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const release = protocol(\"release\", {{ data, states: [\"waiting\", \"done\"], start: \"waiting\", final: [\"done\"], steps: [\n",
                "  step(\"finish\", {{ from: \"waiting\", to: \"done\", needs: [published({{ version: data.version }})] }}),\n",
                "  step(\"cancel\", {{ from: \"waiting\", to: \"done\", optional: true, needs: [answer(operator, empty)] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [relObs], runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [operator], classes: [ops], root: release, protocols: [release],\n",
                "    roster: {{ seating: {{}}, bindings: {{ operator: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}, {{ executable: \"{chk}\", args: [] }}, {{ executable: \"{blk}\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            bin = bin,
            chk = chk,
            blk = blk,
        )
    }

    fn assert_transient_timeout_status_and_case(w: &GateWorld) {
        let status = w.status_json();
        assert_eq!(status["stuck"], json!([]), "{status}");
        let errs = status["instances"][0]["checkErrors"].as_array().unwrap();
        assert_eq!(errs.len(), 2, "{status}");
        assert!(
            errs.iter().all(|e| e["code"] == json!("OBSERVER_ERROR")
                && e["message"].as_str().unwrap().contains("timed out")),
            "{status}"
        );
        for item in status["waiting"].as_array().unwrap() {
            assert!(
                item["missing"]
                    .as_str()
                    .unwrap()
                    .contains("(retrying after OBSERVER_ERROR)"),
                "{status}"
            );
        }
        let status_text = w.status_text();
        assert!(
            status_text.contains("check error")
                && status_text.contains("(retrying after OBSERVER_ERROR)")
                && !status_text.contains("[gate broken]"),
            "{status_text}"
        );
        let case1 = w.case_json("c-000001");
        assert_eq!(case1["status"]["kind"], json!("waiting"), "{case1}");
        assert!(
            case1["status"]["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after OBSERVER_ERROR)"),
            "{case1}"
        );
    }

    fn assert_transient_timeout_show_and_cases(w: &GateWorld) {
        for show in [
            w.seat_show_json("s-000001"),
            w.seat_show_full_json("s-000001"),
        ] {
            assert_eq!(show["unread"], json!([]), "{show}");
            assert_eq!(show["waiting"].as_array().unwrap().len(), 2, "{show}");
            for row in show["waiting"].as_array().unwrap() {
                assert!(row.get("stuck").is_none(), "{show}");
                assert!(
                    row["missing"]
                        .as_str()
                        .unwrap()
                        .contains("(retrying after OBSERVER_ERROR)"),
                    "{show}"
                );
            }
        }
        let all_cases = w.cases_json(&[]);
        assert!(
            all_cases["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("gateBroken").is_none()),
            "{all_cases}"
        );
        assert_eq!(w.cases_json(&["--stuck"])["rows"], json!([]));
    }

    fn assert_transient_timeout_views(w: &GateWorld) {
        assert_transient_timeout_status_and_case(w);
        assert_transient_timeout_show_and_cases(w);
    }

    fn setup_release_timeout_world() -> GateWorld {
        let w = GateWorld::new("gate-release-timeout");
        let runner = write_runner_helper(&w);
        let block_bin = w.bin.join("block-io");
        let fifo = w.dir.join("block.fifo");
        write_exec(
            &block_bin,
            &format!(
                "#!/bin/sh\nfifo=\"{}\"\n[ -p \"$fifo\" ] || mkfifo \"$fifo\"\nread _ < \"$fifo\"\n",
                fifo.display()
            ),
        );
        fs::write(
            w.dir.join("installation.ts"),
            build_release_published_installation(&runner, &w.check_script, &block_bin),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" }, initialCases: [{ kind: \"open\", protocol: \"release\", data: { version: \"v6.7.0\" } }, { kind: \"open\", protocol: \"release\", data: { version: \"v6.7.1\" } }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
        w
    }

    #[test]
    fn transient_release_published_timeout_raises_no_stuck_notice_unless_repeated() {
        let w = setup_release_timeout_world();

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf 'block'\n");
        let pass1 = w.host_once();
        assert!(!pass1.contains("STUCK_NOTICE"), "{pass1}");
        assert!(w.wakes().is_empty(), "{}", w.wakes());
        assert_transient_timeout_views(&w);

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        let pass2 = w.host_once();
        assert!(!pass2.contains("STUCK_NOTICE"), "{pass2}");
        let clean = w.status_json();
        assert!(
            clean["instances"][0].get("checkErrors").is_none(),
            "{clean}"
        );
        assert_eq!(clean["stuck"], json!([]), "{clean}");
        assert!(
            clean["waiting"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| !i["missing"].as_str().unwrap().contains("retrying")),
            "{clean}"
        );

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf 'block'\n");
        let pass3 = w.host_once();
        assert!(!pass3.contains("STUCK_NOTICE"), "{pass3}");
        assert_transient_timeout_views(&w);

        w.set_check_script(
            "#!/bin/sh\nread ver\nif [ \"$ver\" = \"v6.7.0\" ]; then\n  printf 'block'\nelse\n  printf '{\"ok\":null}'\nfi\n",
        );
        let pass4 = w.host_once();
        assert!(
            pass4.contains("STUCK_NOTICE target=role:operator")
                && pass4.contains("cases=c-000001")
                && !pass4.contains("c-000002"),
            "{pass4}"
        );
        assert_operator_received_notice(&w, "c-000001", "release.published", "OBSERVER_ERROR");
        let broken = w.status_json();
        assert_eq!(broken["stuck"].as_array().unwrap().len(), 1, "{broken}");
        assert_eq!(broken["stuck"][0]["case"], json!("c-000001"), "{broken}");
        assert_eq!(broken["waiting"].as_array().unwrap().len(), 1, "{broken}");
        assert_eq!(broken["waiting"][0]["case"], json!("c-000002"), "{broken}");
    }

    fn setup_seated_waiting_case(w: &GateWorld) {
        let runner = write_runner_helper(w);
        let inst = build_check_installation("release.published", &runner, script_observer_js())
            .replace("__CHECK__", &w.check_script.display().to_string())
            .replace(
                "step(\"pass\", { from: \"waiting\", to: \"done\", needs: [gate({ target: data.target })] }),",
                "step(\"pass\", { from: \"waiting\", to: \"done\", needs: [gate({ target: data.target })] }),\n  step(\"cancel\", { from: \"waiting\", to: \"done\", optional: true, needs: [answer(worker, empty)] }),",
            );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\", roles: { worker: { manual: true } } }, initialCases: [{ kind: \"open\", protocol: \"work\", data: { target: \"v6.3.2\" } }] } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    fn assert_waiting_reason_across_views(w: &GateWorld, reason: &str) {
        w.telar().args(["status", "--check"]).assert().code(0);
        let status_json = w.status_json();
        assert_eq!(status_json["stuck"], json!([]), "{status_json}");
        let status_text = w.status_text();
        assert!(
            status_text.contains(reason) && !status_text.contains("gate broken"),
            "{status_text}"
        );
        let cases_out = w.telar().arg("cases").assert().code(0);
        let cases_text = String::from_utf8(cases_out.get_output().stdout.clone()).unwrap();
        assert!(
            cases_text.contains(reason) && !cases_text.contains("gate broken"),
            "{cases_text}"
        );
        assert!(
            !w.cases_stuck_text().contains("c-000001"),
            "{}",
            w.cases_stuck_text()
        );
        let cases_json = w.cases_json(&[]);
        assert!(
            cases_json["rows"][0].get("gateBroken").is_none(),
            "{cases_json}"
        );
        assert!(
            cases_json["rows"][0]["missing"]
                .as_str()
                .unwrap_or("")
                .contains(reason),
            "{cases_json}"
        );
        let detail_text = w.case_text("c-000001");
        assert!(
            detail_text.contains("release.published") && detail_text.contains(reason),
            "{detail_text}"
        );
        for show_doc in [
            w.seat_show_json("s-000001"),
            w.seat_show_full_json("s-000001"),
        ] {
            assert!(show_doc["waiting"][0].get("stuck").is_none(), "{show_doc}");
            let missing = show_doc["waiting"][0]["missing"].as_str().unwrap_or("");
            assert!(
                missing.contains("release.published") && missing.contains(reason),
                "{show_doc}"
            );
        }
        assert!(w.seat_show_text("s-000001").contains(reason));
    }

    #[test]
    fn not_yet_gate_reads_as_waiting_across_views_without_stuck_notice() {
        let w = GateWorld::new("gate-waiting-not-yet");
        let reason = "release v6.3.2 is not published yet";
        w.set_check_script(&format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '{{\"ok\":null,\"waiting\":\"{reason}\"}}'\n"
        ));
        setup_seated_waiting_case(&w);

        let err1 = w.host_once();
        let wait_file = w.xdg[2].join("telar/acme/check-waiting.json");
        let first: Value = serde_json::from_str(&fs::read_to_string(&wait_file).unwrap()).unwrap();
        let err2 = w.host_once();
        let second: Value = serde_json::from_str(&fs::read_to_string(&wait_file).unwrap()).unwrap();
        assert!(!err1.contains("STUCK_NOTICE") && !err2.contains("STUCK_NOTICE"));
        assert!(w.wakes().is_empty(), "{}", w.wakes());
        assert!(!w.stuck_notices_raw().contains("gate:"));
        assert_eq!(first, second);
        assert_waiting_reason_across_views(&w, reason);

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        w.host_once();
        assert!(!w.status_text().contains(reason));
        assert!(!w.case_text("c-000001").contains(reason));
        assert!(!w.seat_show_text("s-000001").contains(reason));

        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n");
        w.host_once();
        assert_eq!(w.case_json("c-000001")["state"], json!("done"));
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(&wait_file).unwrap()).unwrap(),
            json!({})
        );
        assert!(!w.stuck_notices_raw().contains("gate:"));
    }

    #[test]
    fn waiting_beside_invalid_fields_refuses_and_marks_gate_broken_after_two_passes() {
        let w = GateWorld::new("gate-waiting-invalid");
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        setup_gate_case(&w, "release.published", script_observer_js(), &["v6.3.2"]);
        let bad_replies = [
            r#"{"ok":true,"waiting":"x"}"#,
            r#"{"ok":false,"waiting":"x"}"#,
            r#"{"ok":null,"waiting":""}"#,
            r#"{"ok":null,"waiting":7}"#,
            r#"{"ok":null,"waiting":"x","unobservable":"y"}"#,
            r#"{"ok":null,"waiting":"x","evidence":{"refs":[{"kind":"url","id":"u"}]}}"#,
        ];
        for body in bad_replies {
            w.set_check_script(&format!("#!/bin/sh\ncat >/dev/null\nprintf '{body}'\n"));
            w.host_once();
            w.host_once();
            let status_json = w.status_json();
            assert_eq!(
                status_json["instances"][0]["checkErrors"][0]["code"],
                json!("INVALID_OBSERVER_RESPONSE"),
                "{body}: {status_json}"
            );
            let status_text = w.status_text();
            assert!(status_text.contains("gate broken"), "{body}: {status_text}");
            let wait_file = w.xdg[2].join("telar/acme/check-waiting.json");
            assert_eq!(
                serde_json::from_str::<Value>(&fs::read_to_string(&wait_file).unwrap()).unwrap(),
                json!({})
            );
        }
    }
}
