use super::{
    Client, answer, arguments, files_for_dir, original, persisted, safe_path, seed, session_id,
};
use serde_json::json;
use telar_powers::files::replace_private;
use telar_scratch::scratch;

const SESSION: &str = "01234567-89ab-cdef-0123-456789abcdef";

#[test]
fn only_one_regular_source_can_seed_a_private_continuation() {
    let dir = scratch("interview").unwrap();
    let projects = dir.join("projects");
    let native = files_for_dir(&dir).unwrap();
    native.ensure_subroot("projects/repo").unwrap();
    let name = "session.jsonl";
    let root = projects.to_str().unwrap();
    assert!(original(root, name).is_err());
    let source = b"before\n";
    native
        .write_new_bytes("projects/repo/session.jsonl", source)
        .unwrap();
    let files = files_for_dir(&dir.join("private")).unwrap();
    let read = || seed(&files, name, original(root, name).unwrap());
    assert_eq!(read().unwrap(), source);
    let next = b"before\ninterview\n";
    replace_private(&files, name, next).unwrap();
    assert_eq!(read().unwrap(), next);
    assert_eq!(original(root, name).unwrap(), source);
    assert!(seed(&files, name, b"different\n".to_vec()).is_err());
    assert_eq!(read().unwrap(), next);
    native.ensure_subroot("projects/second").unwrap();
    native
        .write_new_bytes("projects/second/session.jsonl", source)
        .unwrap();
    assert!(original(root, name).is_err());
}

#[test]
fn isolated_service_has_fixed_authority_and_no_tools() {
    assert!(session_id(SESSION));
    for id in ["", "not-a-session", &SESSION.replace('0', "/")] {
        assert!(!session_id(id));
    }
    for path in [
        "/home/user",
        "/home/user2/profile",
        "/home/user/a:b",
        "/home/user/%h",
    ] {
        assert!(!safe_path(path, "/home/user"));
    }
    let client = Client {
        binary: "/binary".into(),
        profile: "/profile".into(),
        projects: "/projects".into(),
    };
    let args = arguments(&client, "/private", SESSION);
    for flag in [
        "--expand-environment=no",
        "--property=NoNewPrivileges=yes",
        "--property=ProtectSystem=strict",
        "--property=TemporaryFileSystem=/home:ro",
        "--property=PrivateTmp=yes",
        "--property=BindReadOnlyPaths=/profile",
        "--property=BindPaths=/private:/projects",
        "--safe-mode",
        "--restricted",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ] {
        assert!(args.iter().any(|arg| arg == flag), "{flag}");
    }
    for pair in [
        ["/usr/bin/env", "-i"],
        ["--tools", ""],
        ["--resume", SESSION],
        ["--max-turns", "1"],
    ] {
        assert!(args.windows(2).any(|w| w == pair));
    }
}

#[test]
fn only_one_successful_response_from_the_requested_session_counts() {
    let success = json!({"session_id":SESSION, "subtype":"success", "num_turns":1, "permission_denials":[], "is_error":false, "result":"hello\u{1b}"});
    assert_eq!(
        answer(&success.to_string(), SESSION).as_deref(),
        Some("hello")
    );
    assert!(answer(&success.to_string(), "other").is_none());
    for (field, value) in [
        ("num_turns", json!(2)),
        ("permission_denials", json!([{}])),
        ("is_error", json!(true)),
        ("subtype", json!("error")),
        ("result", json!(" ")),
    ] {
        let mut bad = success.clone();
        bad[field] = value;
        assert!(answer(&bad.to_string(), SESSION).is_none());
    }
}

#[test]
fn verify_the_append_before_reporting_success() {
    let prior = b"original\n";
    let line = |kind: &str| {
        json!({"type":"assistant","sessionId":SESSION,"message":{"content":[{"type":kind}]}})
            .to_string()
    };
    let good = format!("original\n{}\n", line("text"));
    assert!(persisted(prior, good.as_bytes(), SESSION).is_some());
    assert!(persisted(prior, good.as_bytes(), "other").is_none());
    assert!(persisted(prior, prior, SESSION).is_none());
    assert!(persisted(b"changed", good.as_bytes(), SESSION).is_none());
    let tool = format!("{good}{}\n", line("tool_use"));
    assert!(persisted(prior, tool.as_bytes(), SESSION).is_none());
}
