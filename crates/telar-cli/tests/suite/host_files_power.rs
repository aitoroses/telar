#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str, inst: &str, config: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            let xdg = [root.join("c"), root.join("d"), root.join("s")];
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
            let raw: String = db
                .query_row(
                    "SELECT payload FROM facts WHERE kind = 'seat-bound' ORDER BY seq DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()["holder"].clone()
        }
    }

    fn installation(caps: &str, grants: &str, wake_body: &str) -> String {
        format!(
            r#"import {{ answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema }} from "telar/spec";
const w = role("worker", {{ view: "all" }});
const ops = defineClass("ops", {{ authorized: [w] }});
const work = protocol("work", {{ data: fields({{}}), states: ["open", "done"], start: "open", final: ["done"], steps: [step("go", {{ from: "open", to: "done", needs: [answer(w, contract("e", {{}}))] }})] }});
const opts: StandardSchema<Record<string, never>> = {{ "~standard": {{ version: 1, vendor: "acme", validate: () => ({{ value: {{}} }}) }} }};
const r = defineRunner({{ id: "acme/runner/files/1", options: opts,
  wake(_input, powers) {{ {wake_body} }},
  poll({{ ref }}) {{ return {{ ref, state: "idle" }}; }},
  end() {{}},
}});
export const acme = defineInstallation({{ name: "acme", capabilities: [{caps}], runners: [r],
  spec: ({{ name }}) => installation({{ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ {grants} }} }} }} }}),
}});
export const {{ declare, call }} = acme;
"#
        )
    }

    const CONFIG: &str = r#"name: "acme", initialCases: [{ kind: "open", protocol: "work", data: {} }], seating: { runner: "acme/runner/files/1" }"#;

    #[test]
    fn host_files_power_reads_writes_and_removes_inside_granted_roots() {
        let body = r#"
            const cfg = powers.files.read("config", "note.txt") ?? "missing";
            const before = powers.files.read("workspaces", "sub/file.txt") ?? "none";
            powers.files.write("workspaces", "sub/file.txt", "v1");
            const after = powers.files.read("workspaces", "sub/file.txt") ?? "none";
            const rm1 = String(powers.files.remove("workspaces", "sub/file.txt"));
            const rm2 = String(powers.files.remove("workspaces", "sub/file.txt"));
            powers.files.write("workspaces", "kept/out.txt", `${cfg}|${before}|${after}|${rm1}|${rm2}`);
            return { ref: "r-1", state: "working", holder: { summary: `${cfg}|${before}|${after}|${rm1}|${rm2}` } };
        "#;
        let inst = installation(
            r#""files""#,
            r#"roots: [{ root: "workspaces" }], files: [{ root: "config", mode: "read" }, { root: "workspaces" }]"#,
            body,
        );
        let w = World::new("host-files-ok", &inst, CONFIG);
        fs::write(w.dir.join("note.txt"), "from-cfg").unwrap();
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(
            w.last_holder()["summary"],
            json!("from-cfg|none|v1|true|false")
        );
        let kept = w.xdg[2].join("telar/acme/roots/workspaces/kept/out.txt");
        assert_eq!(
            fs::read_to_string(kept).unwrap(),
            "from-cfg|none|v1|true|false"
        );
    }

    #[test]
    fn host_files_power_refuses_config_write_ungranted_root_escape_and_symlink() {
        let grants = r#"roots: [{ root: "workspaces" }], files: [{ root: "config", mode: "read" }, { root: "workspaces" }]"#;
        for (tag, caps, body) in [
            (
                "host-files-no-cap",
                "",
                r#"powers.files.read("config", "telar.config.ts"); return { ref: "r", state: "idle" };"#,
            ),
            (
                "host-files-cfg-wr",
                r#""files""#,
                r#"powers.files.write("config", "x.txt", "no"); return { ref: "r", state: "idle" };"#,
            ),
            (
                "host-files-ungranted",
                r#""files""#,
                r#"powers.files.read("other", "x.txt"); return { ref: "r", state: "idle" };"#,
            ),
            (
                "host-files-escape",
                r#""files""#,
                r#"powers.files.read("workspaces", "../escape.txt"); return { ref: "r", state: "idle" };"#,
            ),
        ] {
            let inst = installation(caps, grants, body);
            let w = World::new(tag, &inst, CONFIG);
            let refusal = w.host_refusal();
            assert_eq!(refusal["code"], json!("GRANT_REFUSED"), "{tag}: {refusal}");
        }

        let outside = scratch("host-files-sym-out").unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let inst = installation(
            r#""files""#,
            grants,
            r#"powers.files.read("workspaces", "sym.txt"); return { ref: "r", state: "idle" };"#,
        );
        let w = World::new("host-files-sym", &inst, CONFIG);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        symlink(outside.join("secret.txt"), ws.join("sym.txt")).unwrap();
        let refusal = w.host_refusal();
        assert_eq!(refusal["code"], json!("GRANT_REFUSED"), "{refusal}");
    }

    #[test]
    fn host_refuses_symlinked_state_root_leaf_and_nested_root_ancestor() {
        for (tag, root, link_name) in [
            ("host-files-leaf-sym", "workspaces", "workspaces"),
            ("host-files-nested-sym", "a/b", "a"),
        ] {
            let outside = scratch(&format!("{tag}-out")).unwrap();
            fs::write(outside.join("secret.txt"), "keep").unwrap();
            let grants = format!(r#"roots: [{{ root: "{root}" }}], files: [{{ root: "{root}" }}]"#);
            let body = format!(
                r#"powers.files.write("{root}", "pwn.txt", "no"); return {{ ref: "r", state: "idle" }};"#
            );
            let inst = installation(r#""files""#, &grants, &body);
            let w = World::new(tag, &inst, CONFIG);
            let roots_base = w.xdg[2].join("telar/acme/roots");
            fs::create_dir_all(&roots_base).unwrap();
            symlink(&outside, roots_base.join(link_name)).unwrap();
            let out = w.telar().args(["host", "--once"]).assert().code(0);
            let stderr = String::from_utf8_lossy(&out.get_output().stderr);
            assert!(stderr.contains("symlink rejected"), "{tag}: {stderr}");
            assert!(!outside.join("b").exists(), "{tag}");
            assert!(!outside.join("pwn.txt").exists(), "{tag}");
        }
    }

    #[test]
    fn host_provisions_legacy_dot_root_while_files_grant_refuses_dot() {
        let legacy_inst = installation(
            "",
            r#"roots: [{ root: "." }]"#,
            r#"return { ref: "r-dot", state: "working", holder: { summary: "ok" } };"#,
        );
        let w = World::new("host-legacy-dot-root", &legacy_inst, CONFIG);
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(w.last_holder()["summary"], json!("ok"));
        assert!(w.xdg[2].join("telar/acme/roots").is_dir());

        let bad_files_inst = installation(
            r#""files""#,
            r#"roots: [{ root: "." }], files: [{ root: "." }]"#,
            r#"return { ref: "r-bad", state: "idle" };"#,
        );
        let root = scratch("host-files-dot-refused").unwrap();
        let dir = root.join("team");
        let xdg = [root.join("c"), root.join("d"), root.join("s")];
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("installation.ts"), bad_files_inst).unwrap();
        let cfg = format!(
            "import {{ acme as i }} from \"./installation.ts\";\nexport default i.config({{{CONFIG}}} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
        let out = cmd
            .current_dir(&dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_CONFIG_HOME", &xdg[0])
            .env("XDG_DATA_HOME", &xdg[1])
            .env("XDG_STATE_HOME", &xdg[2])
            .env(
                "XDG_CACHE_HOME",
                shared_cache_dir(xdg[2].with_file_name("xdg-cache")),
            )
            .arg("check")
            .assert()
            .failure();
        let stdout = String::from_utf8_lossy(&out.get_output().stdout);
        assert!(stdout.contains("must name a subdirectory"), "{stdout}");
    }

    const REMOVE_DIR_BODY: &str = r#"
        const results: string[] = [];
        const check = (label: string, root: string, path: string) => {
          try {
            const removed = powers.files.removeDir(root, path);
            results.push(`${label}:${String(removed)}`);
          } catch (err) {
            const code = typeof err === "object" && err !== null && "code" in err ? String(err.code) : "ERR";
            results.push(`${label}:${code}`);
          }
        };
        check("tree", "workspaces", "seat-a");
        check("again", "workspaces", "seat-a");
        check("file", "workspaces", "plain.txt");
        check("root", "workspaces", "");
        check("dot", "workspaces", ".");
        check("up", "workspaces", "../outside");
        check("sym", "workspaces", "linkout");
        check("cfg", "config", "sub");
        check("other", "other", "sub");
        results.push(`m:${String(powers.files.mode?.("workspaces"))}/${String(powers.files.mode?.("config"))}/${String(powers.files.mode?.("other"))}`);
        return { ref: "r-rm", state: "working", holder: { summary: results.join(",") } };
    "#;

    #[test]
    fn host_files_power_remove_dir_cleans_tree_and_refuses_root_escapes_and_symlinks() {
        let outside = scratch("host-files-rmdir-out").unwrap();
        fs::write(outside.join("precious.txt"), "keep").unwrap();
        let inst = installation(
            r#""files""#,
            r#"roots: [{ root: "workspaces" }], files: [{ root: "config", mode: "read" }, { root: "workspaces" }]"#,
            REMOVE_DIR_BODY,
        );
        let w = World::new("host-files-rmdir", &inst, CONFIG);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(ws.join("seat-a/nested")).unwrap();
        fs::write(ws.join("seat-a/nested/f.txt"), "x").unwrap();
        fs::write(ws.join("plain.txt"), "p").unwrap();
        symlink(&outside, ws.join("seat-a/inner-link")).unwrap();
        symlink(&outside, ws.join("linkout")).unwrap();
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(
            w.last_holder()["summary"],
            json!(
                "tree:true,again:false,file:FILES_ERROR,root:GRANT_REFUSED,dot:GRANT_REFUSED,up:GRANT_REFUSED,sym:GRANT_REFUSED,cfg:GRANT_REFUSED,other:GRANT_REFUSED,m:read-write/read/undefined"
            )
        );
        assert!(!ws.join("seat-a").exists());
        assert!(ws.is_dir());
        assert_eq!(
            fs::read_to_string(outside.join("precious.txt")).unwrap(),
            "keep"
        );
    }

    fn run_git(cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn failed_wake_workspace_inst(origin: &Path) -> String {
        let url = serde_json::to_string(&origin.display().to_string()).unwrap();
        format!(
            r#"import {{ answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, RunnerError, step, type StandardSchema }} from "telar/spec";
import {{ GIT_WORKSPACE_GRANT, gitWorkspace }} from "telar/std";
const w = role("worker", {{ view: "all" }});
const ops = defineClass("ops", {{ authorized: [w] }});
const work = protocol("work", {{ data: fields({{}}), states: ["open", "done"], start: "open", final: ["done"], steps: [step("go", {{ from: "open", to: "done", needs: [answer(w, contract("e", {{}}))] }})] }});
const opts: StandardSchema<Record<string, never>> = {{ "~standard": {{ version: 1, vendor: "acme", validate: () => ({{ value: {{}} }}) }} }};
const rootsOf = (p: {{ readonly roots: Readonly<Record<string, string>> }}) => ({{ repos: p.roots["repos"] ?? "", workspaces: p.roots["workspaces"] ?? "" }});
const r = defineRunner({{ id: "acme/runner/wsfail/1", options: opts,
  wake({{ seat }}, powers) {{
    gitWorkspace(powers, rootsOf(powers)).prepare({{ seat: seat.seat, branch: `acme/${{seat.seat}}`, repos: [{{ id: "app", url: {url}, base: "main" }}] }});
    powers.files.write("workspaces", `${{seat.seat}}/notes.txt`, "private");
    throw new RunnerError("SPAWN_FAILED", "agent spawn failed after prepare");
  }},
  poll() {{ throw new RunnerError("UNEXPECTED_POLL", "poll must not run without ref"); }},
  end({{ seat, ref }}, powers) {{
    if (ref !== "") throw new RunnerError("UNEXPECTED_REF", `expected empty ref, got ${{ref}}`);
    gitWorkspace(powers, rootsOf(powers)).remove({{ seat: seat.seat, repos: ["app"] }});
  }},
}});
export const acme = defineInstallation({{ name: "acme", capabilities: ["process", "files"], runners: [r],
  spec: ({{ name }}) => installation({{ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ roots: [{{ root: "repos" }}, {{ root: "workspaces" }}], files: [{{ root: "workspaces" }}], process: [...GIT_WORKSPACE_GRANT] }} }} }} }}),
}});
export const {{ declare, call }} = acme;
"#
        )
    }

    fn setup_failed_first_wake_world(tag: &str) -> World {
        let origin_scratch = scratch(&format!("{tag}-origin")).unwrap();
        let origin = origin_scratch.join("app");
        fs::create_dir_all(&origin).unwrap();
        run_git(&origin, &["init", "-q", "-b", "main"]);
        run_git(&origin, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let inst = failed_wake_workspace_inst(&origin);
        let cfg = r#"name: "acme", initialCases: [{ kind: "open", protocol: "work", data: {} }], seating: { runner: "acme/runner/wsfail/1" }"#;
        let w = World::new(tag, &inst, cfg);
        w.telar().arg("check").assert().code(0);
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stderr.contains("SPAWN_FAILED"), "{stderr}");
        let state = w.xdg[2].join("telar/acme");
        assert!(state.join("roots/workspaces/s-000001/app").is_dir());
        assert!(state.join("roots/workspaces/s-000001/notes.txt").is_file());
        let bare = state.join("roots/repos/app.git");
        assert_ne!(run_git(&bare, &["branch", "--list", "acme/s-000001"]), "");
        let share = w.xdg[1].join("telar/acme");
        assert!(
            fs::read_to_string(share.join("seat-runners.json"))
                .unwrap()
                .contains("s-000001")
        );
        drop(origin_scratch);
        w
    }

    fn assert_failed_wake_cleaned(w: &World) {
        let state = w.xdg[2].join("telar/acme");
        let bare = state.join("roots/repos/app.git");
        assert!(!state.join("roots/workspaces/s-000001").exists());
        assert!(state.join("roots/workspaces").is_dir());
        assert!(!run_git(&bare, &["worktree", "list", "--porcelain"]).contains("s-000001"));
        assert_eq!(run_git(&bare, &["branch", "--list", "acme/s-000001"]), "");
        assert!(!state.join("seats/s-000001.json").exists());
        assert!(!state.join("turns/s-000001.json").exists());
        let share = w.xdg[1].join("telar/acme");
        for p in [
            share.join("seat-runners.json"),
            state.join("runner-errors.json"),
            state.join("stuck-notices.json"),
        ] {
            if p.exists() {
                assert!(
                    !fs::read_to_string(&p).unwrap().contains("s-000001"),
                    "{} still references s-000001",
                    p.display()
                );
            }
        }
    }

    #[test]
    fn failed_first_wake_cleans_workspace_worktree_branch_and_state_on_cancel() {
        let w = setup_failed_first_wake_world("failed-wake-cancel");
        let answer_path = w.dir.join("done.json");
        fs::write(&answer_path, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", answer_path.to_str().unwrap()])
            .assert()
            .code(0);
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stderr.is_empty(), "{stderr}");
        assert_failed_wake_cleaned(&w);
    }

    #[test]
    fn failed_first_wake_cleans_workspace_worktree_branch_and_state_on_retire() {
        let w = setup_failed_first_wake_world("failed-wake-retire");
        let out = w.telar().args(["retire", "acme"]).assert().code(0);
        let stdout = String::from_utf8_lossy(&out.get_output().stdout);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stdout.contains("CLOSED s-000001"), "{stdout}{stderr}");
        assert!(stderr.is_empty(), "{stderr}");
        assert_failed_wake_cleaned(&w);
    }

    fn nested_workspace_inst(origin: &Path, files_grant: &str) -> String {
        let url = serde_json::to_string(&origin.display().to_string()).unwrap();
        format!(
            r#"import {{ answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, type StandardSchema }} from "telar/spec";
import {{ GIT_WORKSPACE_GRANT, gitWorkspace }} from "telar/std";
const w = role("worker", {{ view: "all" }});
const ops = defineClass("ops", {{ authorized: [w] }});
const work = protocol("work", {{ data: fields({{}}), states: ["open", "done"], start: "open", final: ["done"], steps: [step("go", {{ from: "open", to: "done", needs: [answer(w, contract("e", {{}}))] }})] }});
const opts: StandardSchema<Record<string, never>> = {{ "~standard": {{ version: 1, vendor: "acme", validate: () => ({{ value: {{}} }}) }} }};
const rootsOf = (p: {{ readonly roots: Readonly<Record<string, string>> }}) => ({{ repos: p.roots["repos"] ?? "", workspaces: `${{p.roots["workspaces"] ?? ""}}/team` }});
const r = defineRunner({{ id: "acme/runner/wsnest/1", options: opts,
  wake({{ seat }}, powers) {{
    gitWorkspace(powers, rootsOf(powers)).prepare({{ seat: seat.seat, branch: `acme/${{seat.seat}}`, repos: [{{ id: "app", url: {url}, base: "main" }}] }});
    powers.files.write("workspaces", `team/${{seat.seat}}/notes.txt`, "private");
    return {{ ref: "r-nest", state: "working" }};
  }},
  poll({{ ref }}) {{ return {{ ref, state: "idle" }}; }},
  end({{ seat }}, powers) {{ gitWorkspace(powers, rootsOf(powers)).remove({{ seat: seat.seat, repos: ["app"] }}); }},
}});
export const acme = defineInstallation({{ name: "acme", capabilities: ["process", "files"], runners: [r],
  spec: ({{ name }}) => installation({{ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ roots: [{{ root: "repos" }}, {{ root: "workspaces" }}], {files_grant}process: [...GIT_WORKSPACE_GRANT] }} }} }} }}),
}});
export const {{ declare, call }} = acme;
"#
        )
    }

    #[test]
    fn workspace_preflight_refuses_unwritable_process_root_and_cleans_writable_nested_root() {
        let origin_scratch = scratch("ws-preflight-origin").unwrap();
        let origin = origin_scratch.join("app");
        fs::create_dir_all(&origin).unwrap();
        run_git(&origin, &["init", "-q", "-b", "main"]);
        run_git(&origin, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let cfg = r#"name: "acme", initialCases: [{ kind: "open", protocol: "work", data: {} }], seating: { runner: "acme/runner/wsnest/1" }"#;

        for (tag, grant) in [
            ("ws-preflight-absent", ""),
            (
                "ws-preflight-ro",
                r#"files: [{ root: "workspaces", mode: "read" }], "#,
            ),
        ] {
            let inst = nested_workspace_inst(&origin, grant);
            let w = World::new(tag, &inst, cfg);
            w.telar().arg("check").assert().code(0);
            assert_eq!(w.host_refusal()["code"], json!("GRANT_REFUSED"), "{tag}");
            let roots = w.xdg[2].join("telar/acme/roots");
            assert!(!roots.join("repos/app.git").exists(), "{tag}");
            assert!(!roots.join("workspaces/team").exists(), "{tag}");
        }

        assert_writable_nested_workspace_preserves_probe_file(&origin, cfg);
    }

    fn assert_writable_nested_workspace_preserves_probe_file(origin: &Path, cfg: &str) {
        let rw_inst = nested_workspace_inst(origin, r#"files: [{ root: "workspaces" }], "#);
        let rw = World::new("ws-preflight-rw", &rw_inst, cfg);
        rw.telar().arg("check").assert().code(0);
        let rw_state = rw.xdg[2].join("telar/acme/roots");
        let probe_file = rw_state.join("workspaces/team/+telar-workspace-write-check/+");
        fs::create_dir_all(probe_file.parent().unwrap()).unwrap();
        fs::write(&probe_file, "keep-probe").unwrap();
        rw.telar().args(["host", "--once"]).assert().code(0);
        assert!(rw_state.join("workspaces/team/s-000001/app").is_dir());
        assert!(
            rw_state
                .join("workspaces/team/s-000001/notes.txt")
                .is_file()
        );
        assert_eq!(fs::read_to_string(&probe_file).unwrap(), "keep-probe");
        let answer_path = rw.dir.join("done.json");
        fs::write(&answer_path, "{}").unwrap();
        rw.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", answer_path.to_str().unwrap()])
            .assert()
            .code(0);
        rw.telar().args(["host", "--once"]).assert().code(0);
        assert!(!rw_state.join("workspaces/team/s-000001").exists());
        assert_eq!(fs::read_to_string(&probe_file).unwrap(), "keep-probe");
        assert_eq!(
            run_git(
                &rw_state.join("repos/app.git"),
                &["branch", "--list", "acme/s-000001"]
            ),
            ""
        );
    }
}
