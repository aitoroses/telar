use super::super::attach_transcript::{Transcript, physical_dir};
use super::super::home::files_for_dir;
use super::super::host_runner::granted_process;
use super::Source;
use core::time::Duration;
use serde_json::{Value, json};
use std::path::Path;
use telar_powers::files::{FilesError, FilesPower, read_private, replace_private};
use telar_powers::process::CommandRequest;

const MAX_HISTORY: u64 = 64 * 1024 * 1024;
const RUNNER: &str = "/usr/bin/systemd-run";
const UNAVAILABLE: &str =
    "requires an isolated Linux user service and a signed-in Claude project profile";
const INVALID: &str = "expected one readable native transcript for this session";
const STORAGE: &str = "cannot establish private interview storage";

struct Client {
    binary: String,
    profile: String,
    projects: String,
}

fn session_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn safe_path(path: &str, user: &str) -> bool {
    Path::new(path).starts_with(user)
        && path != user
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

fn client(user: &str, config: &Value) -> Result<Client, String> {
    if !cfg!(target_os = "linux")
        || !user.starts_with("/home/")
        || user.split('/').count() != 3
        || config.get("transcriptLayout") != Some(&json!("claude-project"))
        || config.get("resumeCmd") != Some(&json!(["claude", "--resume", "{session}"]))
    {
        return Err(UNAVAILABLE.into());
    }
    let path = |p: &str| {
        physical_dir(p)
            .filter(|s| safe_path(s, user))
            .ok_or(UNAVAILABLE)
    };
    let profile = path(
        config
            .pointer("/env/CLAUDE_CONFIG_DIR")
            .and_then(Value::as_str)
            .ok_or(UNAVAILABLE)?,
    )?;
    let projects = path(&format!("{profile}/projects"))?;
    let binary = path(&format!("{user}/.local/bin/claude"))?;
    if !binary.starts_with(&format!("{user}/.local/share/claude/versions/"))
        || !projects.ends_with("/projects")
        || Path::new(&profile).starts_with(&projects)
    {
        return Err(UNAVAILABLE.into());
    }
    Ok(Client {
        binary,
        profile,
        projects,
    })
}

fn original(projects: &str, name: &str) -> Result<Vec<u8>, String> {
    let files = files_for_dir(Path::new(projects))?;
    let mut found = None;
    for dir in files.list_subdirs(".").map_err(|_error| INVALID)? {
        let t = Transcript::locate(projects, &format!("{projects}/{dir}/{name}")).ok_or(INVALID)?;
        if t.present().ok_or(INVALID)? && found.replace(t).is_some() {
            return Err(INVALID.into());
        }
    }
    let data = found
        .and_then(|t| t.read(MAX_HISTORY))
        .ok_or(INVALID)?
        .bytes;
    if data.is_empty() || !data.ends_with(b"\n") {
        return Err(INVALID.into());
    }
    Ok(data)
}

fn seed(files: &FilesPower, name: &str, source: Vec<u8>) -> Result<Vec<u8>, String> {
    match read_private(files, name, MAX_HISTORY) {
        Ok(existing) if existing.starts_with(&source) => Ok(existing),
        Err(FilesError::NotFound { .. }) => {
            replace_private(files, name, &source).map_err(|_error| STORAGE)?;
            Ok(source)
        }
        Ok(_) | Err(_) => Err("private history is inconsistent with the source".into()),
    }
}

const CHECK: &str = r#"
test "$(findmnt -rn -M /home -o FSTYPE)" = tmpfs
test "$(findmnt -rn -M /mnt -o FSTYPE)" = tmpfs
test ! -w /home
test ! -w "$CLAUDE_CONFIG_DIR"
test ! -e "$1"
test "$CLAUDE_CONFIG_DIR/projects" -ef "$2"
test -w "$2"
mountpoint -q "$2"
mountpoint -q /tmp
shift 2
exec "$@"
"#;

const PROPERTIES: &[&str] = &[
    "NoNewPrivileges=yes",
    "ProtectSystem=strict",
    "TemporaryFileSystem=/home:ro",
    "TemporaryFileSystem=/mnt:ro",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "WorkingDirectory=/tmp",
    "UMask=0077",
    "RuntimeMaxSec=100s",
    "KillMode=control-group",
    "InaccessiblePaths=-/run/user -/media -/opt -/srv -/Users -/root",
    "RestrictSUIDSGID=yes",
    "CapabilityBoundingSet=",
    "ProtectProc=invisible",
];

const OPTIONS: &[&str] = &[
    "--print",
    "--output-format",
    "json",
    "--safe-mode",
    "--restricted",
    "--tools",
    "",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--no-chrome",
    "--permission-mode",
    "dontAsk",
    "--system-prompt-snapshot",
    "off",
    "--system-prompt",
    "Interview about completed work. Answer briefly from conversation only. No actions, commands or tools.",
    "--max-budget-usd",
    "1.00",
    "--max-turns",
    "1",
    "--model",
    "sonnet",
    "--resume",
];

fn service(id: &str) -> Vec<String> {
    let mut args = vec![format!("--unit=telar-interview-{id}")];
    args.extend(
        [
            "--user",
            "--expand-environment=no",
            "--pipe",
            "--quiet",
            "--wait",
            "--collect",
        ]
        .map(String::from),
    );
    args.extend(PROPERTIES.iter().map(|p| format!("--property={p}")));
    args
}

fn arguments(client: &Client, private: &str, id: &str) -> Vec<String> {
    let Client {
        binary,
        profile,
        projects,
    } = client;
    let mut args = service(id);
    args.extend([
        format!("--property=BindReadOnlyPaths={binary}"),
        format!("--property=BindReadOnlyPaths={profile}"),
        format!("--property=BindPaths={private}:{projects}"),
    ]);
    args.extend(
        [
            "--",
            "/usr/bin/env",
            "-i",
            "HOME=/tmp",
            "TMPDIR=/tmp",
            "PATH=/usr/bin:/bin",
            "LANG=C.UTF-8",
            "DISABLE_AUTOUPDATER=1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
        ]
        .map(String::from),
    );
    args.push(format!("CLAUDE_CONFIG_DIR={profile}"));
    args.extend(
        [
            "/bin/sh",
            "-ec",
            CHECK,
            "interview",
            private,
            projects,
            binary,
        ]
        .map(String::from),
    );
    args.extend(OPTIONS.iter().copied().map(String::from));
    args.push(id.into());
    args
}

fn answer(stdout: &str, id: &str) -> Option<String> {
    let json: Value = serde_json::from_str(stdout).ok()?;
    if json.get("session_id")? != id
        || json.get("is_error")? != false
        || json.get("subtype")? != "success"
        || json.get("num_turns")? != 1
        || !json.get("permission_denials")?.as_array()?.is_empty()
    {
        return None;
    }
    let text: String = json
        .get("result")?
        .as_str()?
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    (!text.trim().is_empty()).then_some(text)
}

fn persisted(before: &[u8], after: &[u8], id: &str) -> Option<()> {
    let delta = after.strip_prefix(before)?;
    let mut answered = false;
    for line in delta.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let event: Value = serde_json::from_slice(line).ok()?;
        if event.get("type")? != "assistant" {
            continue;
        }
        if event.get("sessionId")? != id {
            return None;
        }
        for block in event.pointer("/message/content")?.as_array()? {
            match block.get("type")?.as_str()? {
                "text" => answered = true,
                "thinking" | "redacted_thinking" => {}
                _ => return None,
            }
        }
    }
    answered.then_some(())
}

