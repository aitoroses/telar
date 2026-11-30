#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_scratch::{Scratch, scratch};

    const SHOW_SCHEMA: &str = include_str!("../../../docs/design/telar.show.v1.schema.json");

    struct HostHarness {
        _root: Scratch,
        config_dir: PathBuf,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        fallback_marker: PathBuf,
    }

    impl HostHarness {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let config_dir = root.join("team-config");
            let xdg_config = root.join("xdg-config");
            let xdg_data = root.join("xdg-data");
            let xdg_state = root.join("xdg-state");
            fs::create_dir_all(&config_dir).unwrap();
            let fallback_marker = root.join("legacy-checks-command-called");
            Self {
                _root: root,
                config_dir,
                xdg_config,
                xdg_data,
                xdg_state,
                fallback_marker,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.config_dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state);
            cmd
        }
    }

    fn parse_show(bytes: &[u8]) -> Value {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let schema = parse_exact_json(SHOW_SCHEMA).unwrap();
        let exact = parse_exact_json(&text).unwrap();
        let errors = validate_json_schema(&schema, &[], &exact);
        assert!(errors.is_empty(), "{text} breaks telar.show/1: {errors:?}");
        serde_json::from_str(&text).unwrap()
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    const INST: &str = concat!(
        "import { check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { commandObserver } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const item = contract(\"item\", { repo: t.string({ nonEmpty: true }) });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }) });\n",
        "const observed = (id: string, executable: string) => check(id, { input: item, observe: { observer: \"telar.std/observe/command/1\", params: { executable, args: [] } } });\n",
        "const work = (name: string, c: ReturnType<typeof observed>) => protocol(name, { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"],\n",
        "  steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [c({ repo: data.repo })] })] });\n",
        "const granted = work(\"granted-work\", observed(\"health.granted\", \"__GRANTED__\"));\n",
        "const denied = work(\"denied-work\", observed(\"health.denied\", \"__DENIED__\"));\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [commandObserver], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, governedBy: ops, roles: [w], classes: [ops], root: granted, protocols: [granted, denied],\n",
        "    roster: { seating: {}, caps: {}, grants: { \"telar.std\": { process: [{ executable: \"__GRANTED__\", args: [] }] } } },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    fn setup_dual_observers(h: &HostHarness, initial_cases: &Value) {
        let granted = h.config_dir.join("granted-check.sh");
        write_exec(
            &granted,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true,\"evidence\":{\"durationMs\":120,\"readings\":{\"lint-warnings\":0,\"test-duration\":1420}}}\\n'\n",
        );
        let denied = h.config_dir.join("denied-check.sh");
        write_exec(
            &denied,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}\\n'\n",
        );
        let fallback = h.config_dir.join("legacy-check.sh");
        write_exec(
            &fallback,
            &format!(
                "#!/bin/sh\ntouch {}\nprintf '{{\"ok\":false}}\\n'\n",
                h.fallback_marker.display()
            ),
        );
        let inst = INST
            .replace("__GRANTED__", &granted.display().to_string())
            .replace("__DENIED__", &denied.display().to_string());
        fs::write(h.config_dir.join("installation.ts"), inst).unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config_ts = format!(
            concat!(
                "import {{ acme }} from \"./installation.ts\";\n",
                "export default acme.config({{\n",
                "  name: \"obs-host\",\n",
                "  seating: {{ roles: {{ worker: {{ manual: true }} }} }},\n",
                "  checks: {{ command: [{fallback:?}] }},\n",
                "  initialCases: {initial_cases}\n",
                "}} as never);\n"
            ),
            fallback = fallback.display().to_string(),
            initial_cases = initial_cases
        );
        fs::write(h.config_dir.join("telar.config.ts"), config_ts).unwrap();
        h.telar().arg("check").assert().code(0);
    }

    #[test]
    fn host_runs_declared_command_observer_under_grants_and_skips_legacy_command() {
        let h = HostHarness::new("host-obs-ok");
        setup_dual_observers(
            &h,
            &json!([{ "kind": "open", "protocol": "granted-work", "data": { "repo": "api" } }]),
        );
        h.telar()
            .args(["host", "--once"])
            .assert()
            .code(0)
            .stdout("");
        let out = h
            .telar()
            .arg("status")
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let view = parse_show(&out);
        assert_eq!(view["awaitedChecks"], json!([]));
        assert!(
            !h.fallback_marker.exists(),
            "check with observe must never be sent to checks.command"
        );
        h.telar().arg("replay").assert().code(0);
        let conn = Connection::open(h.xdg_data.join("telar/obs-host/trail.sqlite")).unwrap();
        let payload_raw: String = conn
            .query_row(
                "SELECT payload FROM facts WHERE kind = 'check-observed' LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let payload: Value = serde_json::from_str(&payload_raw).unwrap();
        assert_eq!(payload["evidence"]["durationMs"], json!(120));
        assert_eq!(
            payload["evidence"]["readings"]["test-duration"],
            json!(1420)
        );
    }

    #[test]
    fn host_isolates_denied_observer_per_check_while_observing_granted_check() {
        let h = HostHarness::new("host-obs-partial");
        setup_dual_observers(
            &h,
            &json!([
                { "kind": "open", "protocol": "denied-work", "data": { "repo": "broken" } },
                { "kind": "open", "protocol": "granted-work", "data": { "repo": "ok" } }
            ]),
        );
        let output = h
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .clone();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("GRANT_REFUSED"),
            "unexpected stderr: {stderr}"
        );
        assert_eq!(output.stdout, b"");
        let status = h.telar().arg("status").assert().code(0);
        let view = parse_show(&status.get_output().stdout);
        let awaited = view["awaitedChecks"].as_array().unwrap();
        assert_eq!(
            awaited.len(),
            1,
            "granted check should have been observed: {view}"
        );
        assert_eq!(awaited[0]["check"], json!("health.denied"));
        assert_eq!(awaited[0]["error"]["code"], json!("GRANT_REFUSED"));
        assert_ne!(awaited[0]["error"]["fix"].as_str().unwrap_or(""), "");

        let show_out = h
            .telar()
            .arg("status")
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let show_view = parse_show(&show_out);
        assert_eq!(
            show_view["awaitedChecks"][0]["error"]["code"],
            json!("GRANT_REFUSED")
        );
        assert!(
            !h.fallback_marker.exists(),
            "refused observer must never fall back to checks.command"
        );
    }
}
