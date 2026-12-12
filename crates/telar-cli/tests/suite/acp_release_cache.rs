#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        read_acp_log, read_case_state, send_owner_note, telar_bin_str, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use crate::support::shared_cache_dir;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::sha256_hex;

    const RELEASE: &str = "github:acme/seat-release@v1.0.0";

    fn snapshot_dir(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, fs::read(&path).unwrap())
            })
            .collect()
    }

    fn install_released_owner_and_acp_reviewer(w: &World, cfg_json: &str) -> PathBuf {
        let host_cache = shared_cache_dir(w.xdg[2].with_file_name("xdg-cache"));
        let release_dir = host_cache.join("telar/releases").join(sha256_hex(RELEASE));
        fs::create_dir_all(&release_dir).unwrap();
        let module = concat!(
            "import { ack, answer, contract, defineClass, defineInstallation, fields, guide, installation, message, protocol, role, step, t } from \"telar/spec\";\n",
            "import { acpRuntime } from \"telar/std\";\n",
            "const owner = role(\"owner\", { view: \"all\" });\n",
            "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [owner, reviewer] });\n",
            "const empty = contract(\"empty\", {});\n",
            "const note = message(\"note\", { payload: contract(\"note-p\", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });\n",
            "const review = protocol(\"review\", {\n",
            "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
            "  states: [\"open\", \"mid\", \"done\"],\n",
            "  start: \"open\",\n",
            "  final: [\"done\"],\n",
            "  steps: [\n",
            "    step(\"step1\", { from: \"open\", to: \"mid\", needs: [answer(reviewer, empty)] }),\n",
            "    step(\"step2\", { from: \"mid\", to: \"done\", needs: [answer(reviewer, empty)] }),\n",
            "  ],\n",
            "});\n",
            "export const acme = defineInstallation({\n",
            "  name: \"acme\",\n",
            "  runtimes: [acpRuntime],\n",
            "  spec: () => installation({\n",
            "    name: \"acme\",\n",
            "    roles: [owner, reviewer],\n",
            "    classes: [ops],\n",
            "    protocols: [review],\n",
            "    messages: [note],\n",
            "    root: review,\n",
            "    roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } },\n",
            "  }),\n",
            "});\n",
            "export const { declare, call } = acme;\n",
        );
        fs::write(release_dir.join("installation.mjs"), module).unwrap();
        fs::write(
            release_dir.join("installation.d.mts"),
            "export declare const acme: any;\nexport declare const declare: any;\nexport declare const call: any;\n",
        )
        .unwrap();
        w.telar().args(["init", RELEASE]).assert().code(0);
        let config = format!(
            "import {{ acme }} from \"{RELEASE}\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ owner: {{ manual: true }}, reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
        release_dir
    }

    fn seat_verb_without_host_release(w: &World, verb: &[&str]) -> String {
        let empty = w.dir.join("empty-release-cache");
        let seat_cache = w.dir.join("seat-cache");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(&seat_cache).unwrap();
        let out = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .env("TELAR_RELEASE_CACHE", &empty)
            .env("XDG_CACHE_HOME", &seat_cache)
            .args(verb)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        assert!(!seat_cache.join("telar/releases").exists());
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn fresh_runtime_seat_reads_the_release_from_the_host_cache_and_never_writes_it() {
        let w = World::new("acp-seat-release");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-release", "runChecks": [["telar", "show"]], "answerCase": "c-000001" },
                    { "checkCacheFile": "telar/releases", "readUnread": true, "answerCase": "c-000001" }
                ]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        let release_dir = install_released_owner_and_acp_reviewer(&w, &cfg.to_string());
        let cached = snapshot_dir(&release_dir);

        w.host_once();
        assert_eq!(read_case_state(&w, "c-000001"), json!("mid"));
        let first = read_acp_log(&log_path);
        assert!(
            first
                .iter()
                .any(|e| e["checkCmd"] == json!(["telar", "show"]))
        );

        for verb in [&["answer", "c-000001"][..], &["check"][..]] {
            let refused = seat_verb_without_host_release(&w, verb);
            assert!(
                refused
                    .contains("is not in the host's release cache (INSTALLATION_RELEASE_UNCACHED)"),
                "{verb:?}: {refused}"
            );
            assert!(
                refused.contains("try: Run telar check as the host, without TELAR_SEAT"),
                "{verb:?}: {refused}"
            );
        }

        send_owner_note(&w, "second turn");
        w.host_once();
        let rpc = read_acp_log(&log_path);
        assert!(rpc.iter().any(|e| e["readMessage"].is_string()), "{rpc:?}");
        let check = rpc.iter().find_map(|e| e.get("cacheCheck")).unwrap();
        assert_eq!(check["existedBeforeTurn"], json!(false));
        assert_eq!(read_case_state(&w, "c-000001"), json!("done"));
        assert_eq!(snapshot_dir(&release_dir), cached);
    }
}
