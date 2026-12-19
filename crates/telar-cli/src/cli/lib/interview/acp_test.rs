use super::super::adapters::resolve;
use super::{files_for_dir, interview_session, staged};
use serde_json::json;
use std::path::Path;
use telar_powers::process::StdioRequest;
use telar_scratch::scratch;

const CLIENT: &str = r#"
read -r init
case "$init" in *initialize*) ;; *) exit 1 ;; esac
echo '{"id":1,"result":{"agentCapabilities":{"loadSession":true}}}'
read -r load
case "$load" in *session/load*sessionId*recorded*) ;; *) exit 1 ;; esac
echo '{"method":"session/update","params":{"sessionId":"recorded","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"replay"}}}}'
echo '{"id":2,"result":{"sessionId":"recorded"}}'
read -r prompt
case "$prompt" in *session/prompt*question*) ;; *) exit 1 ;; esac
echo '{"method":"session/update","params":{"sessionId":"recorded","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"fresh"}}}}'
echo '{"id":3,"result":{"stopReason":"end_turn"}}'
"#;

fn ask(script: &str) -> Result<String, String> {
    let req = StdioRequest {
        executable: "/bin/sh".into(),
        args: vec!["-ec".into(), script.into()],
        env: vec![],
        cwd: Some("/tmp".into()),
    };
    interview_session(&req, "recorded", "question")
}

