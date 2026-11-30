#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    #[derive(Clone, Copy)]
    enum GrantMode {
        Granted,
        Denied,
    }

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

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn observer_spec(obs_path: &str, mode: GrantMode) -> Value {
        let grants = match mode {
            GrantMode::Granted => {
                json!({ "telar.std": { "process": [{ "executable": obs_path, "args": [] }] } })
            }
            GrantMode::Denied => json!({}),
        };
        json!({
            "format": "telar.spec/1",
            "name": "obs-host",
            "governedBy": "ops",
            "schemas": {
                "item": { "kind": "struct", "fields": { "repo": { "schema": { "kind": "string", "nonEmpty": true } } } }
            },
            "classes": { "ops": { "authorizedRoles": ["worker"], "requires": [], "admitsImpossible": false } },
            "roles": { "worker": { "view": "all" } },
            "checks": {
                "health.ok": {
                    "input": "item",
                    "observe": {
                        "observer": "telar.std/observe/command/1",
                        "params": { "executable": obs_path, "args": [] }
                    }
                }
            },
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "item",
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{ "kind": "check", "check": "health.ok", "args": { "repo": { "$field": "repo" } } }],
                        "then": []
                    }]
                }
            },
            "roster": { "seating": {}, "caps": {}, "grants": grants }
        })
    }

    fn setup_command_observer(h: &HostHarness, mode: GrantMode) {
        let obs_script = h.config_dir.join("measure-check.sh");
        write_exec(
            &obs_script,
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
        let spec = observer_spec(&obs_script.display().to_string(), mode);
        let install_js = format!(
            concat!(
                "export const declare = {{ type: \"declare\", v: 1, name: \"acme\", fills: [], capabilities: [] }};\n",
                "export const acme = {{ config: (c) => c }};\n",
                "export function call(req) {{\n",
                "  if (req.point === \"install:admit\") return {{ type: \"answer\", id: req.id, value: [] }};\n",
                "  if (req.point === \"install:pack\") return {{ type: \"answer\", id: req.id, value: [] }};\n",
                "  if (req.point === \"install:spec\") return {{ type: \"answer\", id: req.id, value: {spec} }};\n",
                "  return {{ type: \"answer\", id: req.id, value: {{}} }};\n",
                "}}\n"
            ),
            spec = spec
        );
        fs::write(h.config_dir.join("acme.mjs"), install_js).unwrap();
        let config_ts = format!(
            concat!(
                "import {{ acme }} from \"./acme.mjs\";\n",
                "export default acme.config({{\n",
                "  name: \"obs-host\",\n",
                "  checks: {{ command: [{fallback:?}] }},\n",
                "  initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ repo: \"api\" }} }}]\n",
                "}});\n"
            ),
            fallback = fallback.display().to_string()
        );
        fs::write(h.config_dir.join("telar.config.ts"), config_ts).unwrap();
        h.telar().arg("check").assert().code(0);
    }

    #[test]
    fn host_runs_declared_command_observer_under_grants_and_skips_legacy_command() {
        let h = HostHarness::new("host-obs-ok");
        setup_command_observer(&h, GrantMode::Granted);
        let out = h
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let view: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(view["awaitedChecks"], json!([]));
        assert!(
            !h.fallback_marker.exists(),
            "check with observe must never be sent to checks.command"
        );
    }

    #[test]
    fn host_refuses_ungranted_observer_with_grant_refused_code() {
        let h = HostHarness::new("host-obs-denied");
        setup_command_observer(&h, GrantMode::Denied);
        let out = h
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(1)
            .get_output()
            .stderr
            .clone();
        let err = String::from_utf8(out).unwrap();
        assert!(err.contains("GRANT_REFUSED"), "unexpected stderr: {err}");
        assert!(
            !h.fallback_marker.exists(),
            "refused observer must never fall back to checks.command"
        );
    }
}
