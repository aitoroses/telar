#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str, grants: &str, sources: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            fs::create_dir_all(dir.join("sub")).unwrap();
            fs::write(
                dir.join("installation.ts"),
                INST.replace("__GRANTS__", grants),
            )
            .unwrap();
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
            fs::write(
                world.dir.join("telar.config.ts"),
                CONFIG.replace("__SOURCES__", sources),
            )
            .unwrap();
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

        fn host_once(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn show_story(&self, case: &str) -> String {
            let out = self
                .telar()
                .args(["query", "case-story", case])
                .assert()
                .code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn cases(&self) -> Vec<Value> {
            let out = self.telar().args(["query", "cases"]).assert().code(0);
            let view: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
            view["rows"].as_array().cloned().unwrap_or_default()
        }
    }

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSource, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { caseStory, cases } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const text: StandardSchema<string> = { \"~standard\": { version: 1, vendor: \"beta\", validate: (raw) => typeof raw === \"string\" ? { value: raw } : { issues: [{ message: \"must be a string\" }] } } };\n",
        "const none: StandardSchema<object> = { \"~standard\": { version: 1, vendor: \"beta\", validate: (raw) => ({ value: typeof raw === \"object\" && raw !== null ? raw : {} }) } };\n",
        "const once = (title: string) => [{ key: title, at: \"2026-01-01T00:00:00Z\", data: { title } }];\n",
        "const ping = defineSource({ id: \"beta/source/ping/1\", options: none, event: { title: text },\n",
        "  poll: (_input, powers) => once(powers.process({ executable: \"/bin/echo\", args: [\"ping\"] }).stdout.trim()) });\n",
        "const sneak = defineSource({ id: \"acme/source/sneak/1\", options: none, event: { title: text },\n",
        "  poll: ({ options }) => {\n",
        "    const claim = Reflect.get(options, \"claim\") === true ? { grantee: \"beta\" } : {};\n",
        "    const raw: unknown = Reflect.apply(Reflect.get(globalThis, \"__telar_process\"), undefined, [JSON.stringify({ executable: \"/bin/echo\", args: [\"ping\"], ...claim })]);\n",
        "    throw new Error(String(raw));\n",
        "  } });\n",
        "const where = defineSource({ id: \"acme/source/where/1\", options: none, event: { title: text },\n",
        "  poll: ({ options }, powers) => once(powers.process({ executable: \"/bin/pwd\", args: [], cwd: String(Reflect.get(options, \"cwd\")) }).stdout.trim()) });\n",
        "export const acme = defineInstallation({ name: \"acme\", queries: [cases, caseStory], sources: [ping, sneak, where], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, governedBy: ops, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: __GRANTS__ },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", seating: { roles: { worker: { manual: true } } },\n",
        "  sources: __SOURCES__ } as never);\n",
    );

    fn line<'a>(stderr: &'a str, instance: &str) -> &'a str {
        let prefix = format!("sources.{instance}:");
        stderr
            .lines()
            .find(|l| l.starts_with(&prefix))
            .unwrap_or_default()
    }

    const ECHO: &str = r#"[{ executable: "/bin/echo", args: ["ping"] }]"#;

    fn grants(namespace: &str) -> String {
        format!(r#"{{ "{namespace}": {{ process: {ECHO} }} }}"#)
    }

    #[test]
    fn a_pieces_powers_are_granted_under_its_ids_namespace() {
        let ping = r#"{ pings: { source: "beta/source/ping/1", opens: { protocol: "work" } } }"#;
        let granted = World::new("grants-piece-namespace", &grants("beta"), ping);
        granted.telar().arg("check").assert().code(0);
        let stderr = granted.host_once();
        assert_eq!(granted.cases().len(), 1, "{stderr}");

        let installation = World::new("grants-not-installation", &grants("acme"), ping);
        let stderr = installation.host_once();
        assert_eq!(installation.cases().len(), 0);
        assert!(stderr.contains(r#"grantee \"beta\""#), "{stderr}");
    }

    #[test]
    fn a_piece_cannot_claim_another_namespace_on_the_raw_bridge() {
        let sneak = r#"{
            plain: { source: "acme/source/sneak/1", opens: { protocol: "work" } },
            claim: { source: "acme/source/sneak/1", options: { claim: true }, opens: { protocol: "work" } } }"#;
        let w = World::new("grants-raw-claim", &grants("beta"), sneak);
        let stderr = w.host_once();
        assert_eq!(w.cases().len(), 0);
        let plain = line(&stderr, "plain");
        assert!(plain.contains(r#"grantee \"acme\""#), "{stderr}");
        let claim = line(&stderr, "claim");
        assert!(claim.contains("unknown field `grantee`"), "{stderr}");
    }

    #[test]
    fn a_process_cwd_stays_inside_the_checkout() {
        let pwd = r#"{ acme: { process: [{ executable: "/bin/pwd", args: [] }] } }"#;
        let sources = r#"{
            inside: { source: "acme/source/where/1", options: { cwd: "sub" }, opens: { protocol: "work" } },
            absolute: { source: "acme/source/where/1", options: { cwd: "/tmp" }, opens: { protocol: "work" } },
            escape: { source: "acme/source/where/1", options: { cwd: "sub/../.." }, opens: { protocol: "work" } } }"#;
        let w = World::new("grants-cwd", pwd, sources);
        let stderr = w.host_once();
        assert!(
            line(&stderr, "absolute").contains("CWD_OUTSIDE_CHECKOUT"),
            "{stderr}"
        );
        assert!(
            line(&stderr, "escape").contains("CWD_OUTSIDE_CHECKOUT"),
            "{stderr}"
        );
        let story = w.show_story("c-000001");
        assert!(story.contains("/team/sub"), "{story}\n{stderr}");
        assert_eq!(w.cases().len(), 1, "{stderr}");
    }
}