#[test]
fn accepts_only_a_completed_answer_from_the_recorded_session() {
    assert_eq!(ask(CLIENT).unwrap(), "fresh");
    for script in [
        CLIENT.replace("true","false"),
        CLIENT.replace("\"result\":{\"sessionId\":\"recorded\"","\"result\":{\"sessionId\":\"other\""),
        CLIENT.replace("recorded\",\"update\"","other\",\"update\""),
        CLIENT.replace("agent_message_chunk","tool_call"),
        CLIENT.replace("fresh",""),
        CLIENT.replace("end_turn","cancelled"),
        CLIENT.replace("read -r prompt",r#"read -r prompt
echo '{"id":9,"method":"session/request_permission","params":{"options":[{"optionId":"yes","kind":"allow_once"}]}}'
read -r grant"#),
        format!("{CLIENT}exit 1"),
    ]{
        assert!(ask(&script).is_err(),"{script}");
    }
}

#[test]
fn a_failed_question_or_quota_notice_cannot_replace_the_last_good_conversation() {
    let dir = scratch("private-acp").unwrap();
    let root = dir.to_str().unwrap();
    let native = files_for_dir(&dir).unwrap();
    let store = files_for_dir(&dir.join("private")).unwrap();
    let file = "recorded.db";
    native.write_string(file, "original").unwrap();
    let turn = |before: &str, after: &str, result: Result<String, String>| {
        staged(&store, root, file, |path| {
            let stage = files_for_dir(Path::new(path)).unwrap();
            assert_eq!(stage.read_to_string(file).unwrap(), before);
            stage.write_string(file, after).unwrap();
            result
        })
    };
    assert_eq!(turn("original", "one", Ok("one".into())).unwrap(), "one");
    assert!(turn("one", "partial", Err("failed".into())).is_err());
    assert!(
        turn(
            "one",
            "limited",
            Ok("⚠ Individual quota reached. Please upgrade.".into())
        )
        .is_err()
    );
    assert!(turn("one", "one", Ok("unchanged".into())).is_err());
    assert_eq!(turn("one", "two", Ok("two".into())).unwrap(), "two");
    assert_eq!(store.list_subdirs(".").unwrap().len(), 0);
    assert_eq!(native.read_to_string(file).unwrap(), "original");
    native.write_string("recorded.db-wal", "pending").unwrap();
    assert!(staged(&store, root, file, |_| panic!()).is_err());
    native.remove_file("recorded.db-wal").unwrap();
    native.write_string(file, "changed").unwrap();
    assert!(staged(&store, root, file, |_| panic!()).is_err());
}

#[test]
fn standalone_transcript_clients_get_only_the_selected_file_and_no_work_environment() {
    let dir = scratch("isolated-client").unwrap();
    let files = files_for_dir(&dir).unwrap();
    let root = files.ensure_subroot("sessions").unwrap();
    files.write_string("client", "client").unwrap();
    let user = dir.to_str().unwrap();
    let mut profile =
        json!({"executable":dir.join("client"),"transcriptDir":root,"env":{"WORK":"yes"}});
    let adapter = resolve(user, &profile, "thread_123").unwrap();
    assert_eq!(adapter.file, "thread_123.jsonl");
    assert_eq!(adapter.env.len(), 0);
    assert_eq!(adapter.read_only, adapter.command);
    assert_eq!(adapter.destination, root.to_str().unwrap());
    assert!(resolve(user, &profile, "../thread").is_err());
    profile["args"] = json!(["work"]);
    assert!(resolve(user, &profile, "thread").is_err());
}

#[test]
fn codex_requires_one_matching_rollout_and_the_recorded_adapter_version() {
    let dir = scratch("work-rollouts").unwrap();
    let files = files_for_dir(&dir).unwrap();
    let user = dir.to_str().unwrap();
    let id = "01234567-89ab-cdef-0123-456789abcdef";
    let package = ".npm/_npx/abc/node_modules/@agentclientprotocol/codex-acp";
    files.ensure_subroot(package).unwrap();
    files
        .write_string(
            &format!("{package}/package.json"),
            r#"{"name":"@agentclientprotocol/codex-acp","version":"1.0.0"}"#,
        )
        .unwrap();
    let bin = ".local/share/mise/installs/node/lts/bin";
    files.ensure_subroot(bin).unwrap();
    files.write_string(&format!("{bin}/node"), "node").unwrap();
    let root = ".codex/sessions/2000/01/01";
    files.ensure_subroot(root).unwrap();
    files
        .write_string(&format!("{root}/rollout-first-{id}.jsonl"), "history")
        .unwrap();
    let mut cfg = json!({"executable":"npx","args":["-y","@agentclientprotocol/codex-acp@1.0.0"],"env":{"CODEX_CONFIG":"work"}});
    let adapter = resolve(user, &cfg, id).unwrap();
    assert_eq!(adapter.file, format!("2000/01/01/rollout-first-{id}.jsonl"));
    let configs: Vec<_> = adapter
        .env
        .iter()
        .filter_map(|s| s.strip_prefix("CODEX_CONFIG="))
        .collect();
    assert_eq!(configs.len(), 1);
    let config: serde_json::Value = serde_json::from_str(configs[0]).unwrap();
    assert_eq!(config["sandbox_mode"], "read-only");
    assert_eq!(config["features"]["shell_tool"], false);
    cfg["args"] = json!(["-y", "@agentclientprotocol/codex-acp@2.0.0"]);
    assert!(resolve(user, &cfg, id).is_err());
    files
        .write_string(&format!("{root}/rollout-second-{id}.jsonl"), "other")
        .unwrap();
    cfg["args"] = json!(["-y", "@agentclientprotocol/codex-acp@1.0.0"]);
    assert!(resolve(user, &cfg, id).is_err());
}

#[test]
fn antigravity_maps_the_standard_acp_profile_to_one_private_database() {
    use std::os::unix::fs::symlink;
    let dir = scratch("conversations").unwrap();
    let user = dir.to_str().unwrap();
    let files = files_for_dir(&dir).unwrap();
    let id = "01234567-89ab-cdef-0123-456789abcdef";
    files.ensure_subroot(".local/share/agy").unwrap();
    files.ensure_subroot(".local/bin").unwrap();
    files
        .ensure_subroot(".gemini/antigravity-cli/conversations")
        .unwrap();
    files
        .write_string(".local/share/agy/antigravity", "client")
        .unwrap();
    symlink("../share/agy/antigravity", dir.join(".local/bin/agy")).unwrap();
    let cfg = json!({"executable":dir.join(".local/bin/agy"),"args":["acp"]});
    let adapter = resolve(user, &cfg, id).unwrap();
    assert_eq!(adapter.file, format!("{id}.db"));
    assert_eq!(
        adapter.destination,
        "/tmp/.gemini/antigravity-cli/conversations"
    );
    assert!(adapter.command.iter().any(|s| s == "--sandbox"));
    assert!(resolve(user, &cfg, "unknown").is_err());
}
