#[cfg(test)]
mod tests {
    use crate::support::{parse_refusal, shared_cache_dir, telar_cmd};
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::path::PathBuf;
    use telar_cli::cli::{HostSession, WatchEnv};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch};

    const INSTALLATION: &str = r#"import { answer, contract, defineClass, defineInstallation, installation, protocol, role, step, fields } from "telar/spec";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const work = protocol("work", { data: fields({}), states: ["open", "done"], start: "open", final: ["done"], steps: [step("go", { from: "open", to: "done", needs: [answer(w, contract("e", {}))] })] });
export const acme = defineInstallation({ name: "acme", capabilities: ["files"],
  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],
    roster: { seating: {}, caps: {}, grants: {
      guild: { roots: [{ root: "cache" }, { root: "ro" }], files: [{ root: "cache" }, { root: "ro", mode: "read" }] },
      other: { roots: [{ root: "cache" }], files: [{ root: "cache" }] },
      bare: { roots: [{ root: "cache" }] },
    } } }),
});
export const { declare, call } = acme;
"#;

    const SHARED: &str =
        r#"{ grantee: "guild", root: "cache", path: "telar/cargo-target", owner: "shared" }"#;
    const SEAT: &str = r#"{ grantee: "guild", root: "cache", path: "telar/cargo-target-{seat}", owner: "ended-seat" }"#;

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            let xdg = [root.join("c"), root.join("d"), root.join("s")];
            fs::create_dir_all(&dir).unwrap();
            let w = Self {
                _root: root,
                dir,
                xdg,
            };
            fs::write(w.dir.join("installation.ts"), INSTALLATION).unwrap();
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            w
        }

        fn configure(&self, extra: &str) {
            let cfg = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", seating: {{ roles: {{ worker: {{ manual: true }} }} }}{extra} }});\n"
            );
            fs::write(self.dir.join("telar.config.ts"), cfg).unwrap();
        }

        fn telar(&self) -> Command {
            let mut c = telar_cmd();
            c.current_dir(&self.dir)
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            c
        }

        fn refusal(&self, args: &[&str]) -> Value {
            let out = self.telar().args(args).output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            parse_refusal(&out.stdout)
        }

        fn budget(&self) -> Value {
            let meta = fs::read_to_string(self.xdg[0].join("telar/acme/host.json")).unwrap();
            serde_json::from_str::<Value>(&meta).unwrap()["diskBudgetBytes"].clone()
        }
    }

    #[test]
    fn omitted_or_empty_declarations_keep_check_and_host_working() {
        let w = World::new("disposable-empty");
        for extra in [
            "",
            ", disposableCaches: []",
            ", disposableCaches: undefined",
        ] {
            w.configure(extra);
            w.telar().arg("check").assert().code(0);
            w.telar().args(["host", "--once"]).assert().code(0);
        }
    }

    #[test]
    fn valid_declarations_are_refused_as_inactive_by_check_and_host() {
        let w = World::new("disposable-inactive");
        w.configure(&format!(
            ", diskBudgetBytes: 53687091200, disposableCaches: [{SHARED}, {SEAT}]"
        ));
        for args in [&["check"][..], &["host", "--once"][..]] {
            let refusal = w.refusal(args);
            assert_eq!(refusal["code"], "DISPOSABLE_CACHES_INACTIVE", "{args:?}");
            assert!(
                refusal["message"]
                    .as_str()
                    .unwrap()
                    .contains("2 valid cache(s)"),
                "{refusal}"
            );
        }
        assert!(!w.xdg[2].join("telar/acme/roots/cache").exists());
    }

    #[test]
    fn invalid_declarations_are_refused_with_the_entry_index() {
        let w = World::new("disposable-invalid");
        let cases = [
            (
                r#"{ grantee: "guild", root: "cache", path: "../x", owner: "shared" }"#,
                "[1].path",
            ),
            (
                r#"{ grantee: "guild", root: "cache", path: "a/*", owner: "shared" }"#,
                "[1].path",
            ),
            (
                r#"{ grantee: "bare", root: "cache", path: "a", owner: "shared" }"#,
                "[1].root",
            ),
            (
                r#"{ grantee: "guild", root: "ro", path: "a", owner: "shared" }"#,
                "[1].root",
            ),
            (
                r#"{ grantee: "other", root: "cache", path: "telar", owner: "shared" }"#,
                "[1] overlaps",
            ),
            (
                r#"{ grantee: "guild", root: "cache", path: "t-{seat}{seat}", owner: "ended-seat" }"#,
                "[1].path",
            ),
            (
                r#"{ grantee: "guild", root: "cache", path: "t-{seat}", owner: "shared" }"#,
                "[1].path",
            ),
            (
                r#"{ grantee: "guild", root: "cache", path: "telar/{seat}-x-s-000002", owner: "ended-seat" }, { grantee: "other", root: "cache", path: "telar/s-000001-x-{seat}/child", owner: "ended-seat" }"#,
                "[2] overlaps",
            ),
        ];
        for (second, needle) in cases {
            w.configure(&format!(
                ", disposableCaches: [{SHARED}, {second}] as never"
            ));
            let refusal = w.refusal(&["check"]);
            assert_eq!(refusal["code"], "INVALID_CONFIG", "{second}: {refusal}");
            let message = refusal["message"].as_str().unwrap();
            assert!(
                message.contains(&format!("disposableCaches{needle}")),
                "{second}: {message}"
            );
        }
    }

    #[test]
    fn malformed_literals_fail_the_config_type_check_first() {
        let w = World::new("disposable-types");
        let cases = [
            (
                r#"{ grantee: "guild", root: "cache", path: "a", owner: "unknown" }"#,
                r#""ended-seat" | "shared""#,
            ),
            (r#"{ grantee: "guild", root: "cache", path: "a" }"#, "owner"),
            (
                r#"{ grantee: "guild", root: "cache", path: "a", owner: "shared", maxBytes: 1 }"#,
                "maxBytes",
            ),
        ];
        for (entry, field) in cases {
            w.configure(&format!(", disposableCaches: [{entry}]"));
            let refusal = w.refusal(&["check"]);
            assert_eq!(refusal["code"], "CHECK_FAILED", "{entry}: {refusal}");
            let message = refusal["message"].as_str().unwrap();
            assert!(
                message.contains("CONFIG_TYPES") && message.contains(field),
                "{entry}: {message}"
            );
        }
    }

    #[test]
    fn a_reload_that_declares_caches_keeps_the_running_configuration() {
        let w = World::new("disposable-reload");
        w.configure(", diskBudgetBytes: 1000000");
        let mut session = HostSession::open(WatchEnv {
            cwd: w.dir.clone(),
            xdg_config: w.xdg[0].clone(),
            xdg_data: w.xdg[1].clone(),
            xdg_state: w.xdg[2].clone(),
            seat: None,
        })
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut err = Vec::new();
        session.run_pass_with_clock(&clock, &mut err).unwrap();
        assert_eq!(w.budget(), 1_000_000);

        w.configure(&format!(
            ", diskBudgetBytes: 2000000, disposableCaches: [{SHARED}]"
        ));
        let refused = session.run_pass_with_clock(&clock, &mut err).unwrap_err();
        assert!(refused.contains("DISPOSABLE_CACHES_INACTIVE"), "{refused}");
        assert_eq!(w.budget(), 1_000_000);

        w.configure(", diskBudgetBytes: 2000000, disposableCaches: []");
        session.run_pass_with_clock(&clock, &mut err).unwrap();
        assert_eq!(w.budget(), 2_000_000);
        session.close(&mut err).unwrap();
    }
}
