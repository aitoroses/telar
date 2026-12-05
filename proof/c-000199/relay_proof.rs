#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        reports: PathBuf,
        xdg: [PathBuf; 3],
    }

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const note = contract(\"note\", { text: t.string({ nonEmpty: true }) });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, note)] })] });\n",
        "const any: StandardSchema<Record<string, unknown>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: (raw ?? {}) as Record<string, unknown> }) } };\n",
        "const fake = defineRunner({ id: \"acme/runner/fake/1\", options: any,\n",
        "  wake({ seat, ref }, p) { const out = p.process({ executable: \"fake-agent\", args: [ref ? \"wake-resume\" : \"wake-new\", ref ?? seat.seat], stdin: \"\" }); return JSON.parse(out.stdout); },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end() {},\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [fake],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] } } as never } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin, reports) = (root.join("team"), root.join("bin"), root.join("reports"));
            for d in [&dir, &bin, &reports] {
                fs::create_dir_all(d).unwrap();
            }
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let w = Self {
                _root: root,
                dir,
                bin,
                reports,
                xdg,
            };
            let agent = format!(
                concat!(
                    "#!/bin/sh\nset -eu\nR='{}'\ncase \"$1\" in\n",
                    "  wake-new) printf '{{\"ref\":\"thread-%s\",\"state\":\"working\"}}\\n' \"${{2#s-00000}}\" ;;\n",
                    "  wake-resume) printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                    "  poll) if [ -f \"$R/$2.json\" ]; then cat \"$R/$2.json\"; else printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\"; fi ;;\n",
                    "esac\n"
                ),
                w.reports.display()
            );
            let path = w.bin.join("fake-agent");
            fs::write(&path, agent).unwrap();
            let mut perm = fs::metadata(&path).unwrap().permissions();
            perm.set_mode(0o755);
            fs::set_permissions(&path, perm).unwrap();
            fs::write(w.dir.join("installation.ts"), INST).unwrap();
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            let cfg = concat!(
                "import { acme as installation } from \"./installation.ts\";\n",
                "export default installation.config({name:\"acme\",initialCases:[{kind:\"open\",protocol:\"work\",data:{title:\"One\"}},{kind:\"open\",protocol:\"work\",data:{title:\"Two\"}}],",
                "seating:{runner:\"acme/runner/fake/1\",roles:{worker:{binding:\"case\"}}}} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
            w.telar().arg("check").assert().code(0);
            w.pass();
            w.pass();
            w
        }

        fn telar(&self) -> Command {
            let mut c = assert_cmd::cargo::cargo_bin_cmd!("telar");
            c.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2]);
            c
        }

        fn pass(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn report(&self, thread: &str, body: &Value) {
            fs::write(self.reports.join(format!("{thread}.json")), body.to_string()).unwrap();
        }

        fn relay(&self, answers: &Value) -> String {
            self.report(
                "thread-1",
                &json!({"ref": "thread-1", "state": "working", "answers": answers}),
            );
            let stderr = self.pass();
            self.report(
                "thread-1",
                &json!({"ref": "thread-1", "state": "working"}),
            );
            stderr
        }

        fn facts(&self, kind: &str) -> Vec<Value> {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db
                .prepare("SELECT payload FROM facts WHERE kind = ?1 ORDER BY seq")
                .unwrap();
            stmt.query_map([kind], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
                .collect()
        }

        fn kinds(&self) -> BTreeMap<String, i64> {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db
                .prepare("SELECT kind, COUNT(*) FROM facts WHERE kind <> 'seat-bound' GROUP BY kind")
                .unwrap();
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }

        fn answers_on(&self, case: &str) -> Vec<Value> {
            self.facts("answer-recorded")
                .into_iter()
                .filter(|p| p.to_string().contains(&format!("\"{case}\"")))
                .collect()
        }

        fn holder(&self, seat: &str) -> Value {
            self.facts("seat-bound")
                .into_iter()
                .rfind(|p| p["seat_id"] == json!(seat))
                .map_or(Value::Null, |p| p["holder"].clone())
        }

        fn case_state(&self, case: &str) -> Value {
            let out = self
                .telar()
                .env("TELAR_SEAT", "acme/s-000001")
                .arg("show")
                .assert()
                .code(0);
            let view: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
            view["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == json!(case))
                .map_or(Value::Null, |c| c["state"].clone())
        }

        fn cli_refusal(&self, seat: &str, case: &str, payload: &Value) -> String {
            let file = self.dir.join("cli-answer.json");
            fs::write(&file, payload.to_string()).unwrap();
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["answer", case, file.to_str().unwrap()])
                .assert()
                .code(1);
            let err = String::from_utf8(out.get_output().stderr.clone()).unwrap();
            err.split(':').next().unwrap().trim().to_owned()
        }

        fn replay_ok(&self) {
            let out = self.telar().arg("replay").assert().code(0);
            let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
            assert!(text.starts_with("REPLAY_OK acme"), "{text}");
        }
    }

    fn refusal_line<'a>(stderr: &'a str, seat: &str, target: &str) -> Option<&'a str> {
        let prefix = format!("seat {seat} relayed answer on {target} refused: ");
        stderr.lines().find_map(|l| l.strip_prefix(prefix.as_str()))
    }

    fn code_of(rest: &str) -> String {
        let code = rest.split(':').next().unwrap_or_default().to_owned();
        assert!(
            !code.is_empty() && code.chars().all(|c| c.is_ascii_uppercase() || c == '_'),
            "not a refusal code: {rest}"
        );
        code
    }

    #[test]
    fn p1_a_refused_relayed_answer_does_not_block_a_valid_one_after_it() {
        let w = World::new("proof-relay-refused-first");
        let foreign = w.cli_refusal("s-000001", "c-000002", &json!({"text": "x"}));
        let stderr = w.relay(&json!([
            {"case": "c-000002", "payload": {"text": "x"}},
            {"case": "c-000001", "payload": {"text": "done"}}
        ]));
        let rest = refusal_line(&stderr, "s-000001", "c-000002")
            .unwrap_or_else(|| panic!("no refusal line for c-000002 in: {stderr}"));
        assert_eq!(code_of(rest), foreign, "relay code differs from telar answer: {rest}");
        assert_eq!(w.answers_on("c-000001").len(), 1, "{:?}", w.facts("answer-recorded"));
        assert!(w.answers_on("c-000001")[0].to_string().contains("s-000001"));
        assert!(w.answers_on("c-000002").is_empty());
        assert_eq!(w.case_state("c-000001"), json!("done"));
        assert_eq!(w.case_state("c-000002"), json!("open"));
        assert_eq!(
            w.holder("s-000001")["relayRefused"],
            json!(format!("c-000002:{foreign}"))
        );
        w.replay_ok();
    }

    #[test]
    fn p2_a_shape_invalid_answer_is_refused_and_a_valid_one_after_it_lands() {
        let w = World::new("proof-relay-shape-first");
        let stderr = w.relay(&json!([
            {"case": "c-000001", "payload": {"text": ""}},
            {"case": "c-000001", "payload": {"text": "done"}}
        ]));
        let rest = refusal_line(&stderr, "s-000001", "c-000001")
            .unwrap_or_else(|| panic!("no refusal line for c-000001 in: {stderr}"));
        let code = code_of(rest);
        assert_eq!(w.answers_on("c-000001").len(), 1);
        assert_eq!(w.case_state("c-000001"), json!("done"));
        assert_eq!(
            w.holder("s-000001")["relayRefused"],
            json!(format!("c-000001:{code}"))
        );
        w.replay_ok();
    }

    #[test]
    fn p3_a_valid_answer_first_lands_and_the_later_one_is_refused() {
        let w = World::new("proof-relay-valid-first");
        let stderr = w.relay(&json!([
            {"case": "c-000001", "payload": {"text": "done"}},
            {"case": "c-000001", "payload": {"text": "again"}}
        ]));
        assert_eq!(w.answers_on("c-000001").len(), 1);
        assert_eq!(w.case_state("c-000001"), json!("done"));
        let rest = refusal_line(&stderr, "s-000001", "c-000001")
            .unwrap_or_else(|| panic!("no refusal line for the second answer in: {stderr}"));
        let code = code_of(rest);
        let cli = w.cli_refusal("s-000001", "c-000001", &json!({"text": "again"}));
        assert_eq!(code, cli, "relay code differs from telar answer");
        w.replay_ok();
    }

    #[test]
    fn p4_a_refusal_changes_nothing_but_the_holder_and_the_key_follows_the_last_report_with_answers() {
        let w = World::new("proof-relay-neutral");
        let before = w.kinds();
        let stderr = w.relay(&json!([{"case": "c-000002", "payload": {"text": "x"}}]));
        let code = code_of(
            refusal_line(&stderr, "s-000001", "c-000002")
                .unwrap_or_else(|| panic!("no refusal line in: {stderr}")),
        );
        assert_eq!(w.kinds(), before, "a refused relayed answer wrote facts");
        let key = json!(format!("c-000002:{code}"));
        assert_eq!(w.holder("s-000001")["relayRefused"], key);
        let quiet = w.pass();
        assert!(!quiet.contains("relayed answer"), "{quiet}");
        assert_eq!(w.holder("s-000001")["relayRefused"], key, "a report without answers changed the key");
        w.relay(&json!([{"case": "c-000001", "payload": {"text": "done"}}]));
        assert_eq!(w.answers_on("c-000001").len(), 1);
        assert!(
            w.holder("s-000001").get("relayRefused").is_none(),
            "key not removed: {}",
            w.holder("s-000001")
        );
        w.replay_ok();
    }

    #[test]
    fn p5_a_malformed_report_is_refused_whole() {
        for (tag, report) in [
            (
                "proof-relay-payload",
                json!({"ref": "thread-1", "state": "working", "answers": [
                    {"case": "c-000001", "payload": {"text": "done"}},
                    {"case": "c-000001", "payload": "done"}]}),
            ),
            (
                "proof-relay-empty-case",
                json!({"ref": "thread-1", "state": "working", "answers": [
                    {"case": "c-000001", "payload": {"text": "done"}},
                    {"case": "", "payload": {"text": "done"}}]}),
            ),
            (
                "proof-relay-reserved",
                json!({"ref": "thread-1", "state": "working", "holder": {"relayRefused": "c-000009:X"}}),
            ),
        ] {
            let w = World::new(tag);
            w.report("thread-1", &report);
            let stderr = w.pass();
            assert!(
                stderr.contains("seat s-000001 (tried again on the next pass): "),
                "{tag}: report not refused: {stderr}"
            );
            assert!(w.answers_on("c-000001").is_empty(), "{tag}: an answer landed");
            assert_eq!(w.case_state("c-000001"), json!("open"), "{tag}");
            w.replay_ok();
        }
    }
}
