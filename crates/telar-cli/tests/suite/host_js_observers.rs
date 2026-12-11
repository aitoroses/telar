#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use rusqlite::Connection;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str, grantee: &str, observer: &str, params: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let flags = dir.join("flags.sh");
            fs::write(
                &flags,
                "#!/bin/sh\ngrep -q '\"repo\":\"api\"' && echo on || echo off\n",
            )
            .unwrap();
            fs::set_permissions(&flags, fs::Permissions::from_mode(0o755)).unwrap();
            let flags = flags.display().to_string();
            let inst = INST
                .replace("__PARAMS__", &params.replace("__FLAGS__", &flags))
                .replace("__GRANTEE__", grantee)
                .replace("__OBSERVER__", observer)
                .replace("__FLAGS__", &flags);
            fs::write(dir.join("installation.ts"), &inst).unwrap();
            fs::write(dir.join("spec-a.ts"), inst).unwrap();
            let world = Self {
                _root: root,
                dir,
                xdg,
            };
            world
                .telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            fs::write(world.dir.join("telar.config.ts"), CONFIG).unwrap();
            world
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

        fn host_once(&self) -> Value {
            self.telar()
                .args(["host", "--once"])
                .assert()
                .code(0)
                .stdout("");
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn flags(&self, answer: &str) {
            fs::write(
                self.dir.join("flags.sh"),
                format!("#!/bin/sh\necho {answer}\n"),
            )
            .unwrap();
        }

        fn write_installation(&self, edits: &[(&str, &str)]) -> String {
            let mut inst = fs::read_to_string(self.dir.join("spec-a.ts")).unwrap();
            for (from, to) in edits {
                assert!(inst.contains(from), "{from}");
                inst = inst.replace(from, to);
            }
            fs::write(self.dir.join("installation.ts"), &inst).unwrap();
            inst
        }

        fn install(&self, edits: &[(&str, &str)]) {
            self.write_installation(edits);
            self.telar().arg("update").assert().code(0);
        }

        fn replace_lock_hash(&self, content: &str) {
            let lock_path = self.dir.join("telar.lock");
            let mut doc: Value =
                serde_json::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
            let digest = sha256_bytes_hex(content.as_bytes());
            doc["imports"][0]["sha256"] = serde_json::json!(digest);
            fs::write(
                &lock_path,
                format!("{}\n", serde_json::to_string_pretty(&doc).unwrap()),
            )
            .unwrap();
        }

        fn refusal(&self) -> Value {
            let out = self.telar().arg("check").assert().code(1);
            parse_refusal(&out.get_output().stdout)
        }
    }

    const INST: &str = concat!(
        "import { answer, check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const repoIn = contract(\"repo-in\", { repo: t.string({ nonEmpty: true }) });\n",
        "const repoAt = contract(\"repo-at\", { repo: t.string({ nonEmpty: true }), at: t.string({ nonEmpty: true }) });\n",
        "const params: StandardSchema<{ readonly executable: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => {\n",
        "  const executable = typeof raw === \"object\" && raw !== null ? Reflect.get(raw, \"executable\") : undefined;\n",
        "  return typeof executable === \"string\" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: [\"executable\"], message: \"executable must be a non-empty string\" }] };\n",
        "} } };\n",
        "const flag = defineObserver({ id: \"acme/observe/flag/1\", params,\n",
        "  observe: ({ check, args, params }, powers) => {\n",
        "    const out = powers.process({ executable: params.executable, args: [], stdin: JSON.stringify({ check, args }) });\n",
        "    return { ok: out.stdout.trim() === \"on\", evidence: { refs: [{ kind: \"flag\", id: check }] } };\n",
        "  } });\n",
        "const caught = (id: `${string}/observe/${string}/${number}`, after: () => { ok: boolean }) => defineObserver({ id, params, observe: ({ params }, powers) => {\n",
        "  try { powers.process({ executable: params.executable, args: [], stdin: \"\" }); } catch { return after(); }\n",
        "  return { ok: false };\n",
        "} });\n",
        "const caughtAnswer = caught(\"acme/observe/caught-answer/1\", () => ({ ok: true }));\n",
        "const caughtThrow = caught(\"acme/observe/caught-throw/1\", () => { throw new Error(\"unrelated boom\"); });\n",
        "const healthy = check(\"health.ok\", { input: repoIn, observe: { observer: \"__OBSERVER__\", params: __PARAMS__ } });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"],\n",
        "  steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty), healthy({ repo: data.repo })] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [flag, caughtAnswer, caughtThrow], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { \"__GRANTEE__\": { process: [{ executable: \"__FLAGS__\", args: [] }] } } },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", seating: { roles: { worker: { manual: true } } },\n",
        "  initialCases: [{ kind: \"open\", protocol: \"work\", data: { repo: \"api\" } }] } as never);\n",
    );

    const FLAG: &str = "acme/observe/flag/1";

    const PARAMS: &str = r#"{ executable: "__FLAGS__" }"#;

    #[test]
    fn the_host_observes_a_check_through_the_installations_observer() {
        let w = World::new("js-observer-host", "acme", FLAG, PARAMS);
        w.telar().arg("check").assert().code(0);
        let view = w.host_once();
        assert_eq!(view["waiting"], serde_json::json!([]), "{view}");
        assert!(view["instances"][0].get("checkErrors").is_none(), "{view}");
        w.telar().arg("replay").assert().code(0);
        let conn = Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let payload: String = conn
            .query_row(
                "SELECT payload FROM facts WHERE kind = 'check-observed' LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let payload: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["ok"], true, "{payload}");
        assert_eq!(payload["evidence"]["refs"][0]["id"], "health.ok");
    }

    #[test]
    fn an_observers_process_is_granted_under_its_ids_namespace() {
        let w = World::new("js-observer-grantee", "telar.std", FLAG, PARAMS);
        let view = w.host_once();
        let error = &view["instances"][0]["checkErrors"][0];
        assert_eq!(error["code"], "GRANT_REFUSED", "{view}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("grantee \"acme\""),
            "{view}"
        );
    }

    #[test]
    fn an_observer_that_catches_a_refusal_and_answers_closes_its_check() {
        let w = World::new(
            "js-observer-caught-answer",
            "telar.std",
            "acme/observe/caught-answer/1",
            PARAMS,
        );
        let view = w.host_once();
        assert_eq!(view["waiting"], serde_json::json!([]), "{view}");
        assert!(view["instances"][0].get("checkErrors").is_none(), "{view}");
    }

    #[test]
    fn an_unrelated_error_after_a_refusal_keeps_its_own_code_and_message() {
        let w = World::new(
            "js-observer-caught-throw",
            "telar.std",
            "acme/observe/caught-throw/1",
            PARAMS,
        );
        let view = w.host_once();
        let error = &view["instances"][0]["checkErrors"][0];
        assert_ne!(error["code"], "GRANT_REFUSED", "{view}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("unrelated boom"),
            "{view}"
        );
    }

    const NEEDS_AT: [(&str, &str); 3] = [
        ("input: repoIn", "input: repoAt"),
        (
            "params: { executable:",
            "params: { at: { $check: \"at\" }, executable:",
        ),
        (
            "healthy({ repo: data.repo })",
            "healthy({ repo: data.repo, at: data.repo })",
        ),
    ];

    const REQUIRES_AT: (&str, &str) = (
        "return typeof executable === \"string\"",
        "return typeof raw === \"object\" && raw !== null && typeof Reflect.get(raw, \"at\") === \"string\" && typeof executable === \"string\"",
    );

    fn open_case_under_spec_a(tag: &str) -> World {
        let w = World::new(tag, "acme", FLAG, PARAMS);
        w.flags("off");
        let view = w.host_once();
        assert!(
            view["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("health.ok"),
            "{view}"
        );
        w
    }

    #[test]
    fn an_open_case_is_observed_with_the_declaration_of_its_pinned_spec() {
        let w = open_case_under_spec_a("js-observer-pinned");
        w.install(&NEEDS_AT);
        w.flags("on");
        let view = w.host_once();
        assert_eq!(view["waiting"], serde_json::json!([]), "{view}");
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn check_and_host_refuse_an_observer_that_breaks_an_open_case() {
        let w = open_case_under_spec_a("js-observer-breaks-open-case");
        let mut breaking = NEEDS_AT.to_vec();
        breaking.push(REQUIRES_AT);
        let lock_before = fs::read_to_string(w.dir.join("telar.lock")).unwrap();
        let next_inst = w.write_installation(&breaking);
        let update_out = w.telar().arg("update").assert().code(1);
        let update_refused = parse_refusal(&update_out.get_output().stdout);
        assert_eq!(
            update_refused["code"], "OBSERVER_BREAKS_OPEN_CASE",
            "{update_refused}"
        );
        assert_eq!(
            fs::read_to_string(w.dir.join("telar.lock")).unwrap(),
            lock_before
        );

        w.replace_lock_hash(&next_inst);
        let refused = w.refusal();
        assert_eq!(refused["code"], "OBSERVER_BREAKS_OPEN_CASE", "{refused}");
        let message = refused["message"].as_str().unwrap();
        assert!(
            message.starts_with("case c-000001 check health.ok under spec "),
            "{message}"
        );
        assert!(message.contains("executable must be"), "{message}");
        assert!(
            refused["fix"]
                .as_str()
                .unwrap()
                .contains("until case c-000001 ends"),
            "{refused}"
        );
        let host = w.telar().args(["host", "--once"]).assert().code(1);
        let stdout = String::from_utf8_lossy(&host.get_output().stdout).into_owned();
        assert!(stdout.contains("OBSERVER_BREAKS_OPEN_CASE"), "{stdout}");

        w.install(&[]);
        w.flags("on");
        w.host_once();
        fs::write(w.dir.join("empty.json"), "{}").unwrap();
        w.telar()
            .args(["answer", "c-000001", "empty.json"])
            .assert()
            .code(0);
        w.host_once();
        w.install(&breaking);
        w.telar().arg("check").assert().code(0);
    }

    const REFUSES_AT_API: (&str, &str) = (
        "return typeof executable === \"string\"",
        "return typeof raw === \"object\" && raw !== null && Reflect.get(raw, \"at\") !== \"api\" && typeof executable === \"string\"",
    );

    #[test]
    fn an_observer_only_break_is_refused_by_check_and_recorded_by_the_host() {
        let w = World::new("js-observer-schema-only", "acme", FLAG, PARAMS);
        fs::write(
            w.dir.join("telar.config.ts"),
            CONFIG.replace(
                "data: { repo: \"api\" } }",
                "data: { repo: \"api\" } }, { kind: \"open\", protocol: \"work\", data: { repo: \"web\" } }",
            ),
        )
        .unwrap();
        w.install(&NEEDS_AT);
        w.flags("off");
        assert_eq!(w.host_once()["waiting"].as_array().unwrap().len(), 2);
        let mut breaking = NEEDS_AT.to_vec();
        breaking.push(REFUSES_AT_API);
        w.install(&breaking);
        let refused = w.refusal();
        assert_eq!(refused["code"], "OBSERVER_BREAKS_OPEN_CASE", "{refused}");
        let message = refused["message"].as_str().unwrap();
        assert!(
            message.starts_with("case c-000001 check health.ok under spec "),
            "{message}"
        );

        w.flags("on");
        let view = w.host_once();
        let errors = view["instances"][0]["checkErrors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{view}");
        assert_eq!(errors[0]["args"]["at"], "api", "{view}");
        assert_eq!(errors[0]["code"], "INVALID_OBSERVER_PARAMS", "{view}");
    }

    #[test]
    fn an_observer_that_refuses_the_moved_check_keeps_the_case_pinned_with_its_reason() {
        let w = open_case_under_spec_a("js-observer-move-refused");
        let mut refusing = NEEDS_AT.to_vec();
        refusing.push(REFUSES_AT_API);
        w.install(&refusing);
        let check = w.telar().arg("check").assert().code(0);
        let check = String::from_utf8_lossy(&check.get_output().stdout).into_owned();
        let line = check.lines().find(|l| l.starts_with("PINNED c-000001 "));
        let line = line.unwrap_or_default();
        assert!(line.contains("observer refuses check health.ok"), "{check}");
        assert!(!check.contains("MOVE c-000001 "), "{check}");
        let view = w.host_once();
        assert_eq!(view["waiting"].as_array().unwrap().len(), 1, "{view}");
        assert_eq!(
            view["instances"][0]["pinned"][0]["case"], "c-000001",
            "{view}"
        );
        let status = w.telar().arg("status").assert().code(0);
        let status = String::from_utf8_lossy(&status.get_output().stdout).into_owned();
        assert!(
            status.lines().any(|l| l.contains("pinned")
                && l.contains("c-000001")
                && l.contains("observer refuses check health.ok")),
            "{status}"
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn check_refuses_an_undeclared_observer_and_bad_params() {
        let unknown = World::new(
            "js-observer-unknown",
            "acme",
            "acme/observe/flags/1",
            PARAMS,
        );
        let refused = unknown.refusal();
        assert_eq!(refused["code"], "UNKNOWN_OBSERVER", "{refused}");
        assert_eq!(
            refused["message"],
            "checks.health.ok.observe.observer: no observer acme/observe/flags/1"
        );
        assert!(
            refused["fix"]
                .as_str()
                .unwrap()
                .contains("acme/observe/flag/1")
        );

        let bad = World::new(
            "js-observer-bad-params",
            "acme",
            FLAG,
            r#"{ executable: "" }"#,
        );
        let refused = bad.refusal();
        assert_eq!(refused["code"], "INVALID_OBSERVER_PARAMS", "{refused}");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .starts_with("checks.health.ok.observe.params.executable:")
        );
    }
}
