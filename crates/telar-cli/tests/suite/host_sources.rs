#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use crate::support::shared_cache_dir;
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
        fn new(tag: &str, config: &str) -> Self {
            Self::with(tag, INST, config)
        }

        fn with(tag: &str, inst: &str, config: &str) -> Self {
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
                "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{name:\"acme\",seating:{{roles:{{worker:{{manual:true}}}}}},{config}}} as never);\n"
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
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            c
        }

        fn cases(&self) -> Value {
            let out = self
                .telar()
                .args(["cases", "--all", "--flat", "--json"])
                .assert()
                .code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn refusal(&self) -> Value {
            let out = self.telar().arg("check").assert().code(1);
            parse_refusal(&out.get_output().stdout)
        }
    }

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSource, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }), team: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const text: StandardSchema<string> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => typeof raw === \"string\" ? { value: raw } : { issues: [{ message: \"must be a string\" }] } } };\n",
        "const opts: StandardSchema<{ readonly title: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => {\n",
        "  const title = typeof raw === \"object\" && raw !== null ? Reflect.get(raw, \"title\") : undefined;\n",
        "  return typeof title === \"string\" ? { value: { title } } : { issues: [{ path: [\"title\"], message: \"title must be a string\" }] };\n",
        "} } };\n",
        "const always = defineSource({ id: \"acme/source/always/1\", options: opts, event: { title: text },\n",
        "  poll: ({ options }) => [{ key: \"first\", at: \"2026-01-01T00:00:00Z\", data: { title: options.title } }] });\n",
        "export const acme = defineInstallation({ name: \"acme\", sources: [always],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: {} },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    const SOURCES: &str = r#"sources:{nightly:{source:"acme/source/always/1",options:{title:"Nightly"},opens:{protocol:"work",data:{team:"core"}}}}"#;

    #[test]
    fn a_source_event_opens_one_case_however_often_the_host_polls() {
        let w = World::new("host-source-opens", SOURCES);
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        let rows = w.cases()["rows"].clone();
        assert_eq!(rows.as_array().map(Vec::len), Some(1));
        assert_eq!(rows[0]["protocol"], "work");
        let out = w
            .telar()
            .args(["case", "c-000001", "--story", "--no-pager"])
            .assert()
            .code(0);
        let story = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(story.contains("source nightly key first"), "{story}");
    }

    #[test]
    fn check_refuses_an_undeclared_source_bad_options_and_data_the_event_sets() {
        let unknown = SOURCES.replace("acme/source/always/1", "acme/source/never/1");
        let refused = World::new("source-unknown", &unknown).refusal();
        assert_eq!(refused["code"], "UNKNOWN_SOURCE");
        assert!(
            refused["fix"]
                .as_str()
                .unwrap()
                .contains("acme/source/always/1")
        );

        let bad = SOURCES.replace(r#"title:"Nightly""#, "title:3");
        let refused = World::new("source-bad-options", &bad).refusal();
        assert_eq!(refused["code"], "INVALID_SOURCE");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .starts_with("sources.nightly.options.title:")
        );

        let clash = SOURCES.replace(r#"team:"core""#, r#"title:"x""#);
        let refused = World::new("source-data-clash", &clash).refusal();
        assert_eq!(refused["code"], "INVALID_SOURCE");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .starts_with("sources.nightly.opens.data.title:")
        );
    }

    const SCHEDULE_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSource, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { schedule } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const round = protocol(\"round\", { data: fields({ slot: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const nows = [\"2026-03-23T08:00:00.000Z\", \"2026-03-30T07:00:00.000Z\"];\n",
        "const replay = defineSource({ id: \"acme/source/replay/1\", options: schedule.options, event: schedule.event,\n",
        "  poll: ({ options }, powers) => [\n",
        "    ...nows.flatMap((now) => schedule.poll({ now, options }, powers)),\n",
        "    ...schedule.poll({ now: \"2026-03-29T02:00:00.000Z\", options: { at: \"02:30\", tz: \"Europe/Madrid\" } }, powers),\n",
        "  ] });\n",
        "export const acme = defineInstallation({ name: \"acme\", sources: [replay],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: round, protocols: [round],\n",
        "    roster: { seating: {}, caps: {}, grants: {} },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    #[test]
    fn std_schedule_keeps_madrid_wall_time_across_dst_on_the_real_binary() {
        let config = r#"sources:{round:{source:"acme/source/replay/1",options:{at:"09:00",tz:"Europe/Madrid",on:["mon"]},opens:{protocol:"round"}}}"#;
        let w = World::with("host-schedule-dst", SCHEDULE_INST, config);
        w.telar().arg("check").assert().code(0);
        w.telar().args(["host", "--once"]).assert().code(0);
        let mut rows = w.cases()["rows"].as_array().cloned().unwrap();
        rows.sort_by(|a, b| a["case"].as_str().cmp(&b["case"].as_str()));
        let stories: Vec<String> = rows
            .iter()
            .map(|row| {
                let case = row["case"].as_str().unwrap();
                let out = w
                    .telar()
                    .args(["case", case, "--story", "--json"])
                    .assert()
                    .code(0);
                let doc: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
                doc["events"][0]["summary"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            stories,
            [
                "opened round by source round key 2026-03-23T08:00:00.000Z",
                "opened round by source round key 2026-03-30T07:00:00.000Z",
                "opened round by source round key 2026-03-29T01:30:00.000Z",
            ]
        );
    }
}
