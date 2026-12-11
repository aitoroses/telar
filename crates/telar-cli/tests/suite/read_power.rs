#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        log: PathBuf,
    }

    impl World {
        fn new(tag: &str, grants: &str) -> Self {
            Self::from_sources(tag, &INST.replace("GRANTS", grants), CONFIG)
        }

        fn from_sources(tag: &str, inst: &str, config: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let log = root.join("runner.log");
            let w = Self {
                _root: root,
                dir,
                bin,
                xdg,
                log,
            };
            let empty = root_file(&w.dir, "empty.json", "{}\n");
            let commit = format!(
                "cd '{}' && XDG_CONFIG_HOME='{}' XDG_DATA_HOME='{}' XDG_STATE_HOME='{}' TELAR_SEAT=\"acme/$2\" '{}' answer \"$3\" '{}' >/dev/null",
                w.dir.display(),
                w.xdg[0].display(),
                w.xdg[1].display(),
                w.xdg[2].display(),
                assert_cmd::cargo::cargo_bin!("telar").display(),
                empty.display()
            );
            let agent = format!(
                "#!/bin/sh\nset -eu\ncase \"$1\" in\n  wake) cat >/dev/null; printf '%s\\n' \"$2\" >> '{}'; printf '{{\"ref\":\"th-%s\",\"state\":\"working\"}}\\n' \"$3\" ;;\n  poll) printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n  end) printf '%s\\n' \"$2\" >> '{}'; printf '{{}}\\n' ;;\n  commit) {commit}; printf '{{}}\\n' ;;\nesac\n",
                w.log.display(),
                w.log.display()
            );
            let exec = w.bin.join("fake-agent");
            fs::write(&exec, agent).unwrap();
            let mut perms = fs::metadata(&exec).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&exec, perms).unwrap();
            fs::write(w.dir.join("installation.ts"), inst).unwrap();
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            fs::write(w.dir.join("telar.config.ts"), config).unwrap();
            w
        }

        fn seat_show(&self, seat: &str) -> Value {
            let mut cmd = self.telar();
            let out = cmd
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["show", "--json", "--full"]);
            serde_json::from_slice(&out.assert().code(0).get_output().stdout).unwrap()
        }

        fn status(&self) -> Value {
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn telar(&self) -> Command {
            let mut c = assert_cmd::cargo::cargo_bin_cmd!("telar");
            c.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env("XDG_CACHE_HOME", self.xdg[2].with_file_name("xdg-cache"));
            c
        }

        fn reads(&self) -> Vec<Value> {
            let text = fs::read_to_string(&self.log).unwrap_or_default();
            text.lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }
    }

    fn root_file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, defineView, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"lineage\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {}))] })] });\n",
        "const none: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const row: StandardSchema<unknown> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (value) => ({ value }) } };\n",
        "const modelCases = defineView({ name: \"model-cases\", summary: \"Model cases\", sql: \"SELECT id FROM cases ORDER BY id\", row, columns: { id: \"case\" }, show: [\"id\"] });\n",
        "const factCases = defineView({ name: \"fact-cases\", summary: \"Fact cases\", sql: \"SELECT DISTINCT case_id AS id FROM facts WHERE case_id IS NOT NULL ORDER BY id\", row, columns: { id: \"case\" }, show: [\"id\"] });\n",
        "const held = defineView({ name: \"held\", summary: \"Held facts\", sql: \"SELECT (SELECT state FROM cases WHERE id = c.case_id) AS state, count(*) AS facts FROM facts c WHERE c.case_id IS NOT NULL\", row, columns: { state: \"id\", facts: \"count\" }, show: [\"state\", \"facts\"] });\n",
        "const reader = defineRunner({ id: \"acme/runner/reader/1\", options: none,\n",
        "  wake({ seat }, p) {\n",
        "    const own = seat.binding.kind === \"case\" ? seat.binding.case_id : \"\";\n",
        "    const other = own === \"c-000001\" ? \"c-000002\" : \"c-000001\";\n",
        "    const before = p.read.query(held, {});\n",
        "    p.process({ executable: \"fake-agent\", args: [\"commit\", seat.seat, own] });\n",
        "    const after = p.read.query(held, {});\n",
        "    const seen = { seat: seat.seat, own: p.read.case(own)?.state ?? null, other: p.read.case(other) ?? null, lineage: p.read.lineage(own).map((c) => c.id), seats: p.read.seats({ eligibleFor: own, role: \"worker\" }).map((s) => s.id), model: p.read.query(modelCases, {}), facts: p.read.query(factCases, {}), held: { before, after } };\n",
        "    const out = p.process({ executable: \"fake-agent\", args: [\"wake\", JSON.stringify(seen), seat.seat] });\n",
        "    return JSON.parse(out.stdout);\n  },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end() {},\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\", \"read\"], runners: [reader],\n",
        "  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }]GRANTS } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    const CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"A\" } }, { kind: \"open\", protocol: \"work\", data: { title: \"B\" } }],\n",
        "  seating: { runner: \"acme/runner/reader/1\", roles: { worker: { binding: \"case\" } } } } as never);\n",
    );

    #[test]
    fn a_runner_reads_its_seats_view_and_a_case_out_of_view_reads_as_absent() {
        let w = World::new("read-power-runner", ", read: true");
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        let first = w
            .reads()
            .into_iter()
            .find(|r| r["seat"] == "s-000001")
            .unwrap();
        let held = serde_json::json!([{"state": "open", "facts": 2}]);
        assert_eq!(
            first,
            serde_json::json!({"seat": "s-000001", "own": "open", "other": null, "lineage": ["c-000001"], "seats": ["s-000001"], "model": [{"id": "c-000001"}], "facts": [{"id": "c-000001"}], "held": {"before": held, "after": held}})
        );
        let committed = w.seat_show("s-000001");
        assert_eq!(committed["cases"][0]["phase"], "closed");
    }

    #[test]
    fn a_runner_without_the_read_grant_is_refused_with_its_fix() {
        let w = World::new("read-power-ungranted", "");
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
        let line = stderr
            .lines()
            .find_map(|l| {
                l.strip_prefix("seat ")?
                    .split_once(": ")
                    .map(|(_, rest)| rest)
            })
            .unwrap_or_else(|| panic!("no seat failure in {stderr}"));
        let refusal: Value = serde_json::from_str(line).unwrap();
        assert_eq!(refusal["code"], "GRANT_REFUSED");
        assert!(
            refusal["fix"].as_str().unwrap().contains(".read to true"),
            "{refusal}"
        );
        assert_eq!(w.reads(), Vec::<Value>::new());
    }

    const END_VIEW_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"blind\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {}))] })] });\n",
        "const none: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const reader = defineRunner({ id: \"acme/runner/reader/1\", options: none,\n",
        "  wake({ seat }, p) {\n",
        "    const own = seat.binding.kind === \"case\" ? seat.binding.case_id : \"\";\n",
        "    p.process({ executable: \"fake-agent\", args: [\"commit\", seat.seat, own] });\n",
        "    const out = p.process({ executable: \"fake-agent\", args: [\"wake\", JSON.stringify({ phase: \"wake\", seat: seat.seat }), seat.seat] });\n",
        "    return JSON.parse(out.stdout);\n  },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end({ seat }, p) {\n",
        "    const own = seat.binding.kind === \"case\" ? seat.binding.case_id : \"\";\n",
        "    const found = p.read.case(own);\n",
        "    p.process({ executable: \"fake-agent\", args: [\"end\", JSON.stringify({ phase: \"end\", seat: seat.seat, id: found?.id ?? null, title: found?.data[\"title\"] ?? null, casePhase: found?.phase ?? null })] });\n",
        "  },\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\", \"read\"], runners: [reader],\n",
        "  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }], read: true } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    const ONE_CASE_CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"Alpha\" } }],\n",
        "  seating: { runner: \"acme/runner/reader/1\", roles: { worker: { binding: \"case\" } } } } as never);\n",
    );

    #[test]
    fn a_case_bound_seats_runner_end_reads_its_case_and_closes_the_seat() {
        let w = World::from_sources("read-power-end-view", END_VIEW_INST, ONE_CASE_CONFIG);
        w.telar().arg("check").assert().code(0);
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stderr.is_empty(), "unexpected host stderr: {stderr}");
        let end_entry = w
            .reads()
            .into_iter()
            .find(|r| r["phase"] == "end" && r["seat"] == "s-000001")
            .unwrap_or_else(|| panic!("missing end entry in {:?}", w.reads()));
        assert_eq!(
            end_entry,
            serde_json::json!({"phase": "end", "seat": "s-000001", "id": "c-000001", "title": "Alpha", "casePhase": "closed"})
        );
        assert_eq!(w.seat_show("s-000001")["seat"]["phase"], "closed");
        w.telar().arg("replay").assert().code(0);
    }

    const RULES_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"blind\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {}))] })] });\n",
        "const none: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const reader = defineRunner({ id: \"acme/runner/reader/1\", options: none,\n",
        "  wake({ seat }, p) {\n",
        "    const own = seat.binding.kind === \"case\" ? seat.binding.case_id : \"\";\n",
        "    p.process({ executable: \"fake-agent\", args: [\"commit\", seat.seat, own] });\n",
        "    const out = p.process({ executable: \"fake-agent\", args: [\"wake\", JSON.stringify({ phase: \"wake\", seat: seat.seat, rules: p.read.rules() }), seat.seat] });\n",
        "    return JSON.parse(out.stdout);\n  },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end({ seat }, p) {\n",
        "    p.process({ executable: \"fake-agent\", args: [\"end\", JSON.stringify({ phase: \"end\", seat: seat.seat, rules: p.read.rules() })] });\n",
        "  },\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\", \"read\"], runners: [reader],\n",
        "  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    rules: { projects: { demo: { repos: [{ id: \"app\", defaultBranch: \"main\" }] } } },\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }], read: true } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    #[test]
    fn a_runner_reads_adopted_rules_in_wake_and_end_and_replay_agrees() {
        let w = World::from_sources("read-power-rules", RULES_INST, ONE_CASE_CONFIG);
        w.telar().arg("check").assert().code(0);
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stderr.is_empty(), "unexpected host stderr: {stderr}");
        let expected = serde_json::json!({"projects": {"demo": {"repos": [{"id": "app", "defaultBranch": "main"}]}}});
        assert_eq!(
            w.reads(),
            vec![
                serde_json::json!({"phase": "wake", "seat": "s-000001", "rules": expected}),
                serde_json::json!({"phase": "end", "seat": "s-000001", "rules": expected}),
            ]
        );
        w.telar().arg("replay").assert().code(0);
    }

    const OBSERVER_RULES_INST: &str = concat!(
        "import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const none: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const rulesObs = defineObserver({ id: \"acme/observe/rules-ok/1\", params: none,\n",
        "  observe: (_input, powers) => {\n",
        "    const rules = powers.read.rules() as { readonly branch?: string };\n",
        "    return { ok: rules.branch === \"main\" };\n",
        "  } });\n",
        "const ready = check(\"acme.rules-ok\", { input: contract(\"empty\", {}), observe: { observer: rulesObs.id, params: {} } });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [ready({})] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"read\"], observers: [rulesObs],\n",
        "  spec: ({ name }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work], checks: [ready],\n",
        "    rules: { branch: \"main\" },\n",
        "    roster: { seating: {}, bindings: { worker: { by: \"all\" } }, caps: {}, grants: { acme: { read: true } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    const OBSERVER_CONFIG: &str = concat!(
        "import { acme as installation } from \"./installation.ts\";\n",
        "export default installation.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"Obs\" } }],\n",
        "  seating: { roles: { worker: { manual: true } } } } as never);\n",
    );

    #[test]
    fn an_observer_reads_adopted_rules_without_a_seat_view() {
        let w = World::from_sources(
            "read-power-observer-rules",
            OBSERVER_RULES_INST,
            OBSERVER_CONFIG,
        );
        w.telar().arg("check").assert().code(0);
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr);
        assert!(stderr.is_empty(), "unexpected host stderr: {stderr}");
        assert_eq!(w.status()["waiting"], serde_json::json!([]));
        assert_eq!(w.status()["stuck"], serde_json::json!([]));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn read_rules_returns_adopted_rules_from_the_trail_not_unadopted_config() {
        let inst_v1 = OBSERVER_RULES_INST
            .replace("import { check,", "import { answer, check,")
            .replace("branch: \"main\"", "branch: \"v1\"")
            .replace(
                "protocols: [work]",
                "protocols: [work, protocol(\"gov\", { data: fields({}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"close\", { from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {}))] })] })]",
            );
        let cfg = OBSERVER_CONFIG.replace(
            "{ kind: \"open\", protocol: \"work\", data: { title: \"Obs\" } }",
            "{ kind: \"open\", protocol: \"work\", data: { title: \"Obs\" } }, { kind: \"open\", protocol: \"gov\", data: {} }",
        );
        let w = World::from_sources("read-power-adopted-only", &inst_v1, &cfg);
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        assert_eq!(w.seat_show("s-000001")["cases"][0]["state"], "open");

        let inst_v2 = inst_v1.replace("branch: \"v1\"", "branch: \"main\"");
        fs::write(w.dir.join("installation.ts"), inst_v2).unwrap();
        w.telar().arg("update").assert().code(0);
        assert_eq!(w.seat_show("s-000001")["cases"][0]["state"], "open");

        w.telar().args(["host", "--once"]).assert().code(0);
        let after = w.seat_show("s-000001");
        assert_eq!(after["cases"][0]["state"], "done", "{after}");
        assert_eq!(after["cases"][0]["phase"], "closed", "{after}");
        w.telar().arg("replay").assert().code(0);
    }
}
