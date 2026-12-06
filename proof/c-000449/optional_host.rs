#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_scratch::{Scratch, scratch};

    struct World {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        log: PathBuf,
        mode: PathBuf,
    }

    const INST: &str = concat!(
        "import { answer, contract, defineInstallation, defineRunner, defineClass, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
        "  step(\"start\", { from: \"open\", to: \"mid\", needs: [answer(w, empty)] }),\n",
        "  step(\"stop\", { from: \"mid\", to: \"done\", needs: [answer(w, empty)], optional: true }),\n",
        "] });\n",
        "const opts: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const fake = defineRunner({ id: \"acme/runner/fake/1\", options: opts,\n",
        "  wake({ seat, prompt, ref }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref] : [\"wake-new\", seat.seat];\n",
        "    const j = JSON.parse(p.process({ executable: \"fake-agent\", args, stdin: prompt }).stdout);\n",
        "    return { ref: j.ref, state: j.state, holder: { runner: \"fake\", thread: j.ref } };\n  },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end({ ref }, p) { p.process({ executable: \"fake-agent\", args: [\"end\", ref] }); },\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [fake],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] } } as never } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let (log, mode) = (root.join("runner.log"), root.join("mode.txt"));
            let w = Self {
                _root: root,
                dir,
                bin,
                xdg,
                log,
                mode,
            };
            w.write_agent();
            w
        }

        fn write_agent(&self) {
            let body = format!(
                concat!(
                    "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\ncase \"$1\" in\n",
                    "  wake-new) cat >/dev/null; printf 'WAKE_NEW %s\\n' \"$2\" >> \"$LOG\"; printf '{{\"ref\":\"thread-1\",\"state\":\"working\"}}\\n' ;;\n",
                    "  wake-resume) cat >/dev/null; printf 'WAKE_RESUME %s\\n' \"$2\" >> \"$LOG\"; printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                    "  poll) printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$2\" \"$(cat \"$MODE\")\" ;;\n",
                    "  end) printf 'END %s\\n' \"$2\" >> \"$LOG\" ;;\nesac\n"
                ),
                self.log.display(),
                self.mode.display()
            );
            let path = self.bin.join("fake-agent");
            fs::write(&path, body).unwrap();
            let mut p = fs::metadata(&path).unwrap().permissions();
            p.set_mode(0o755);
            fs::set_permissions(&path, p).unwrap();
            fs::write(&self.mode, "working").unwrap();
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

        fn seat(&self) -> Command {
            let mut c = self.telar();
            c.env("TELAR_SEAT", "acme/s-000001");
            c
        }

        fn log_text(&self) -> String {
            fs::read_to_string(&self.log).unwrap_or_default()
        }

        fn show(&self) -> Value {
            let out = self.seat().arg("show").assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn answer(&self) {
            let payload = self.dir.join("empty.json");
            fs::write(&payload, "{}").unwrap();
            self.seat()
                .args(["answer", "c-000001", payload.to_str().unwrap()])
                .assert()
                .code(0);
        }

        fn host_pass(&self) {
            self.telar().args(["host", "--once"]).assert().code(0);
        }

        fn wakes(&self) -> usize {
            self.log_text()
                .lines()
                .filter(|l| l.starts_with("WAKE_"))
                .count()
        }
    }

    #[test]
    fn proof_c000449_an_optional_step_is_not_shown_never_wakes_and_is_still_answerable() {
        let w = World::new("proof-c000449-host");
        fs::write(w.dir.join("installation.ts"), INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = concat!(
            "import { acme as installation } from \"./installation.ts\";\n",
            "export default installation.config({name:\"acme\",initialCases:[{kind:\"open\",protocol:\"work\",data:{title:\"T\"}}],",
            "seating:{runner:\"acme/runner/fake/1\",roles:{worker:{binding:\"case\"}}}} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
        w.host_pass();
        assert_eq!(w.wakes(), 1, "{}", w.log_text());
        assert_eq!(w.show()["debts"].as_array().unwrap().len(), 1);

        w.answer();
        fs::write(&w.mode, "idle").unwrap();
        w.host_pass();
        w.host_pass();
        assert_eq!(w.wakes(), 1, "{}", w.log_text());
        let shown = w.show();
        assert_eq!(shown["debts"], serde_json::json!([]), "{shown}");

        w.answer();
        let after = w.show();
        assert_eq!(
            (&after["cases"][0]["id"], &after["cases"][0]["state"]),
            (&serde_json::json!("c-000001"), &serde_json::json!("done")),
            "{after}"
        );
    }
}
