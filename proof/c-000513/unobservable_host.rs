#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    const WHY: &str = "no pull request has head d4606e8e in acme/api";

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    const INST: &str = concat!(
        "import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const pr = contract(\"pr\", { repo: t.string({ nonEmpty: true }), head: t.string({ nonEmpty: true }) });\n",
        "const params: StandardSchema<{ readonly executable: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => {\n",
        "  const executable = typeof raw === \"object\" && raw !== null ? Reflect.get(raw, \"executable\") : undefined;\n",
        "  return typeof executable === \"string\" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: [\"executable\"], message: \"executable must be a non-empty string\" }] };\n",
        "} } };\n",
        "const pull = defineObserver({ id: \"acme/observe/pull/1\", params,\n",
        "  observe: ({ check, args, params }, powers) => {\n",
        "    const out = powers.process({ executable: params.executable, args: [], stdin: JSON.stringify({ check, args }) }).stdout.trim();\n",
        "    if (out === \"merged\") return { ok: true };\n",
        "    if (out === \"none\") return { ok: null, unobservable: \"__WHY__\" } as never;\n",
        "    return { ok: null };\n",
        "  } });\n",
        "const merged = check(\"github.merged\", { input: pr, observe: { observer: \"acme/observe/pull/1\", params: { executable: \"__PULLS__\" } } });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }), head: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data, states: [\"merge-requested\", \"done\"], start: \"merge-requested\", final: [\"done\"],\n",
        "  steps: [step(\"merged\", { from: \"merge-requested\", to: \"done\", needs: [merged({ repo: data.repo, head: data.head })] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [pull], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"__PULLS__\", args: [] }] } } },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", seating: { roles: { worker: { manual: true } } },\n",
        "  initialCases: [\n",
        "    { kind: \"open\", protocol: \"work\", data: { repo: \"api\", head: \"d4606e8e\" } },\n",
        "    { kind: \"open\", protocol: \"work\", data: { repo: \"web\", head: \"5bd81292\" } },\n",
        "  ] } as never);\n",
    );

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let pulls = dir.join("pulls.sh");
            fs::write(
                &pulls,
                format!(
                    "#!/bin/sh\nin=$(cat)\ncase \"$in\" in *'\"repo\":\"api\"'*) r=api ;; *) r=web ;; esac\ncat '{}'/mode-$r\n",
                    dir.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&pulls, fs::Permissions::from_mode(0o755)).unwrap();
            let inst = INST
                .replace("__PULLS__", &pulls.display().to_string())
                .replace("__WHY__", WHY);
            fs::write(dir.join("installation.ts"), inst).unwrap();
            let w = Self {
                _root: root,
                dir,
                xdg,
            };
            w.mode("api", "none");
            w.mode("web", "open");
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            fs::write(w.dir.join("telar.config.ts"), CONFIG).unwrap();
            w.telar().arg("check").assert().code(0);
            w
        }

        fn mode(&self, repo: &str, mode: &str) {
            fs::write(self.dir.join(format!("mode-{repo}")), format!("{mode}\n")).unwrap();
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

        fn pass(&self) {
            self.telar().args(["host", "--once"]).assert().code(0);
        }

        fn status(&self) -> Value {
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn text(&self, args: &[&str]) -> String {
            let out = self.telar().args(args).assert().code(0);
            String::from_utf8_lossy(&out.get_output().stdout).into_owned()
        }

        fn awaited(&self, repo: &str) -> Option<Value> {
            let view = self.status();
            view["awaitedChecks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["check"] == "github.merged" && c["args"]["repo"] == repo)
                .cloned()
        }

        fn facts(&self) -> (i64, i64) {
            let conn = Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let count = |sql: &str| conn.query_row(sql, [], |row| row.get(0)).unwrap();
            (
                count("SELECT COUNT(*) FROM facts"),
                count("SELECT COUNT(*) FROM facts WHERE kind = 'check-observed'"),
            )
        }
    }

    fn stuck_lines(out: &str) -> Vec<&str> {
        out.lines()
            .filter(|l| l.trim_start().starts_with("STUCK "))
            .collect()
    }

    #[test]
    fn proof_c000513_a_check_with_no_pull_request_is_reported_stuck_and_an_open_one_is_not() {
        let w = World::new("c513-stuck");
        w.pass();

        let api = w.awaited("api").expect("api check still awaited");
        assert_eq!(api["unobservable"]["why"], WHY, "{api}");
        assert!(api["unobservable"]["since"].is_number(), "{api}");
        let web = w.awaited("web").expect("web check still awaited");
        assert!(web.get("unobservable").is_none(), "{web}");

        let check = w.text(&["check"]);
        let stuck = stuck_lines(&check);
        assert_eq!(stuck.len(), 1, "{check}");
        let line = stuck[0];
        assert!(line.contains("c-000001"), "{check}");
        assert!(line.contains("github.merged"), "{check}");
        assert!(line.contains(WHY), "{check}");
        assert!(!check.contains("c-000002"), "{check}");

        let status = w.text(&["status"]);
        assert!(
            status
                .lines()
                .any(|l| l.contains("c-000001") && l.contains("github.merged") && l.contains(WHY)),
            "{status}"
        );
        assert!(
            !status.lines().any(|l| l.contains("c-000002")
                && (l.contains(WHY) || l.contains("waits on") || l.contains("deadlock"))),
            "{status}"
        );
    }

    #[test]
    fn proof_c000513_unobservable_writes_no_fact_moves_nothing_and_clears_when_a_pull_request_opens()
     {
        let w = World::new("c513-report-only");
        w.pass();
        let (facts, observed) = w.facts();
        assert_eq!(observed, 0);
        let since = w.awaited("api").unwrap()["unobservable"]["since"].clone();
        assert!(since.is_number(), "{}", w.status());

        w.pass();
        assert_eq!(w.facts(), (facts, 0));
        let api = w.awaited("api").expect("the stuck case stays open");
        assert_eq!(api["unobservable"]["since"], since, "{api}");
        w.telar().arg("replay").assert().code(0);

        w.mode("api", "open");
        w.pass();
        let api = w
            .awaited("api")
            .expect("an open pull request keeps it awaited");
        assert!(api.get("unobservable").is_none(), "{api}");
        assert!(stuck_lines(&w.text(&["check"])).is_empty());

        w.mode("api", "merged");
        w.pass();
        assert!(w.awaited("api").is_none(), "{}", w.status());
        assert!(w.awaited("web").is_some());
        w.telar().arg("replay").assert().code(0);
    }
}
