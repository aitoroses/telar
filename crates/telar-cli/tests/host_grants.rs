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
        fn new(tag: &str, grantee: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            fs::write(
                dir.join("installation.ts"),
                INST.replace("__GRANTEE__", grantee),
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
                .env("XDG_STATE_HOME", &self.xdg[2]);
            c
        }

        fn host_once(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn case_count(&self) -> Option<usize> {
            let out = self.telar().args(["show", "cases"]).assert().code(0);
            let view: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
            view["rows"].as_array().map(Vec::len)
        }
    }

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSource, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const text: StandardSchema<string> = { \"~standard\": { version: 1, vendor: \"beta\", validate: (raw) => typeof raw === \"string\" ? { value: raw } : { issues: [{ message: \"must be a string\" }] } } };\n",
        "const none: StandardSchema<object> = { \"~standard\": { version: 1, vendor: \"beta\", validate: (raw) => ({ value: typeof raw === \"object\" && raw !== null ? raw : {} }) } };\n",
        "const ping = defineSource({ id: \"beta/source/ping/1\", options: none, event: { title: text },\n",
        "  poll: (_input, powers) => {\n",
        "    const title = powers.process({ executable: \"/bin/echo\", args: [\"ping\"] }).stdout.trim();\n",
        "    return [{ key: title, at: \"2026-01-01T00:00:00Z\", data: { title } }];\n",
        "  } });\n",
        "export const acme = defineInstallation({ name: \"acme\", sources: [ping], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, governedBy: ops, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { \"__GRANTEE__\": { process: [{ executable: \"/bin/echo\", args: [\"ping\"] }] } } },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", seating: { roles: { worker: { manual: true } } },\n",
        "  sources: { pings: { source: \"beta/source/ping/1\", opens: { protocol: \"work\" } } } } as never);\n",
    );

    #[test]
    fn a_pieces_powers_are_granted_under_its_ids_namespace() {
        let granted = World::new("grants-piece-namespace", "beta");
        granted.telar().arg("check").assert().code(0);
        let stderr = granted.host_once();
        assert_eq!(granted.case_count(), Some(1), "{stderr}");

        let installation = World::new("grants-not-installation", "acme");
        let stderr = installation.host_once();
        assert_eq!(installation.case_count(), Some(0));
        assert!(stderr.contains("GRANT_REFUSED"), "{stderr}");
    }
}
