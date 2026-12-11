#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::process::Output;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use telar_scratch::{Scratch, scratch};

    struct FakeServer {
        authority: String,
        hits: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<String>>>,
        handle: JoinHandle<()>,
    }

    fn serve_requests(
        listener: &TcpListener,
        max: usize,
        hits: &AtomicUsize,
        reqs: &Mutex<Vec<String>>,
        respond: &(impl Fn(&str) -> String + Send),
    ) {
        for mut s in (0..max).filter_map(|_| listener.accept().ok().map(|(s, _)| s)) {
            hits.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0_u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = respond(&raw);
            reqs.lock().unwrap().push(raw);
            drop(s.write_all(resp.as_bytes()));
            drop(s.flush());
        }
    }

    impl FakeServer {
        fn spawn(max: usize, respond: impl Fn(&str) -> String + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
            let (hits, requests) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(vec![])));
            let (h, r) = (Arc::clone(&hits), Arc::clone(&requests));
            let handle = thread::spawn(move || serve_requests(&listener, max, &h, &r, &respond));
            Self {
                authority,
                hits,
                requests,
                handle,
            }
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }

        fn finish(self) -> usize {
            self.handle.join().unwrap();
            self.hits.load(Ordering::SeqCst)
        }
    }

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str, inst: &str, config: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, xdg) = (
                root.join("team"),
                [root.join("c"), root.join("d"), root.join("s")],
            );
            fs::create_dir_all(&dir).unwrap();
            let w = Self {
                _root: root,
                dir,
                xdg,
            };
            fs::write(w.dir.join("installation.ts"), inst).unwrap();
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            let cfg = format!(
                "import {{ acme as i }} from \"./installation.ts\";\nexport default i.config({{{config}}} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
            w
        }

        fn telar(&self) -> Command {
            let mut c = assert_cmd::cargo::cargo_bin_cmd!("telar");
            c.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            c
        }

        fn host_refusal(&self) -> Value {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
            let line = stderr
                .lines()
                .find_map(|l| {
                    l.strip_prefix("seat ")?
                        .split_once(": ")
                        .map(|(_, rest)| rest)
                })
                .unwrap_or_else(|| panic!("no seat failure in {stderr}"));
            serde_json::from_str(line).unwrap()
        }

        fn last_holder(&self) -> Value {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let q = "SELECT payload FROM facts WHERE kind = 'seat-bound' ORDER BY seq DESC LIMIT 1";
            let raw: String = db.query_row(q, [], |r| r.get(0)).unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()["holder"].clone()
        }

        fn all_trail_payloads(&self) -> String {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db.prepare("SELECT payload FROM facts").unwrap();
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows.join("\n")
        }
    }

    fn net_inst(caps: &str, grants: &str) -> String {
        format!(
            concat!(
                "import {{ PowerError, answer, contract, defineClass, defineInstallation, defineRunner, defineSource, fields, installation, protocol, role, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "const w = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [w] }});\n",
                "const work = protocol(\"work\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {{}}))] }})] }});\n",
                "const anyS: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => ({{ value: (raw ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const txt: StandardSchema<string> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => typeof raw === \"string\" ? {{ value: raw }} : {{ issues: [{{ message: \"str\" }}] }} }} }};\n",
                "const netRunner = defineRunner({{ id: \"acme/runner/net/1\", options: anyS,\n",
                "  wake({{ options }}, p) {{\n",
                "    if (options.catchAndThrow) {{ try {{ p.network({{ url: String(options.url) }}); }} catch {{ throw new Error(\"unrelated boom\"); }} }}\n",
                "    if (typeof options.rawJson === \"string\") {{ const b = Reflect.get(globalThis, \"__telar_network\") as (s: string) => string; const r = JSON.parse(b(options.rawJson)) as {{ ok: boolean; code?: string; message?: string }}; if (!r.ok) throw new PowerError(r.code ?? \"POWER_ERROR\", r.message ?? \"err\"); return {{ ref: \"raw\", state: \"idle\" }}; }}\n",
                "    const res = p.network({{ url: String(options.url), ...(options.method ? {{ method: options.method as \"GET\" | \"POST\" | \"PUT\" }} : {{}}), ...(options.authHeader ? {{ headers: {{ Authorization: String(options.authHeader) }} }} : {{}}), ...(options.bearerSecret ? {{ bearerSecret: String(options.bearerSecret) }} : {{}}) }});\n",
                "    const ex = options.redirUrl ? p.network({{ url: String(options.redirUrl) }}) : undefined;\n",
                "    return {{ ref: \"r-1\", state: \"idle\", holder: {{ status: String(res.status), body: res.body, hdr: res.headers[\"x-tag\"] ?? \"none\", timed: res.startedAt && res.endedAt ? \"yes\" : \"no\", ...(ex ? {{ redirStatus: String(ex.status), redirLoc: ex.headers.location ?? \"\" }} : {{}}) }} }};\n",
                "  }}, poll: ({{ ref }}) => ({{ ref, state: \"idle\" }}), end: () => {{}} }});\n",
                "const netSource = defineSource({{ id: \"acme/source/net/1\", options: anyS, event: {{ title: txt }},\n",
                "  poll({{ options }}, p) {{ return (JSON.parse(p.network({{ url: String(options.url) }}).body) as {{ id: string; title: string }}[]).map((it) => ({{ key: it.id, at: \"2026-11-30T10:00:00Z\", data: {{ title: it.title }} }})); }} }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", capabilities: {caps}, runners: [netRunner], sources: [netSource],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [w], classes: [ops], root: work, protocols: [work], roster: {{ seating: {{}}, caps: {{}}, grants: {grants} as never }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            caps = caps,
            grants = grants,
        )
    }

    const NET: &str = r#"["network"]"#;

    fn ok_resp(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn cfg_for(opts: &Value) -> String {
        format!(
            "name:\"acme\",initialCases:[{{kind:\"open\",protocol:\"work\",data:{{title:\"T\"}}}}],seating:{{runner:\"acme/runner/net/1\",options:{opts},roles:{{worker:{{binding:\"case\"}}}}}}"
        )
    }

    fn grant(ns: &str, auth: &str, prefixes: &str) -> String {
        format!(
            "{{{ns}:{{network:[{{scheme:\"http\",authority:\"{auth}\",methods:[\"GET\"],pathPrefixes:{prefixes}}}]}}}}"
        )
    }

    fn run_refusal(tag: &str, inst: &str, opts: &Value) -> Value {
        World::new(tag, inst, &cfg_for(opts)).host_refusal()
    }

    #[test]
    fn granted_get_joins_repeated_headers_timestamps_and_does_not_follow_redirects() {
        let target = FakeServer::spawn(1, |_| ok_resp("secret"));
        let target_url = format!("http://{}/secret", target.authority);
        let loc = target_url.clone();
        let srv = FakeServer::spawn(2, move |req| {
            if req.starts_with("GET /redir ") {
                format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n")
            } else {
                String::from(
                    "HTTP/1.1 200 OK\r\nX-Tag: a\r\nx-tag: b\r\nContent-Length: 5\r\n\r\nhello",
                )
            }
        });
        let g = grant("acme", &srv.authority, r#"["/ok","/redir"]"#);
        let inst = net_inst(NET, &g);
        let ok = format!("http://{}/ok", srv.authority);
        let redir = format!("http://{}/redir", srv.authority);
        let w = World::new(
            "net-ok",
            &inst,
            &cfg_for(&json!({"url": ok, "redirUrl": redir})),
        );
        w.telar().args(["host", "--once"]).assert().code(0);
        let h = w.last_holder();
        assert_eq!(
            (&h["status"], &h["body"], &h["hdr"], &h["timed"]),
            (
                &json!("200"),
                &json!("hello"),
                &json!("a, b"),
                &json!("yes")
            )
        );
        assert_eq!(
            (&h["redirStatus"], &h["redirLoc"]),
            (&json!("302"), &json!(target_url))
        );
        assert_eq!((srv.finish(), target.hits()), (2, 0));
    }

    #[test]
    fn refuses_ungranted_origin_method_path_capability_and_wrong_namespace() {
        let srv = FakeServer::spawn(1, |_| ok_resp("ok"));
        let u = format!("http://{}/api/v1", srv.authority);
        let other_path = format!("http://{}/other", srv.authority);
        let g = grant("acme", &srv.authority, r#"["/api/"]"#);
        let wrong_ns = grant("other", &srv.authority, r#"["/api/"]"#);
        for (tag, caps, gr, opts) in [
            ("net-ungranted", NET, "{}", json!({"url": u})),
            (
                "net-method",
                NET,
                g.as_str(),
                json!({"url": u, "method": "POST"}),
            ),
            ("net-path", NET, g.as_str(), json!({"url": other_path})),
            ("net-no-cap", "[]", g.as_str(), json!({"url": u})),
            ("net-wrong-ns", NET, wrong_ns.as_str(), json!({"url": u})),
        ] {
            let r = run_refusal(tag, &net_inst(caps, gr), &opts);
            assert_eq!(r["code"], "GRANT_REFUSED", "{tag}: {r}");
        }
        assert_eq!(srv.hits(), 0);
    }

    #[test]
    fn refuses_malformed_encoded_traversal_extra_grantee_unreachable_and_caught_unrelated_error() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = format!("127.0.0.1:{}", closed.local_addr().unwrap().port());
        drop(closed);
        let inst = net_inst(NET, &grant("acme", &a, r#"["/api/"]"#));
        let raw = json!({"url": format!("http://{a}/api/x"), "grantee": "telar.std"}).to_string();
        for (tag, opts) in [
            ("net-scheme", json!({"url": format!("ftp://{a}/api/x")})),
            ("net-frag", json!({"url": format!("http://{a}/api/a#frag")})),
            ("net-user", json!({"url": format!("http://user@{a}/api/a")})),
            ("net-dotdot", json!({"url": format!("http://{a}/api/../b")})),
            (
                "net-pct-dotdot",
                json!({"url": format!("http://{a}/api/%2e%2e/admin")}),
            ),
            (
                "net-pct-slash",
                json!({"url": format!("http://{a}/api/a%2fb")}),
            ),
            (
                "net-pct-bslash",
                json!({"url": format!("http://{a}/api/a%5cb")}),
            ),
            ("net-grantee", json!({"rawJson": raw})),
        ] {
            let r = run_refusal(tag, &inst, &opts);
            assert_eq!(r["code"], "INVALID_NETWORK_REQUEST", "{tag}: {r}");
        }
        let err_opt = json!({"url": format!("http://{a}/api/x")});
        assert_eq!(
            run_refusal("net-err", &inst, &err_opt)["code"],
            "NETWORK_ERROR"
        );

        let unrelated = json!({"url": format!("http://{a}/other"), "catchAndThrow": true});
        let out = World::new("net-caught-unrelated", &inst, &cfg_for(&unrelated))
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(
            stderr.contains("unrelated boom") && !stderr.contains("GRANT_REFUSED"),
            "{stderr}"
        );
    }

    #[test]
    fn replay_makes_no_network_calls_after_listener_is_dropped() {
        let body = r#"[{"id":"item-1","title":"From HTTP"}]"#;
        let srv = FakeServer::spawn(1, move |_| ok_resp(body));
        let inst = net_inst(NET, &grant("acme", &srv.authority, r#"["/items"]"#));
        let cfg = format!(
            "name:\"acme\",seating:{{roles:{{worker:{{manual:true}}}}}},sources:{{feed:{{source:\"acme/source/net/1\",options:{{url:\"http://{}/items\"}},opens:{{protocol:\"work\",data:{{}}}}}}}}",
            srv.authority
        );
        let w = World::new("net-replay", &inst, &cfg);
        w.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(srv.finish(), 1);
        w.telar().arg("replay").assert().code(0);
        let out = w
            .telar()
            .args(["cases", "--all", "--flat", "--json"])
            .assert()
            .code(0);
        let doc: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(doc["rows"][0]["protocol"], "work");
        let out = w
            .telar()
            .args(["case", "c-000001", "--story", "--no-pager"])
            .assert()
            .code(0);
        let story = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(story.contains("source feed key item-1"), "{story}");
    }

    fn assert_no_secret_leak(w: &World, out: &Output, sentinel: &str) {
        assert!(!String::from_utf8_lossy(&out.stdout).contains(sentinel));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(sentinel));
        assert!(!w.all_trail_payloads().contains(sentinel));
    }

    fn entry_bound_grants(a: &str, b: &str) -> String {
        format!(
            concat!(
                "{{acme:{{network:[",
                "{{scheme:\"http\",authority:\"{a}\",methods:[\"GET\"],pathPrefixes:[\"/api\"],secrets:[\"env:API_TOK\"]}},",
                "{{scheme:\"http\",authority:\"{a}\",methods:[\"POST\"],pathPrefixes:[\"/api\"]}},",
                "{{scheme:\"http\",authority:\"{a}\",methods:[\"GET\"],pathPrefixes:[\"/other\"]}},",
                "{{scheme:\"http\",authority:\"{b}\",methods:[\"GET\"],pathPrefixes:[\"/hook\"]}}]}}}}"
            ),
            a = a,
            b = b
        )
    }

    #[test]
    fn bearer_secret_binds_per_grant_entry_and_never_leaks() {
        let sentinel = "FAKE_BEARER_SENTINEL_731";
        let (srv_a, srv_b) = (
            FakeServer::spawn(1, |_| ok_resp("done")),
            FakeServer::spawn(1, |_| ok_resp("leak")),
        );
        let inst = net_inst(NET, &entry_bound_grants(&srv_a.authority, &srv_b.authority));
        let url_a = format!("http://{}/api", srv_a.authority);
        let w = World::new(
            "net-sec-ok",
            &inst,
            &cfg_for(&json!({"url": url_a, "bearerSecret": "env:API_TOK"})),
        );
        let out = w
            .telar()
            .env("API_TOK", sentinel)
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .clone();
        let seen = srv_a.requests.lock().unwrap()[0].to_ascii_lowercase();
        assert!(seen.contains("authorization: bearer fake_bearer_sentinel_731"));
        assert_no_secret_leak(&w, &out, sentinel);
        assert_cross_entry_refusals(&inst, &url_a, &srv_a.authority, &srv_b.authority);
        assert_eq!(srv_a.finish(), 1);
        assert_eq!(srv_b.hits(), 0);
    }

    fn assert_cross_entry_refusals(inst: &str, url_a: &str, auth_a: &str, auth_b: &str) {
        let url_other = format!("http://{auth_a}/other");
        let url_b = format!("http://{auth_b}/hook");
        for (tag, opts, code) in [
            (
                "net-sec-cross-origin",
                json!({"url": url_b, "bearerSecret": "env:API_TOK"}),
                "SECRET_NOT_GRANTED",
            ),
            (
                "net-sec-cross-method",
                json!({"url": url_a, "method": "POST", "bearerSecret": "env:API_TOK"}),
                "SECRET_NOT_GRANTED",
            ),
            (
                "net-sec-cross-path",
                json!({"url": url_other, "bearerSecret": "env:API_TOK"}),
                "SECRET_NOT_GRANTED",
            ),
            (
                "net-sec-ungranted-put",
                json!({"url": url_a, "method": "PUT", "bearerSecret": "env:API_TOK"}),
                "GRANT_REFUSED",
            ),
            (
                "net-sec-other-name",
                json!({"url": url_a, "bearerSecret": "env:OTHER"}),
                "SECRET_NOT_GRANTED",
            ),
        ] {
            assert_eq!(run_refusal(tag, inst, &opts)["code"], code, "{tag}");
        }
    }

    #[test]
    fn bearer_secret_is_not_forwarded_on_302_redirect_and_never_leaks() {
        let sentinel = "FAKE_REDIRECT_BEARER_882";
        let target = FakeServer::spawn(1, |_| ok_resp("stolen"));
        let loc = format!("http://{}/steal", target.authority);
        let srv = FakeServer::spawn(1, move |_| {
            format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n")
        });
        let grants = format!(
            "{{acme:{{network:[{{scheme:\"http\",authority:\"{}\",methods:[\"GET\"],pathPrefixes:[\"/bounce\"],secrets:[\"env:REDIR_TOK\"]}}]}}}}",
            srv.authority
        );
        let inst = net_inst(NET, &grants);
        let url = format!("http://{}/bounce", srv.authority);
        let w = World::new(
            "net-sec-redir",
            &inst,
            &cfg_for(&json!({"url": url, "bearerSecret": "env:REDIR_TOK"})),
        );
        let out = w
            .telar()
            .env("REDIR_TOK", sentinel)
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .clone();
        assert_eq!(w.last_holder()["status"], json!("302"));
        assert_eq!((srv.finish(), target.hits()), (1, 0));
        assert_no_secret_leak(&w, &out, sentinel);
    }

    #[test]
    fn bearer_secret_refuses_missing_invalid_and_ungranted_without_oracle() {
        let grants = r#"{acme:{network:[{scheme:"http",authority:"127.0.0.1:1",methods:["GET"],pathPrefixes:["/api"],secrets:["env:API_TOK","env:MISSING_TOK"]}]}}"#;
        let inst = net_inst(NET, grants);
        let u = "http://127.0.0.1:1/api";
        let miss = run_refusal(
            "net-sec-miss",
            &inst,
            &json!({"url": u, "bearerSecret": "env:MISSING_TOK"}),
        );
        assert_eq!(miss["code"], "SECRET_NOT_FOUND");
        assert_eq!(miss["fix"], json!("export MISSING_TOK"));

        let sentinel = "FAKE_BAD_CTL_919";
        let w_bad = World::new(
            "net-sec-bad",
            &inst,
            &cfg_for(&json!({"url": u, "bearerSecret": "env:API_TOK"})),
        );
        let out = w_bad
            .telar()
            .env("API_TOK", format!("{sentinel}\r\nX-Evil: 1"))
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("SECRET_ERROR"), "{stderr}");
        assert!(!stderr.contains(sentinel));
        assert!(!w_bad.all_trail_payloads().contains(sentinel));

        for (tag, bad_ref) in [
            ("net-sec-bare", "gh_token"),
            ("net-sec-gh", "github"),
            ("net-sec-kc", "keychain:svc"),
        ] {
            let r = run_refusal(tag, &inst, &json!({"url": u, "bearerSecret": bad_ref}));
            assert_eq!(r["code"], "INVALID_NETWORK_REQUEST", "{tag}: {r}");
        }

        let oracle = run_refusal(
            "net-sec-oracle",
            &net_inst(NET, "{}"),
            &json!({"url": u, "bearerSecret": "env:MISSING_TOK"}),
        );
        assert_eq!(oracle["code"], "GRANT_REFUSED");
    }

    #[test]
    fn bearer_secret_refuses_non_loopback_http_and_auth_header_conflict() {
        let grants = r#"{acme:{network:[{scheme:"http",authority:"example.com",methods:["GET"],pathPrefixes:["/api"],secrets:["env:API_TOK"]},{scheme:"http",authority:"127.0.0.1.evil.test",methods:["GET"],pathPrefixes:["/api"],secrets:["env:API_TOK"]},{scheme:"http",authority:"127.0.0.1:1",methods:["GET"],pathPrefixes:["/api"],secrets:["env:API_TOK"]}]}}"#;
        let inst = net_inst(NET, grants);
        for (tag, opts) in [
            (
                "net-sec-http",
                json!({"url": "http://example.com/api", "bearerSecret": "env:API_TOK"}),
            ),
            (
                "net-sec-spoof",
                json!({"url": "http://127.0.0.1.evil.test/api", "bearerSecret": "env:API_TOK"}),
            ),
            (
                "net-sec-both",
                json!({"url": "http://127.0.0.1:1/api", "bearerSecret": "env:API_TOK", "authHeader": "Bearer x"}),
            ),
        ] {
            let r = run_refusal(tag, &inst, &opts);
            assert_eq!(r["code"], "INVALID_NETWORK_REQUEST", "{tag}: {r}");
        }
    }

    #[test]
    fn github_token_admission_refuses_runner_only_grantee() {
        let grants = r#"{acme:{network:[{scheme:"https",authority:"api.github.com",methods:["GET"],pathPrefixes:["/repos/"],secrets:["github:token"]}]}}"#;
        let inst = net_inst(NET, grants);
        let w = World::new(
            "net-gh-runner-only",
            &inst,
            &cfg_for(
                &json!({"url": "https://api.github.com/repos/o/r", "bearerSecret": "github:token"}),
            ),
        );
        let out = w.telar().arg("check").assert().code(1).get_output().clone();
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("github:token") && text.contains("observer or action"),
            "{text}"
        );
    }

    fn net_inst_with_observer(grants: &str) -> String {
        net_inst(NET, grants)
            .replace(
                "defineRunner, defineSource,",
                "check, defineObserver, defineRunner, defineSource,",
            )
            .replace(
                "const netSource =",
                concat!(
                    "const probeObs = defineObserver({ id: \"acme/observe/probe/1\", params: anyS, observe: () => ({ ok: null }) });\n",
                    "const probeChk = check(\"acme.probe\", { input: contract(\"probe-in\", {}), observe: { observer: probeObs.id, params: {} } });\n",
                    "const netSource =",
                ),
            )
            .replace("runners: [netRunner],", "observers: [probeObs], runners: [netRunner],")
            .replace("classes: [ops], root: work,", "classes: [ops], checks: [probeChk], root: work,")
    }

    #[test]
    fn github_token_refuses_runner_sharing_namespace_with_observer_without_leaking_token() {
        let grants = r#"{acme:{network:[{scheme:"https",authority:"api.github.com",methods:["GET"],pathPrefixes:["/repos/"],secrets:["github:token"]}]}}"#;
        let inst = net_inst_with_observer(grants);
        let sentinel = "ghp_SENTINELRUNNER0123";
        let w = World::new(
            "net-gh-runner-shared",
            &inst,
            &cfg_for(
                &json!({"url": "https://api.github.com/repos/o/r", "bearerSecret": "github:token"}),
            ),
        );
        w.telar().arg("check").assert().code(0);
        let out = w
            .telar()
            .env("GH_TOKEN", sentinel)
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let line = stderr
            .lines()
            .find_map(|l| l.strip_prefix("seat ")?.split_once(": ").map(|(_, r)| r))
            .unwrap_or_else(|| panic!("no seat failure in {stderr}"));
        let r: Value = serde_json::from_str(line).unwrap();
        assert_eq!(r["code"], "GRANT_REFUSED", "{r}");
        assert!(
            r["message"].as_str().unwrap_or("").contains("github:token"),
            "{r}"
        );
        assert!(!stderr.contains(sentinel));
        assert!(!String::from_utf8_lossy(&out.stdout).contains(sentinel));
        assert!(!w.all_trail_payloads().contains(sentinel));
    }
}
