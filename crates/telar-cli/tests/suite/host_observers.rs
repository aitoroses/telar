#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::thread;
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_scratch::{Scratch, scratch};

    const STATUS_SCHEMA: &str = include_str!("../../../../docs/design/telar.status.v2.schema.json");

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
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                );
            cmd
        }
    }

    fn parse_show(bytes: &[u8]) -> Value {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let schema = parse_exact_json(STATUS_SCHEMA).unwrap();
        let exact = parse_exact_json(&text).unwrap();
        let errors = validate_json_schema(&schema, &[], &exact);
        assert!(
            errors.is_empty(),
            "{text} breaks telar.status/2: {errors:?}"
        );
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
        "    name, roles: [w], classes: [ops], root: granted, protocols: [granted, denied],\n",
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
            .args(["status", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let view = parse_show(&out);
        assert_eq!(view["waiting"], json!([]));
        assert!(view["instances"][0].get("checkErrors").is_none(), "{view}");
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
        let status = h.telar().args(["status", "--json"]).assert().code(0);
        let view = parse_show(&status.get_output().stdout);
        let errors = view["instances"][0]["checkErrors"].as_array().unwrap();
        assert_eq!(
            errors.len(),
            1,
            "granted check should have been observed: {view}"
        );
        assert_eq!(errors[0]["check"], json!("health.denied"));
        assert_eq!(errors[0]["code"], json!("GRANT_REFUSED"));
        assert_ne!(errors[0]["fix"].as_str().unwrap_or(""), "");

        let show_out = h
            .telar()
            .args(["status", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let show_view = parse_show(&show_out);
        assert_eq!(
            show_view["instances"][0]["checkErrors"][0]["code"],
            json!("GRANT_REFUSED")
        );
        assert!(
            !h.fallback_marker.exists(),
            "refused observer must never fall back to checks.command"
        );
    }

    fn http_inst(authority: &str, imp: &str, obs: &str) -> String {
        format!(
            concat!(
                "import {{ check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t }} from \"telar/spec\";\n",
                "{imp}",
                "const w = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [w] }});\n",
                "const headIn = contract(\"head-in\", {{ head: t.string({{ nonEmpty: true }}) }});\n",
                "const data = fields({{ head: t.string({{ nonEmpty: true }}) }});\n",
                "const seen = check(\"prod.seen\", {{ input: headIn, observe: {{ observer: \"telar.std/observe/http-status/1\", params: {{ url: \"http://{authority}/health\", expectStatus: 200, versionField: \"sha\", head: {{ $check: \"head\" }}, secretRef: \"env:API_TOK\" }} }} }});\n",
                "const ship = protocol(\"ship\", {{ data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [seen({{ head: data.head }})] }})] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: {obs}, capabilities: [\"network\"], spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [w], classes: [ops], root: ship, protocols: [ship], roster: {{ seating: {{}}, caps: {{}}, grants: {{ \"telar.std\": {{ network: [{{ scheme: \"http\", authority: \"{authority}\", methods: [\"GET\"], pathPrefixes: [\"/health\"], secrets: [\"env:API_TOK\"] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            imp = imp,
            obs = obs,
            authority = authority,
        )
    }

    fn serve_once(listener: TcpListener, body: &'static str) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 2048];
            let n = s.read(&mut buf).unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        })
    }

    fn assert_trail_free_of(h: &HostHarness, name: &str, sentinel: &str) {
        let conn = Connection::open(h.xdg_data.join(format!("telar/{name}/trail.sqlite"))).unwrap();
        let mut stmt = conn.prepare("SELECT payload FROM facts").unwrap();
        for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            assert!(!row.unwrap().contains(sentinel));
        }
    }

    fn serve_many(
        listener: TcpListener,
        bodies: &'static [&'static str],
    ) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let mut seen = Vec::new();
            for body in bodies {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 2048];
                let n = s.read(&mut buf).unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
            seen
        })
    }

    fn gh_loopback_inst(authority: &str) -> String {
        format!(
            concat!(
                "import {{ check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t }} from \"telar/spec\";\n",
                "import {{ githubChecksObserver }} from \"telar/std\";\n",
                "const w = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [w] }});\n",
                "const headIn = contract(\"head-in\", {{ head: t.string({{ nonEmpty: true }}) }});\n",
                "const data = fields({{ head: t.string({{ nonEmpty: true }}) }});\n",
                "const ci = check(\"ci.green\", {{ input: headIn, observe: {{ observer: \"telar.std/observe/github-checks/1\", params: {{ owner: \"acme\", name: \"api\", required: [\"lint\"], head: {{ $check: \"head\" }}, apiScheme: \"http\", apiAuthority: \"{authority}\" }} }} }});\n",
                "const ship = protocol(\"ship\", {{ data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [ci({{ head: data.head }})] }})] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [githubChecksObserver], capabilities: [\"network\"], spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [w], classes: [ops], root: ship, protocols: [ship], roster: {{ seating: {{}}, caps: {{}}, grants: {{ \"telar.std\": {{ network: [{{ scheme: \"http\", authority: \"{authority}\", methods: [\"GET\"], pathPrefixes: [\"/repos/acme/api/commits/\"] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            authority = authority
        )
    }

    fn write_ship_config(h: &HostHarness, name: &str) {
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: {name:?}, seating: {{ roles: {{ worker: {{ manual: true }} }} }}, initialCases: [{{ kind: \"open\", protocol: \"ship\", data: {{ head: \"abc1234\" }} }}] }} as never);\n"
        );
        fs::write(h.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn assert_obs_secret_clean(
        h: &HostHarness,
        host_stderr: &[u8],
        status_out: &[u8],
        sentinel: &str,
    ) {
        assert!(!String::from_utf8_lossy(host_stderr).contains(sentinel));
        assert!(!String::from_utf8_lossy(status_out).contains(sentinel));
        assert_trail_free_of(h, "acme", sentinel);
    }

    fn setup_http_obs(h: &HostHarness, authority: &str) {
        fs::write(
            h.config_dir.join("installation.ts"),
            http_inst(authority, "", "[]"),
        )
        .unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_ship_config(h, "acme");
        let err = h
            .telar()
            .arg("check")
            .assert()
            .code(1)
            .get_output()
            .stdout
            .clone();
        assert_eq!(parse_refusal(&err)["code"], "UNKNOWN_OBSERVER");
        let imp = "import { httpStatusObserver } from \"telar/std\";\n";
        fs::write(
            h.config_dir.join("installation.ts"),
            http_inst(authority, imp, "[httpStatusObserver]"),
        )
        .unwrap();
        h.telar().arg("update").assert().code(0);
        h.telar().arg("check").assert().code(0);
    }

    #[test]
    fn host_dispatches_http_status_observer_in_ts_and_requires_declaration() {
        let h = HostHarness::new("host-obs-ts-http");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        setup_http_obs(&h, &authority);
        let sentinel = "FAKE_OBS_SECRET_554";
        let srv = serve_once(listener, r#"{"sha":"abc1234"}"#);
        let host_out = h
            .telar()
            .env("API_TOK", sentinel)
            .args(["host", "--once"])
            .assert()
            .code(0)
            .stdout("")
            .get_output()
            .clone();
        let status_out = h
            .telar()
            .args(["status", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        assert_eq!(parse_show(&status_out)["waiting"], json!([]));
        assert!(
            srv.join()
                .unwrap()
                .contains(&format!("Authorization: Bearer {sentinel}"))
        );
        assert_obs_secret_clean(&h, &host_out.stderr, &status_out, sentinel);
        h.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn github_checks_observer_does_not_send_github_bearer_to_non_github_origin() {
        let h = HostHarness::new("host-obs-gh-loopback");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        fs::write(
            h.config_dir.join("installation.ts"),
            gh_loopback_inst(&authority),
        )
        .unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"obs-gh\", seating: { roles: { worker: { manual: true } } }, initialCases: [{ kind: \"open\", protocol: \"ship\", data: { head: \"abc1234\" } }] } as never);\n";
        fs::write(h.config_dir.join("telar.config.ts"), cfg).unwrap();
        h.telar().arg("check").assert().code(0);
        let srv = serve_many(
            listener,
            &[
                r#"{"check_runs":[{"id":1,"name":"lint","status":"completed","conclusion":"success"}]}"#,
                r#"{"statuses":[]}"#,
            ],
        );
        let sentinel = "FAKE_GH_SENTINEL_991";
        h.telar()
            .env("GH_TOKEN", sentinel)
            .args(["host", "--once"])
            .assert()
            .code(0)
            .stdout("");
        let reqs = srv.join().unwrap();
        assert_eq!(reqs.len(), 2);
        for req in &reqs {
            assert!(
                !req.to_ascii_lowercase().contains("authorization:"),
                "{req}"
            );
            assert!(!req.contains(sentinel));
        }
        assert_trail_free_of(&h, "obs-gh", sentinel);
        let view = parse_show(
            &h.telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout,
        );
        assert_eq!(view["waiting"], json!([]));
    }

    const PULL_INST: &str = concat!(
        "import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const pr = contract(\"pr\", { repo: t.string({ nonEmpty: true }) });\n",
        "const params: StandardSchema<{ readonly executable: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: { executable: String(Reflect.get(Object(raw), \"executable\")) } }) } };\n",
        "const pull = defineObserver({ id: \"acme/observe/pull/1\", params, observe: ({ args, params }, powers) => {\n",
        "  const out = powers.process({ executable: params.executable, args: [], stdin: String(args[\"repo\"]) }).stdout.trim();\n",
        "  return out === \"merged\" ? { ok: true } : out === \"none\" ? { ok: null, unobservable: \"no pull request has head\" } : { ok: null };\n",
        "} });\n",
        "const merged = check(\"github.merged\", { input: pr, observe: { observer: \"acme/observe/pull/1\", params: { executable: \"__PULLS__\" } } });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }), n: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"],\n",
        "  steps: [step(\"merged\", { from: \"open\", to: \"done\", needs: [merged({ repo: data.repo })] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [pull], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: __GRANTS__ } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn stuck_lines(h: &HostHarness) -> Vec<String> {
        let out = h
            .telar()
            .arg("check")
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let out = String::from_utf8(out).unwrap();
        out.lines()
            .filter(|l| l.starts_with("STUCK "))
            .map(str::to_owned)
            .collect()
    }

    fn unobservable(h: &HostHarness) -> Vec<(Value, Value)> {
        let out = h.telar().args(["status", "--json"]).assert().code(0);
        let view = parse_show(&out.get_output().stdout);
        view["instances"][0]
            .get("unobservable")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|u| (u["args"]["repo"].clone(), u.clone()))
            .collect()
    }

    fn pull_mode(h: &HostHarness, repo: &str, m: &str) {
        fs::write(h.config_dir.join(format!("mode-{repo}")), m).unwrap();
    }

    fn write_pull_inst(h: &HostHarness, decl: &Path, granted: &[&Path]) {
        let grants: Vec<Value> = (granted.iter())
            .map(|p| json!({ "executable": p.display().to_string(), "args": [] }))
            .collect();
        let inst = PULL_INST
            .replace("__PULLS__", &decl.display().to_string())
            .replace("__GRANTS__", &Value::from(grants).to_string());
        fs::write(h.config_dir.join("installation.ts"), inst).unwrap();
    }

    fn write_pull_config(h: &HostHarness, cases: &Value) {
        let config_ts = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"obs-pull\", seating: {{ roles: {{ worker: {{ manual: true }} }} }}, initialCases: {cases} }} as never);\n"
        );
        fs::write(h.config_dir.join("telar.config.ts"), config_ts).unwrap();
        h.telar().arg("check").assert().code(0);
    }

    fn setup_pull_observer(h: &HostHarness) {
        let pulls = h.config_dir.join("pulls.sh");
        let dir = h.config_dir.display().to_string();
        write_exec(&pulls, &format!("#!/bin/sh\ncat \"{dir}/mode-$(cat)\"\n"));
        pull_mode(h, "api", "none");
        pull_mode(h, "web", "open");
        write_pull_inst(h, &pulls, &[&pulls]);
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_pull_config(
            h,
            &json!([
                { "kind": "open", "protocol": "work", "data": { "repo": "api", "n": "1" } },
                { "kind": "open", "protocol": "work", "data": { "repo": "web", "n": "2" } },
            ]),
        );
    }

    fn assert_status_text_names_the_stuck_case(h: &HostHarness) {
        let text = h
            .telar()
            .arg("status")
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let text = String::from_utf8(text).unwrap();
        let stuck_block: Vec<&str> = text
            .lines()
            .skip_while(|l| *l != "stuck")
            .skip(1)
            .take_while(|l| l.starts_with("  "))
            .collect();
        let stuck = stuck_block.join("\n");
        assert!(stuck.contains("c-000001"), "{text}");
        assert!(
            stuck.contains(
                r#"gate broken (github.merged {"repo":"api"}): no pull request has head"#
            ),
            "{text}"
        );
        assert!(!stuck.contains("c-000002"), "{text}");
    }

    fn case_status(h: &HostHarness, cid: &str) -> Value {
        let out = h
            .telar()
            .args(["case", cid, "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let doc: Value = serde_json::from_slice(&out).unwrap();
        doc["status"].clone()
    }

    #[test]
    fn a_check_with_nothing_to_observe_leaves_its_case_stuck_and_a_pending_one_does_not() {
        let h = HostHarness::new("host-obs-unobservable");
        setup_pull_observer(&h);
        h.telar().args(["host", "--once"]).assert().code(0);

        let seen = unobservable(&h);
        assert_eq!(seen.len(), 1, "{seen:?}");
        let since = seen[0].1["since"].clone();
        assert_eq!(seen[0].0, json!("api"), "{seen:?}");
        assert_eq!(
            seen[0].1["why"],
            json!("no pull request has head"),
            "{seen:?}"
        );
        assert_eq!(
            stuck_lines(&h),
            [
                r#"STUCK c-000001 gate broken (github.merged {"repo":"api"}): no pull request has head"#
            ]
        );

        assert_status_text_names_the_stuck_case(&h);
        let c1_stuck = case_status(&h, "c-000001");
        assert_eq!(c1_stuck["kind"], json!("stuck"), "{c1_stuck}");
        assert!(
            c1_stuck["reason"]
                .as_str()
                .is_some_and(|r| r.contains("no pull request has head")),
            "{c1_stuck}"
        );
        let c2_wait = case_status(&h, "c-000002");
        assert_eq!(c2_wait["kind"], json!("waiting"), "{c2_wait}");
        assert!(
            c2_wait["missing"]
                .as_str()
                .is_some_and(|m| m.contains("github.merged")),
            "{c2_wait}"
        );

        h.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(unobservable(&h)[0].1["since"], since);
        h.telar().arg("replay").assert().code(0);
        assert_unobservable_trail_and_read_notice(&h);

        pull_mode(&h, "api", "open");
        h.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(unobservable(&h), Vec::new());
        assert_eq!(stuck_lines(&h), Vec::<String>::new());
        assert_eq!(case_status(&h, "c-000001")["kind"], json!("waiting"));
    }

    fn assert_unobservable_trail_and_read_notice(h: &HostHarness) {
        let conn = Connection::open(h.xdg_data.join("telar/obs-pull/trail.sqlite")).unwrap();
        let observed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM facts WHERE kind = 'check-observed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(observed, 0);
        let leaked: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM facts WHERE payload LIKE '%no pull request has head%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(leaked, 0);
        let notices: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM facts WHERE kind = 'message-recorded' AND payload LIKE '%stuck-notice%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(notices, 1);

        let show_out = h
            .telar()
            .env("TELAR_SEAT", "obs-pull/s-000001")
            .args(["show", "--json"])
            .assert()
            .code(0);
        let show_doc: Value = serde_json::from_slice(&show_out.get_output().stdout).unwrap();
        let msg_id = show_doc["unread"][0]["message"].as_str().unwrap();
        h.telar()
            .env("TELAR_SEAT", "obs-pull/s-000001")
            .args(["read", msg_id])
            .assert()
            .code(0);
    }

    #[test]
    fn unobservable_is_reported_only_for_the_observer_declaration_that_answered_it() {
        let h = HostHarness::new("host-obs-two-decls");
        let pending = h.config_dir.join("pending.sh");
        let none = h.config_dir.join("none.sh");
        write_exec(&pending, "#!/bin/sh\ncat >/dev/null\necho open\n");
        write_exec(&none, "#!/bin/sh\ncat >/dev/null\necho none\n");
        let case = |n: &str| json!({ "kind": "open", "protocol": "work", "data": { "repo": "api", "n": n } });
        write_pull_inst(&h, &pending, &[&pending]);
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_pull_config(&h, &json!([case("1")]));
        h.telar().args(["host", "--once"]).assert().code(0);

        write_pull_inst(&h, &none, &[&pending, &none]);
        let inst = h.config_dir.join("installation.ts");
        let only_two = fs::read_to_string(&inst)
            .unwrap()
            .replace("n: t.string({ nonEmpty: true })", "n: t.enum([\"2\"])");
        fs::write(&inst, only_two).unwrap();
        h.telar().arg("update").assert().success();
        write_pull_config(&h, &json!([case("1"), case("2")]));
        h.telar().args(["host", "--once"]).assert().code(0);

        let seen = unobservable(&h);
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(
            stuck_lines(&h),
            [
                r#"STUCK c-000002 gate broken (github.merged {"repo":"api"}): no pull request has head"#
            ]
        );
    }

    #[test]
    fn an_unreadable_unobservable_report_leaves_status_and_check_working() {
        let h = HostHarness::new("host-obs-torn-report");
        setup_pull_observer(&h);
        h.telar().args(["host", "--once"]).assert().code(0);
        let report = h.xdg_state.join("telar/obs-pull/check-unobservable.json");
        fs::write(&report, "{").unwrap();

        let out = h.telar().args(["status", "--json"]).assert().code(0);
        let view = parse_show(&out.get_output().stdout);
        assert!(view["instances"][0].get("unobservable").is_none(), "{view}");
        let note = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(
            note.contains("check-unobservable.json is unreadable"),
            "{note}"
        );
        assert_eq!(stuck_lines(&h), Vec::<String>::new());
        h.telar().arg("status").assert().code(0);

        h.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(stuck_lines(&h).len(), 1);
    }

    #[test]
    fn an_unreadable_check_errors_report_leaves_status_and_check_working() {
        let h = HostHarness::new("host-obs-torn-errors");
        setup_pull_observer(&h);
        h.telar().args(["host", "--once"]).assert().code(0);
        let report = h.xdg_state.join("telar/obs-pull/check-errors.json");
        fs::write(&report, "{").unwrap();

        let out = h.telar().args(["status", "--json"]).assert().code(0);
        let view = parse_show(&out.get_output().stdout);
        assert!(view["instances"][0].get("checkErrors").is_none(), "{view}");
        let note = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(note.contains("check-errors.json is unreadable"), "{note}");
        h.telar().arg("status").assert().code(0);

        let checked = h.telar().arg("check").assert().code(0);
        let check_note = String::from_utf8(checked.get_output().stderr.clone()).unwrap();
        assert!(
            check_note.contains("check-errors.json is unreadable"),
            "{check_note}"
        );
    }

    const SPENT_INST: &str = concat!(
        "import { answer, bound, check, contract, defineClass, defineInstallation, defineObserver, fields, installation, openChild, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const pr = contract(\"pr\", { repo: t.string({ nonEmpty: true }) });\n",
        "const act = contract(\"act\", t.union({ Escalate: {}, Close: {} }, { tag: \"kind\" }));\n",
        "const params: StandardSchema<{ readonly executable: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: { executable: String(Reflect.get(Object(raw), \"executable\")) } }) } };\n",
        "const pull = defineObserver({ id: \"acme/observe/pull/1\", params, observe: ({ args, params }, powers) => {\n",
        "  const out = powers.process({ executable: params.executable, args: [], stdin: String(args[\"repo\"]) }).stdout.trim();\n",
        "  return out === \"none\" ? { ok: null, unobservable: \"no pull request has head\" } : { ok: null };\n",
        "} });\n",
        "const merged = check(\"github.merged\", { input: pr, observe: { observer: \"acme/observe/pull/1\", params: { executable: \"__PULLS__\" } } });\n",
        "const esc = protocol(\"esc\", { data: fields({}), states: [\"open\", \"closed\"], start: \"open\", final: [\"closed\"],\n",
        "  steps: [step(\"close\", { from: \"open\", to: \"closed\", needs: [answer(w, act, [\"Close\"])] })] });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }), n: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
        "  step(\"merged\", { from: \"open\", to: \"done\", needs: [merged({ repo: data.repo })] }),\n",
        "  step(\"escalate\", { from: \"open\", to: \"open\", needs: [answer(w, act, [\"Escalate\"])], then: [openChild(esc, { for: w, data: {} })], bound: bound({ max: 3, onLimit: w }) })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [pull], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work, esc],\n",
        "    roster: { seating: {}, bindings: { worker: { by: \"all\" } }, caps: {}, grants: { acme: { process: [{ executable: \"__PULLS__\", args: [] }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn pay(h: &HostHarness, case: &str, kind: &str) {
        let seat = || {
            let mut cmd = h.telar();
            cmd.env("TELAR_SEAT", "obs-pull/s-000001");
            cmd
        };
        let draft = seat().args(["answer", case]).assert().success();
        let mut doc: Value = serde_json::from_slice(&draft.get_output().stdout).unwrap();
        doc["answer"] = json!({ "kind": kind });
        let path = h.config_dir.join(format!("answer-{case}.json"));
        fs::write(&path, doc.to_string()).unwrap();
        seat().args(["answer", case]).arg(&path).assert().success();
    }

    #[test]
    fn a_case_left_only_with_a_spent_escalation_and_an_unobservable_check_is_stuck() {
        let h = HostHarness::new("host-obs-spent");
        let pulls = h.config_dir.join("pulls.sh");
        let dir = h.config_dir.display().to_string();
        write_exec(&pulls, &format!("#!/bin/sh\ncat \"{dir}/mode-$(cat)\"\n"));
        pull_mode(&h, "api", "none");
        pull_mode(&h, "web", "open");
        let inst = SPENT_INST.replace("__PULLS__", &pulls.display().to_string());
        fs::write(h.config_dir.join("installation.ts"), inst).unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let case = |repo: &str, n: &str| json!({ "kind": "open", "protocol": "work", "data": { "repo": repo, "n": n } });
        let seat = json!({ "kind": "open", "protocol": "esc", "data": {} });
        let cases = json!([case("api", "1"), case("api", "2"), case("web", "3"), seat]);
        write_pull_config(&h, &cases);
        h.telar().args(["host", "--once"]).assert().code(0);

        pay(&h, "c-000001", "Escalate");
        pay(&h, "c-000003", "Escalate");
        let want = [
            r#"STUCK c-000001 gate broken (github.merged {"repo":"api"}): no pull request has head; step escalate by worker already ran from open and left the case there"#,
        ];
        assert_eq!(stuck_lines(&h), want);
        pay(&h, "c-000005", "Close");
        pay(&h, "c-000006", "Close");
        h.telar().args(["host", "--once"]).assert().code(0);

        assert_eq!(stuck_lines(&h), want);
        let text = h.telar().arg("status").assert().code(0);
        let text = String::from_utf8(text.get_output().stdout.clone()).unwrap();
        let stuck: Vec<&str> = text
            .lines()
            .skip_while(|l| *l != "stuck")
            .skip(1)
            .take_while(|l| l.starts_with("  "))
            .collect();
        assert_eq!(stuck.len(), 1, "{text}");
        assert!(stuck[0].contains("c-000001"), "{text}");
        assert!(
            stuck[0]
                .contains("step escalate by worker already ran from open and left the case there"),
            "{text}"
        );
        h.telar().arg("replay").assert().code(0);
    }

    const BLIND_UNOBS_INST: &str = concat!(
        "import { answer, check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"watcher\", { view: \"blind\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const pr = contract(\"pr\", { repo: t.string({ nonEmpty: true }) });\n",
        "const go = contract(\"go\", {});\n",
        "const params: StandardSchema<{ readonly executable: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: { executable: String(Reflect.get(Object(raw), \"executable\")) } }) } };\n",
        "const pull = defineObserver({ id: \"acme/observe/pull/1\", params, observe: ({ args, params }, powers) => {\n",
        "  const out = powers.process({ executable: params.executable, args: [], stdin: String(args[\"repo\"]) }).stdout.trim();\n",
        "  return out === \"none\" ? { ok: null, unobservable: \"missing PR for out-of-view c-000002\" } : { ok: null };\n",
        "} });\n",
        "const merged = check(\"github.merged\", { input: pr, observe: { observer: \"acme/observe/pull/1\", params: { executable: \"__PULLS__\" } } });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data, states: [\"open\", \"waiting\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
        "  step(\"start\", { from: \"open\", to: \"waiting\", needs: [answer(w, go)] }),\n",
        "  step(\"merged\", { from: \"waiting\", to: \"done\", needs: [merged({ repo: data.repo })] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [pull], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, bindings: { watcher: { by: \"case\" } }, caps: {}, grants: { acme: { process: [{ executable: \"__PULLS__\", args: [] }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn setup_blind_unobservable(h: &HostHarness) {
        let pulls = h.config_dir.join("pulls.sh");
        write_exec(&pulls, "#!/bin/sh\ncat >/dev/null\necho none\n");
        let inst = BLIND_UNOBS_INST.replace("__PULLS__", &pulls.display().to_string());
        fs::write(h.config_dir.join("installation.ts"), inst).unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config_ts = concat!(
            "import { acme } from \"./installation.ts\";\n",
            "export default acme.config({ name: \"obs-blind\", seating: { roles: { watcher: { manual: true } } }, initialCases: [\n",
            "  { kind: \"open\", protocol: \"work\", data: { repo: \"secret-arg-c-000002\" } },\n",
            "  { kind: \"open\", protocol: \"work\", data: { repo: \"other\" } }\n",
            "] } as never);\n",
        );
        fs::write(h.config_dir.join("telar.config.ts"), config_ts).unwrap();
        h.telar().arg("check").assert().code(0);
        h.telar().args(["host", "--once"]).assert().code(0);
        let mut draft_cmd = h.telar();
        draft_cmd.env("TELAR_SEAT", "obs-blind/s-000001");
        let draft = draft_cmd.args(["answer", "c-000001"]).assert().success();
        let mut doc: Value = serde_json::from_slice(&draft.get_output().stdout).unwrap();
        doc["answer"] = json!({});
        let path = h.config_dir.join("answer-go.json");
        fs::write(&path, doc.to_string()).unwrap();
        let mut ans_cmd = h.telar();
        ans_cmd.env("TELAR_SEAT", "obs-blind/s-000001");
        ans_cmd
            .args(["answer", "c-000001"])
            .arg(&path)
            .assert()
            .success();
        h.telar().args(["host", "--once"]).assert().code(0);
    }

    fn assert_no_blind_unobs_leaks(haystack: &str) {
        for leaked in ["secret-arg", "c-000002", "missing PR"] {
            assert!(!haystack.contains(leaked), "{leaked} in {haystack}");
        }
    }

    fn assert_blind_show_stranded(h: &HostHarness) {
        let seat = || {
            let mut cmd = h.telar();
            cmd.env("TELAR_SEAT", "obs-blind/s-000001");
            cmd
        };
        let show_json_out = seat().args(["show", "--json"]).assert().code(0);
        let show_json = String::from_utf8(show_json_out.get_output().stdout.clone()).unwrap();
        let show_doc: Value = serde_json::from_str(&show_json).unwrap();
        assert_eq!(
            show_doc["waiting"][0]["case"],
            json!("c-000001"),
            "{show_json}"
        );
        assert_eq!(show_doc["waiting"][0]["stuck"], json!(true), "{show_json}");
        assert_eq!(
            show_doc["waiting"][0]["missing"],
            json!("gate broken (github.merged): unobservable"),
            "{show_json}"
        );
        assert_no_blind_unobs_leaks(&show_json);

        let show_text_out = seat().arg("show").assert().code(0);
        let show_text = String::from_utf8(show_text_out.get_output().stdout.clone()).unwrap();
        assert!(
            show_text.contains("stuck\n")
                && show_text.contains("[gate broken] gate broken (github.merged): unobservable"),
            "{show_text}"
        );
        assert!(
            !show_text.contains("waiting (do nothing; you will be woken)"),
            "{show_text}"
        );
        assert!(
            !show_text.contains("waiting on check github.merged"),
            "{show_text}"
        );
        assert_no_blind_unobs_leaks(&show_text);
    }

    #[test]
    fn blind_seat_stranded_case_hides_check_args_and_observer_text() {
        let h = HostHarness::new("host-obs-blind-unobs");
        setup_blind_unobservable(&h);

        let host_status = case_status(&h, "c-000001");
        assert_eq!(host_status["kind"], json!("stuck"), "{host_status}");
        let host_reason = host_status["reason"].as_str().unwrap_or("");
        assert!(host_reason.contains("secret-arg-c-000002"), "{host_status}");
        assert!(
            host_reason.contains("missing PR for out-of-view c-000002"),
            "{host_status}"
        );

        let seat = || {
            let mut cmd = h.telar();
            cmd.env("TELAR_SEAT", "obs-blind/s-000001");
            cmd
        };
        let blind_json_out = seat().args(["case", "c-000001", "--json"]).assert().code(0);
        let blind_json = String::from_utf8(blind_json_out.get_output().stdout.clone()).unwrap();
        let blind_doc: Value = serde_json::from_str(&blind_json).unwrap();
        assert_eq!(blind_doc["status"]["kind"], json!("stuck"), "{blind_json}");
        assert_eq!(
            blind_doc["status"]["reason"],
            json!("gate broken (github.merged): unobservable"),
            "{blind_json}"
        );
        assert_no_blind_unobs_leaks(&blind_json);

        let blind_text_out = seat().args(["case", "c-000001"]).assert().code(0);
        let blind_text = String::from_utf8(blind_text_out.get_output().stdout.clone()).unwrap();
        assert!(
            blind_text.contains("stuck [gate broken]: gate broken (github.merged): unobservable"),
            "{blind_text}"
        );
        assert_no_blind_unobs_leaks(&blind_text);

        assert_blind_show_stranded(&h);
    }

    #[test]
    fn an_unreadable_check_waiting_report_leaves_status_working() {
        let h = HostHarness::new("host-obs-torn-waiting");
        setup_pull_observer(&h);
        h.telar().args(["host", "--once"]).assert().code(0);
        let report = h.xdg_state.join("telar/obs-pull/check-waiting.json");
        fs::write(&report, "{").unwrap();

        let out = h.telar().args(["status", "--json"]).assert().code(0);
        let _view = parse_show(&out.get_output().stdout);
        let note = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(note.contains("check-waiting.json is unreadable"), "{note}");
        h.telar().arg("status").assert().code(0);

        let checked = h.telar().arg("check").assert().code(0);
        let check_err = String::from_utf8(checked.get_output().stderr.clone()).unwrap();
        assert!(!check_err.contains("check-waiting.json"), "{check_err}");
    }

    #[test]
    fn external_check_command_waiting_reason_surfaces_without_broken_gate() {
        let h = HostHarness::new("host-obs-cmd-waiting");
        let cmd_script = h.config_dir.join("cmd-wait.sh");
        write_exec(
            &cmd_script,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null,\"waiting\":\"artifact not uploaded yet\"}\\n'\n",
        );
        let inst = concat!(
            "import { check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
            "const w = role(\"worker\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [w] });\n",
            "const item = contract(\"item\", { repo: t.string({ nonEmpty: true }) });\n",
            "const data = fields({ repo: t.string({ nonEmpty: true }) });\n",
            "const ready = check(\"artifact.ready\", { input: item });\n",
            "const work = protocol(\"work\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"],\n",
            "  steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [ready({ repo: data.repo })] })] });\n",
            "export const acme = defineInstallation({ name: \"acme\",\n",
            "  spec: ({ name }: { readonly name: string }) => installation({\n",
            "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
            "    roster: { seating: {}, caps: {} },\n",
            "  }) });\nexport const { declare, call } = acme;\n",
        );
        fs::write(h.config_dir.join("installation.ts"), inst).unwrap();
        h.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"obs-cmd\", seating: {{ roles: {{ worker: {{ manual: true }} }} }}, checks: {{ command: [{cmd:?}] }}, initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ repo: \"api\" }} }}] }} as never);\n",
            cmd = cmd_script.display().to_string()
        );
        fs::write(h.config_dir.join("telar.config.ts"), cfg).unwrap();
        h.telar().arg("check").assert().code(0);
        h.telar().args(["host", "--once"]).assert().code(0);

        let status = String::from_utf8(
            h.telar()
                .arg("status")
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        assert!(
            status.contains("artifact not uploaded yet") && !status.contains("gate broken"),
            "{status}"
        );
        h.telar().args(["status", "--check"]).assert().code(0);
    }
}
