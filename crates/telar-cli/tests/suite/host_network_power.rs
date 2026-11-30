#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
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
                .env("XDG_STATE_HOME", &self.xdg[2]);
            c
        }

        fn host_refusal(&self) -> Value {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
            let line = stderr
                .lines()
                .find_map(|l| l.strip_prefix("seat s-000001 (tried again on the next pass): "))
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

        fn show(&self, args: &[&str]) -> Value {
            let out = self.telar().arg("query").args(args).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }
    }

    fn net_inst(caps: &str, grants: &str) -> String {
        format!(
            concat!(
                "import {{ PowerError, answer, contract, defineClass, defineInstallation, defineRunner, defineSource, fields, installation, protocol, role, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "import {{ caseStory, cases }} from \"telar/std\";\n",
                "const w = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [w] }});\n",
                "const work = protocol(\"work\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {{}}))] }})] }});\n",
                "const anyS: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => ({{ value: (raw ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const txt: StandardSchema<string> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => typeof raw === \"string\" ? {{ value: raw }} : {{ issues: [{{ message: \"str\" }}] }} }} }};\n",
                "const netRunner = defineRunner({{ id: \"acme/runner/net/1\", options: anyS,\n",
                "  wake({{ options }}, p) {{\n",
                "    if (options.catchAndThrow) {{ try {{ p.network({{ url: String(options.url) }}); }} catch {{ throw new Error(\"unrelated boom\"); }} }}\n",
                "    if (typeof options.rawJson === \"string\") {{ const b = Reflect.get(globalThis, \"__telar_network\") as (s: string) => string; const r = JSON.parse(b(options.rawJson)) as {{ ok: boolean; code?: string; message?: string }}; if (!r.ok) throw new PowerError(r.code ?? \"POWER_ERROR\", r.message ?? \"err\"); return {{ ref: \"raw\", state: \"idle\" }}; }}\n",
                "    const res = p.network({{ url: String(options.url), ...(options.method ? {{ method: options.method as \"GET\" | \"POST\" }} : {{}}), ...(options.authHeader ? {{ headers: {{ Authorization: String(options.authHeader) }} }} : {{}}), ...(options.bearerSecret ? {{ bearerSecret: String(options.bearerSecret) }} : {{}}) }});\n",
                "    const ex = options.redirUrl ? p.network({{ url: String(options.redirUrl) }}) : undefined;\n",
                "    return {{ ref: \"r-1\", state: \"idle\", holder: {{ status: String(res.status), body: res.body, hdr: res.headers[\"x-tag\"] ?? \"none\", timed: res.startedAt && res.endedAt ? \"yes\" : \"no\", ...(ex ? {{ redirStatus: String(ex.status), redirLoc: ex.headers.location ?? \"\" }} : {{}}) }} }};\n",
                "  }}, poll: ({{ ref }}) => ({{ ref, state: \"idle\" }}), end: () => {{}} }});\n",
                "const netSource = defineSource({{ id: \"acme/source/net/1\", options: anyS, event: {{ title: txt }},\n",
                "  poll({{ options }}, p) {{ return (JSON.parse(p.network({{ url: String(options.url) }}).body) as {{ id: string; title: string }}[]).map((it) => ({{ key: it.id, at: \"2026-11-30T10:00:00Z\", data: {{ title: it.title }} }})); }} }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", capabilities: {caps}, queries: [cases, caseStory], runners: [netRunner], sources: [netSource],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, governedBy: ops, roles: [w], classes: [ops], root: work, protocols: [work], roster: {{ seating: {{}}, caps: {{}}, grants: {grants} as never }} }}) }});\n",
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
        assert_eq!(w.show(&["cases"])["rows"][0]["protocol"], "work");
        let story = w.show(&["case-story", "c-000001"]).to_string();
        assert!(story.contains("source feed key item-1"), "{story}");
    }

    #[test]
    fn bearer_secret_is_injected_and_bound_to_matching_origin() {
        let srv_a = FakeServer::spawn(1, |_| ok_resp("done"));
        let srv_b = FakeServer::spawn(1, |_| ok_resp("leak"));
        let grants = format!(
            "{{acme:{{network:[{{scheme:\"http\",authority:\"{}\",methods:[\"GET\"],pathPrefixes:[\"/api\"],secrets:[\"gh_token\"]}},{{scheme:\"http\",authority:\"{}\",methods:[\"GET\"],pathPrefixes:[\"/hook\"]}}]}}}}",
            srv_a.authority, srv_b.authority
        );
        let inst = net_inst(NET, &grants);
        let url_a = format!("http://{}/api", srv_a.authority);
        let url_b = format!("http://{}/hook", srv_b.authority);

        let w = World::new(
            "net-sec-ok",
            &inst,
            &cfg_for(&json!({"url": url_a, "bearerSecret": "gh_token"})),
        );
        fs::create_dir_all(w.xdg[0].join("telar/acme")).unwrap();
        fs::write(
            w.xdg[0].join("telar/acme/secrets.json"),
            r#"{"gh_token":"sec-xyz"}"#,
        )
        .unwrap();
        w.telar().args(["host", "--once"]).assert().code(0);
        let seen = srv_a.requests.lock().unwrap()[0].to_ascii_lowercase();
        assert!(seen.contains("authorization: bearer sec-xyz"), "{seen}");
        assert!(!w.last_holder().to_string().contains("sec-xyz"));
        assert_eq!(srv_a.finish(), 1);

        let cross = run_refusal(
            "net-sec-cross",
            &inst,
            &json!({"url": url_b, "bearerSecret": "gh_token"}),
        );
        assert_eq!(cross["code"], "SECRET_NOT_GRANTED");
        let fix = cross["fix"].as_str().unwrap();
        assert!(
            fix.contains("roster.grants[\"acme\"].network") && fix.contains("gh_token"),
            "{fix}"
        );
        assert_eq!(srv_b.hits(), 0);
        assert_eq!(
            run_refusal(
                "net-sec-other",
                &inst,
                &json!({"url": url_a, "bearerSecret": "other"})
            )["code"],
            "SECRET_NOT_GRANTED"
        );
    }

    #[test]
    fn bearer_secret_refuses_missing_corrupt_and_ungranted_without_oracle() {
        let grants = r#"{acme:{network:[{scheme:"http",authority:"127.0.0.1:1",methods:["GET"],pathPrefixes:["/api"],secrets:["gh_token","missing"]}]}}"#;
        let inst = net_inst(NET, grants);
        let u = "http://127.0.0.1:1/api";
        let miss = run_refusal(
            "net-sec-miss",
            &inst,
            &json!({"url": u, "bearerSecret": "missing"}),
        );
        assert_eq!(miss["code"], "SECRET_NOT_FOUND");
        assert!(miss["fix"].as_str().unwrap().contains("secrets.json"));

        let w_bad = World::new(
            "net-sec-bad",
            &inst,
            &cfg_for(&json!({"url": u, "bearerSecret": "gh_token"})),
        );
        fs::create_dir_all(w_bad.xdg[0].join("telar/acme")).unwrap();
        fs::write(w_bad.xdg[0].join("telar/acme/secrets.json"), "{bad").unwrap();
        assert_eq!(w_bad.host_refusal()["code"], "SECRET_ERROR");

        let oracle = run_refusal(
            "net-sec-oracle",
            &net_inst(NET, "{}"),
            &json!({"url": u, "bearerSecret": "missing"}),
        );
        assert_eq!(oracle["code"], "GRANT_REFUSED");
    }

    #[test]
    fn bearer_secret_refuses_non_loopback_http_and_auth_header_conflict() {
        let grants = r#"{acme:{network:[{scheme:"http",authority:"example.com",methods:["GET"],pathPrefixes:["/api"],secrets:["gh_token"]},{scheme:"http",authority:"127.0.0.1.evil.test",methods:["GET"],pathPrefixes:["/api"],secrets:["gh_token"]},{scheme:"http",authority:"127.0.0.1:1",methods:["GET"],pathPrefixes:["/api"],secrets:["gh_token"]}]}}"#;
        let inst = net_inst(NET, grants);
        for (tag, opts) in [
            (
                "net-sec-http",
                json!({"url": "http://example.com/api", "bearerSecret": "gh_token"}),
            ),
            (
                "net-sec-spoof",
                json!({"url": "http://127.0.0.1.evil.test/api", "bearerSecret": "gh_token"}),
            ),
            (
                "net-sec-both",
                json!({"url": "http://127.0.0.1:1/api", "bearerSecret": "gh_token", "authHeader": "Bearer x"}),
            ),
        ] {
            let r = run_refusal(tag, &inst, &opts);
            assert_eq!(r["code"], "INVALID_NETWORK_REQUEST", "{tag}: {r}");
        }
    }
}
