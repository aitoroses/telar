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
        handle: Option<JoinHandle<()>>,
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
                handle: Some(handle),
            }
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }

        fn finish(mut self) -> usize {
            if let Some(h) = self.handle.take() {
                h.join().unwrap();
            }
            self.hits()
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
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let world = Self {
                _root: root,
                dir,
                xdg,
            };
            fs::write(world.dir.join("installation.ts"), inst).unwrap();
            world
                .telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            let cfg = format!(
                "import {{ acme as i }} from \"./installation.ts\";\nexport default i.config({{{config}}} as never);\n"
            );
            fs::write(world.dir.join("telar.config.ts"), cfg).unwrap();
            world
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
            let out = self.telar().args(["host", "--once"]).assert().code(1);
            serde_json::from_slice(&out.get_output().stderr).unwrap()
        }

        fn last_holder(&self) -> Value {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let raw: String = db
                .query_row(
                    "SELECT payload FROM facts WHERE kind = 'seat-bound' ORDER BY seq DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()["holder"].clone()
        }

        fn show(&self, args: &[&str]) -> Value {
            let out = self.telar().arg("show").args(args).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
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
                "    if (typeof options.rawJson === \"string\") {{ const b = Reflect.get(globalThis, \"__telar_network\") as (s: string) => string; const r = JSON.parse(b(options.rawJson)) as {{ ok: boolean; code?: string; message?: string }}; if (!r.ok) throw new PowerError(r.code ?? \"POWER_ERROR\", r.message ?? \"err\"); return {{ ref: \"raw\", state: \"idle\" }}; }}\n",
                "    const res = p.network({{ url: String(options.url), ...(options.method ? {{ method: options.method as \"GET\" | \"POST\" }} : {{}}), ...(options.authHeader ? {{ headers: {{ Authorization: String(options.authHeader) }} }} : {{}}), ...(options.bearerSecret ? {{ bearerSecret: String(options.bearerSecret) }} : {{}}) }});\n",
                "    const ex = options.redirUrl ? p.network({{ url: String(options.redirUrl) }}) : undefined;\n",
                "    return {{ ref: \"r-1\", state: \"idle\", holder: {{ status: String(res.status), body: res.body, hdr: res.headers[\"x-mixed-case\"] ?? \"none\", timed: res.startedAt && res.endedAt ? \"yes\" : \"no\", ...(ex ? {{ redirStatus: String(ex.status), redirLoc: ex.headers.location ?? \"\" }} : {{}}) }} }};\n",
                "  }}, poll: ({{ ref }}) => ({{ ref, state: \"idle\" }}), end: () => {{}} }});\n",
                "const netSource = defineSource({{ id: \"acme/source/net/1\", options: anyS, event: {{ title: txt }},\n",
                "  poll({{ options }}, p) {{ return (JSON.parse(p.network({{ url: String(options.url) }}).body) as {{ id: string; title: string }}[]).map((it) => ({{ key: it.id, at: \"2026-11-30T10:00:00Z\", data: {{ title: it.title }} }})); }} }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", capabilities: {caps}, runners: [netRunner], sources: [netSource],\n",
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
    fn granted_get_returns_lowercased_headers_timestamps_and_does_not_follow_redirects() {
        let target = FakeServer::spawn(1, |_| ok_resp("secret"));
        let target_url = format!("http://{}/secret", target.authority);
        let loc = target_url.clone();
        let srv = FakeServer::spawn(2, move |req| {
            if req.starts_with("GET /redir ") {
                format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n")
            } else {
                String::from(
                    "HTTP/1.1 200 OK\r\nX-Mixed-Case: Yes\r\nContent-Length: 5\r\n\r\nhello",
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
            (&json!("200"), &json!("hello"), &json!("Yes"), &json!("yes"))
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
    fn bearer_secret_is_injected_after_grant_never_exposed_and_not_an_oracle() {
        let srv = FakeServer::spawn(1, |_| ok_resp("done"));
        let u = format!("http://{}/api", srv.authority);
        let inst = net_inst(NET, &grant("acme", &srv.authority, r#"["/api"]"#));
        let ok_opts = json!({"url": u, "bearerSecret": "gh_token"});
        let w = World::new("net-sec-ok", &inst, &cfg_for(&ok_opts));
        fs::create_dir_all(w.xdg[0].join("telar/acme")).unwrap();
        fs::write(
            w.xdg[0].join("telar/acme/secrets.json"),
            r#"{"gh_token":"sec-xyz"}"#,
        )
        .unwrap();
        w.telar().args(["host", "--once"]).assert().code(0);
        let seen = srv.requests.lock().unwrap()[0].to_ascii_lowercase();
        assert!(seen.contains("authorization: bearer sec-xyz"), "{seen}");
        assert!(!w.last_holder().to_string().contains("sec-xyz"));
        assert_eq!(srv.finish(), 1);

        let miss = json!({"url": u, "bearerSecret": "missing"});
        let r_miss = run_refusal("net-sec-miss", &inst, &miss);
        assert_eq!(r_miss["code"], "SECRET_NOT_FOUND");
        assert!(r_miss["fix"].as_str().unwrap().contains("secrets.json"));
        assert_eq!(
            run_refusal("net-sec-oracle", &net_inst(NET, "{}"), &miss)["code"],
            "GRANT_REFUSED"
        );
        let both = json!({"url": u, "bearerSecret": "gh_token", "authHeader": "Bearer x"});
        assert_eq!(
            run_refusal("net-sec-both", &inst, &both)["code"],
            "INVALID_NETWORK_REQUEST"
        );
    }

    #[test]
    fn refuses_malformed_urls_unknown_grantee_field_and_unreachable_endpoint() {
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = format!("127.0.0.1:{}", closed.local_addr().unwrap().port());
        drop(closed);
        let inst = net_inst(NET, &grant("acme", &a, r#"["/"]"#));
        let raw = json!({"url": format!("http://{a}/x"), "grantee": "telar.std"}).to_string();
        for (tag, opts) in [
            ("net-scheme", json!({"url": format!("ftp://{a}/x")})),
            ("net-frag", json!({"url": format!("http://{a}/a#frag")})),
            ("net-user", json!({"url": format!("http://user@{a}/a")})),
            ("net-dotdot", json!({"url": format!("http://{a}/a/../b")})),
            ("net-grantee", json!({"rawJson": raw})),
        ] {
            let r = run_refusal(tag, &inst, &opts);
            assert_eq!(r["code"], "INVALID_NETWORK_REQUEST", "{tag}: {r}");
        }
        let err_opt = json!({"url": format!("http://{a}/x")});
        assert_eq!(
            run_refusal("net-err", &inst, &err_opt)["code"],
            "NETWORK_ERROR"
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
}
