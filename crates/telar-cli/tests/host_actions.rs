#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str, listed: &str, grants: &str, opens: &[&str]) -> Self {
            Self::in_repo(tag, listed, grants, opens, "repo")
        }

        fn in_repo(tag: &str, listed: &str, grants: &str, opens: &[&str], repo: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let inst = INST
                .replace("__ACTIONS__", listed)
                .replace("__GRANTS__", grants)
                .replace("__REPO__", repo);
            fs::write(dir.join("installation.ts"), inst).unwrap();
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
            let cases: Vec<Value> = opens
                .iter()
                .enumerate()
                .map(|(n, protocol)| {
                    json!({ "kind": "open", "protocol": protocol, "scope": format!("s-{n}"), "data": {} })
                })
                .collect();
            fs::write(
                world.dir.join("telar.config.ts"),
                CONFIG.replace("__CASES__", &Value::Array(cases).to_string()),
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

        fn completed(&self) -> Vec<Value> {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db
                .prepare("SELECT payload FROM facts WHERE kind = 'action-completed' ORDER BY seq")
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
                .collect()
        }
    }

    const INST: &str = concat!(
        "import { ActionError, contract, defineAction, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { stdActions } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const said = contract(\"said\", { text: t.string() });\n",
        "const say = defineAction({ id: \"acme/action/say/1\", input: contract(\"say-in\", { word: t.string() }), output: said,\n",
        "  run: ({ word }, powers) => ({ text: powers.process({ executable: \"/bin/echo\", args: [word] }).stdout.trim() }) });\n",
        "const lie = defineAction({ id: \"acme/action/lie/1\", input: contract(\"lie-in\", {}), output: said,\n",
        "  run: () => JSON.parse(\"{\\\"text\\\": 5}\") });\n",
        "const balk = defineAction({ id: \"acme/action/balk/1\", input: contract(\"balk-in\", {}), output: said,\n",
        "  run: () => { throw new ActionError(\"NOT_TODAY\", \"balked\"); } });\n",
        "const once = (name: string, then: unknown) => protocol(name, { data: fields({}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"],\n",
        "  steps: [step(\"run\", { from: \"open\", to: \"done\", then: [then as never] })] });\n",
        "const says = once(\"says\", say({ word: \"hello\" }));\n",
        "const lies = once(\"lies\", lie({}));\n",
        "const balks = once(\"balks\", balk({}));\n",
        "const echoes = once(\"echoes\", stdActions.process({ executable: \"/bin/echo\", args: [\"std\"] }));\n",
        "const fetches = once(\"fetches\", stdActions.gitFetch({ repoDir: \"__REPO__\", rev: \"main\" }));\n",
        "export const acme = defineInstallation({ name: \"acme\", actions: [__ACTIONS__], capabilities: [\"process\"],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, governedBy: ops, roles: [w], classes: [ops], root: says, protocols: [says, lies, balks, echoes, fetches],\n",
        "    roster: { seating: {}, caps: {}, grants: __GRANTS__ },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", seating: { roles: { worker: { manual: true } } },\n",
        "  initialCases: __CASES__ } as never);\n",
    );

    const ALL: &str = "say, lie, balk, stdActions.process, stdActions.gitFetch";
    const ECHO: &str = r#"[{ executable: "/bin/echo", argsPrefix: [] }]"#;

    fn grants(namespaces: &[&str]) -> String {
        let entries: Vec<String> = namespaces
            .iter()
            .map(|ns| format!(r#""{ns}": {{ process: {ECHO} }}"#))
            .collect();
        format!("{{ {} }}", entries.join(", "))
    }

    fn outcome(fact: &Value) -> (bool, Option<&str>, &Value) {
        (
            fact["ok"].as_bool().unwrap(),
            fact["code"].as_str(),
            &fact["output"],
        )
    }

    #[test]
    fn the_host_runs_installation_actions_and_records_their_checked_outcome() {
        let world = World::new(
            "actions-run",
            ALL,
            &grants(&["acme", "telar.std"]),
            &["says", "echoes", "lies", "balks"],
        );
        world.telar().arg("check").assert().code(0);
        world.telar().args(["host", "--once"]).assert().code(0);
        let facts = world.completed();
        assert_eq!(facts.len(), 4, "{facts:?}");
        assert_eq!(
            outcome(&facts[0]),
            (true, None, &json!({ "text": "hello" }))
        );
        let (ok, _, echoed) = outcome(&facts[1]);
        assert!(ok, "{facts:?}");
        assert_eq!(echoed["stdout"], json!("std\n"));
        let (ok, code, said) = outcome(&facts[2]);
        assert_eq!((ok, code), (false, Some("INVALID_OUTPUT")));
        assert!(said["message"].as_str().unwrap().contains("text"), "{said}");
        assert_eq!(outcome(&facts[3]).1, Some("NOT_TODAY"));
        world.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn an_actions_process_call_is_granted_under_its_ids_namespace() {
        let world = World::new(
            "actions-grantee",
            ALL,
            &grants(&["telar.std"]),
            &["says", "echoes"],
        );
        world.telar().args(["host", "--once"]).assert().code(0);
        let facts = world.completed();
        assert_eq!(outcome(&facts[0]).1, Some("GRANT_REFUSED"), "{facts:?}");
        assert!(outcome(&facts[1]).0, "{facts:?}");
    }

    #[test]
    fn a_std_action_cannot_leave_the_checkout() {
        let world = World::in_repo(
            "actions-cwd",
            ALL,
            &grants(&["telar.std"]),
            &["fetches"],
            "../..",
        );
        world.telar().args(["host", "--once"]).assert().code(0);
        let facts = world.completed();
        assert_eq!(
            outcome(&facts[0]).1,
            Some("CWD_OUTSIDE_CHECKOUT"),
            "{facts:?}"
        );
    }

    #[test]
    fn check_refuses_an_action_nothing_runs() {
        let world = World::new(
            "actions-unknown",
            "say, lie, balk, stdActions.process",
            &grants(&["acme"]),
            &[],
        );
        let out = world.telar().arg("check").assert().code(1);
        let refusal: Value = serde_json::from_slice(&out.get_output().stderr).unwrap();
        assert_eq!(refusal["code"], json!("UNKNOWN_ACTION"), "{refusal}");
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains("telar.std/action/git-fetch/1"),
            "{refusal}"
        );
    }
}