pub(super) fn interview(
    state: &FilesPower,
    user: &str,
    source: &Source,
    question: &str,
) -> Result<String, String> {
    let id = &source.session;
    if !session_id(id) {
        return Err(INVALID.into());
    }
    let client = client(user, &source.config)?;
    let _lock = state
        .try_lock(&format!("interviews/{id}.lock"))
        .map_err(|_error| STORAGE)?
        .ok_or("interview busy")?;
    let private = state
        .ensure_subroot(&format!("interviews/{id}/projects"))
        .map_err(|_error| STORAGE)?;
    let path = private
        .to_str()
        .filter(|s| {
            safe_path(s, user)
                && !private.starts_with(&client.profile)
                && !private.starts_with(&client.projects)
        })
        .ok_or(STORAGE)?;
    let name = format!("{id}.jsonl");
    let history = files_for_dir(&private.join("-tmp"))?;
    let before = seed(&history, &name, original(&client.projects, &name)?)?;
    let args = arguments(&client, path, id);
    let power = granted_process(RUNNER, &args).map_err(|_error| UNAVAILABLE)?;
    let request = CommandRequest::new(RUNNER, args)
        .with_stdin(format!("Interview question: {question}\n"))
        .with_timeout(Duration::from_secs(110));
    let out = power.run_command(&request).map_err(|_error| UNAVAILABLE)?;
    if out.exit_code() != 0 {
        return Err(UNAVAILABLE.into());
    }
    let after = read_private(&history, &name, MAX_HISTORY).map_err(|_error| STORAGE)?;
    persisted(&before, &after, id)
        .and_then(|()| answer(out.stdout(), id))
        .ok_or_else(|| "no verified answer from the recorded session".into())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
