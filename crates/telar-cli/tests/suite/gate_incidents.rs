#[cfg(test)]
mod tests {
    use assert_cmd::Command;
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
                .env("XDG_STATE_HOME", &self.xdg[2]);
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

        fn case_text(&self, cid: &str) -> String {
            let out = self.telar().args(["case", cid]).assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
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

        fn seat_show_text(&self, seat: &str) -> String {
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .arg("show")
                .assert()
                .code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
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

    #[test]
    fn incident_2_pr_title_startup_failure_hands_off_to_named_seat() {
        let w = GateWorld::new("inc2-startup");
        w.set_check_script(
            "#!/bin/sh\ncat >/dev/null\necho 'pr-title.yml startup_failure: workflow never started' >&2\nexit 1\n",
        );
        setup_gate_case(&w, "ci.pr-title", script_observer_js(), &["pr-502"]);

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
        assert_operator_received_notice(&w, "c-000001", "ci.pr-title", "startup_failure");
        let case_out = w.case_text("c-000001");
        assert!(
            case_out.contains("stuck [gate broken]: gate broken (ci.pr-title"),
            "{case_out}"
        );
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
        assert_operator_received_notice(&w, "c-000001", "ci.check-guild", "timed out");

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
        assert!(
            show_text.contains("GITHUB_AUTH_MISSING") && show_text.contains("403"),
            "{show_text}"
        );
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
}
