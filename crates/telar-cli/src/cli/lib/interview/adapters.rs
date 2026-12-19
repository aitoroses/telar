use super::super::attach_transcript::physical_dir;
use super::super::home::files_for_dir;
use super::isolation::{INVALID, safe_path, session_id};
use serde_json::{Value, json};
use std::env::consts::ARCH;
use std::path::Path;

const UNSUPPORTED: &str = "profile has no supported isolated local ACP client";
const CODEX: &str = "@agentclientprotocol/codex-acp";

pub(super) struct Adapter {
    pub root: String,
    pub file: String,
    pub destination: String,
    pub read_only: Vec<String>,
    pub env: Vec<String>,
    pub command: Vec<String>,
}

fn installed(user: &str, path: &str) -> Result<String, String> {
    physical_dir(path)
        .filter(|p| safe_path(p, user))
        .ok_or_else(|| UNSUPPORTED.into())
}

pub(super) fn resolve(user: &str, cfg: &Value, id: &str) -> Result<Adapter, String> {
    let exe = cfg["executable"].as_str().ok_or(UNSUPPORTED)?;
    let args = cfg["args"].as_array().map_or(&[][..], Vec::as_slice);
    if let Some(dir) = cfg["transcriptDir"].as_str() {
        if id.is_empty()
            || id.len() > 120
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || !args.is_empty()
        {
            return Err(UNSUPPORTED.into());
        }
        let root = installed(user, dir)?;
        let binary = installed(user, exe)?;
        if root != dir || Path::new(&binary).starts_with(&root) {
            return Err(UNSUPPORTED.into());
        }
        return Ok(Adapter {
            destination: root.clone(),
            root,
            file: format!("{id}.jsonl"),
            read_only: vec![binary.clone()],
            command: vec![binary],
            env: vec![],
        });
    }
    if !session_id(id) {
        return Err(INVALID.into());
    }
    if exe == format!("{user}/.local/bin/agy") && args == ["acp"] {
        return antigravity(user, exe, id);
    }
    if exe == "npx"
        && let [flag, package] = args
        && flag == "-y"
        && cfg.pointer("/env/CODEX_HOME").is_none()
    {
        let version = package
            .as_str()
            .and_then(|s| s.strip_prefix("@agentclientprotocol/codex-acp@"))
            .ok_or(UNSUPPORTED)?;
        return codex(user, version, id);
    }
    Err(UNSUPPORTED.into())
}

fn antigravity(user: &str, exe: &str, id: &str) -> Result<Adapter, String> {
    let binary = installed(user, exe)?;
    if binary != format!("{user}/.local/share/agy/antigravity") {
        return Err(UNSUPPORTED.into());
    }
    let base = ".gemini/antigravity-cli";
    let token = format!("{base}/antigravity-oauth-token");
    Ok(Adapter {
        root: installed(user, &format!("{user}/{base}/conversations"))?,
        file: format!("{id}.db"),
        destination: format!("/tmp/{base}/conversations"),
        read_only: vec![binary.clone(), format!("{user}/{token}:/tmp/{token}")],
        command: vec![
            binary,
            "acp".into(),
            "--sandbox".into(),
            "--disable-telemetry".into(),
            "--include-default-customizations=false".into(),
        ],
        env: vec![],
    })
}

fn modules(user: &str, version: &str) -> Result<String, String> {
    let root = format!("{user}/.npm/_npx");
    let cache = files_for_dir(Path::new(&root))?;
    let mut found = None;
    for dir in cache.list_subdirs(".").map_err(|_error| UNSUPPORTED)? {
        let path = format!("{dir}/node_modules");
        let Ok(raw) = cache.read_to_string(&format!("{path}/{CODEX}/package.json")) else {
            continue;
        };
        let package: Value = serde_json::from_str(&raw).map_err(|_error| UNSUPPORTED)?;
        if package.get("name").and_then(Value::as_str) == Some(CODEX)
            && package.get("version").and_then(Value::as_str) == Some(version)
        {
            let full = format!("{root}/{path}");
            if installed(user, &full)? != full || found.replace(full).is_some() {
                return Err(UNSUPPORTED.into());
            }
        }
    }
    found.ok_or_else(|| "expected one cached copy of the pinned codex-acp package".into())
}

fn rollout(root: &str, id: &str) -> Result<String, String> {
    let files = files_for_dir(Path::new(root))?;
    let mut dirs = vec![String::new()];
    for width in [4, 2, 2] {
        let mut next = Vec::new();
        for dir in dirs {
            let at = if dir.is_empty() { "." } else { &dir };
            next.extend(
                files
                    .list_subdirs(at)
                    .map_err(|_error| INVALID)?
                    .into_iter()
                    .filter(|part| part.len() == width && part.bytes().all(|b| b.is_ascii_digit()))
                    .map(|part| format!("{dir}{part}/")),
            );
        }
        dirs = next;
    }
    let suffix = format!("-{id}.jsonl");
    let mut found = None;
    for dir in dirs {
        for name in files.list_files(&dir).map_err(|_error| INVALID)? {
            if name.starts_with("rollout-")
                && name.ends_with(&suffix)
                && found.replace(format!("{dir}{name}")).is_some()
            {
                return Err(INVALID.into());
            }
        }
    }
    found.ok_or_else(|| INVALID.into())
}

fn codex(user: &str, version: &str, id: &str) -> Result<Adapter, String> {
    let modules = modules(user, version)?;
    let node = installed(
        user,
        &format!("{user}/.local/share/mise/installs/node/lts/bin/node"),
    )?;
    let root = installed(user, &format!("{user}/.codex/sessions"))?;
    let file = rollout(&root, id)?;
    let target = match ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return Err(UNSUPPORTED.into()),
    };
    let arch = ARCH;
    let core = format!(
        "{modules}/@openai/codex-linux-{target}/vendor/{arch}-unknown-linux-musl/bin/codex"
    );
    let config = json!({"sandbox_mode":"read-only","approval_policy":"untrusted","web_search":"disabled","features":{"shell_tool":false,"apps":false},"mcp_servers":{}});
    Ok(Adapter {
        root,
        file,
        destination: "/tmp/.codex/sessions".into(),
        read_only: vec![
            node.clone(),
            modules.clone(),
            format!("{user}/.codex/auth.json:/tmp/.codex/auth.json"),
        ],
        env: vec![
            "CODEX_HOME=/tmp/.codex".into(),
            format!("CODEX_PATH={core}"),
            "INITIAL_AGENT_MODE=read-only".into(),
            format!("CODEX_CONFIG={config}"),
        ],
        command: vec![node, format!("{modules}/{CODEX}/dist/index.js")],
    })
}
