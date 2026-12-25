use super::super::attach_transcript::{Transcript, physical_dir};
use super::super::home::files_for_dir;
use super::super::host_runner::granted_process;
use super::isolation::{
    INVALID, MAX_HISTORY, RUNNER, STORAGE, Sandbox, safe_path, session_id, stage,
};
use super::{Answer, Source};
use core::time::Duration;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use telar_core::protocol::{JsonInteger, parse_exact_json};
use telar_powers::files::{FilesError, FilesPower, read_private, replace_private};
use telar_powers::process::CommandRequest;

const UNAVAILABLE: &str =
    "requires an isolated Linux user service and a signed-in Claude project profile";
struct Client {
    binary: String,
    profile: String,
    projects: String,
}

fn client(user: &str, config: &Value) -> Result<Client, String> {
    if config.get("transcriptLayout") != Some(&json!("claude-project"))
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

fn arguments(client: &Client, private: &str, id: &str) -> Vec<String> {
    let Client {
        binary,
        profile,
        projects,
    } = client;
    let mut command = vec![binary.clone()];
    command.extend(OPTIONS.iter().copied().map(String::from));
    command.push(id.into());
    Sandbox {
        id,
        private,
        destination: projects,
        read_only: vec![binary.clone(), profile.clone()],
        env: vec![
            "DISABLE_AUTOUPDATER=1".into(),
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1".into(),
            format!("CLAUDE_CONFIG_DIR={profile}"),
        ],
        command,
    }
    .arguments()
}

fn answer(json: &Value, id: &str) -> Option<Answer> {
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
    (!text.trim().is_empty()).then_some(Answer {
        recollection: text,
        usd: None,
    })
}

fn response(exit: i32, stdout: &str, id: &str) -> Result<Answer, String> {
    let json: Value = serde_json::from_str(stdout).unwrap_or(Value::Null);
    if json.get("session_id").and_then(Value::as_str) == Some(id)
        && json.get("is_error") == Some(&Value::Bool(true))
    {
        let message = match json.get("subtype").and_then(Value::as_str) {
            Some("error_max_budget_usd") => "interview client budget reached",
            Some("error_max_turns") => "interview turn limit reached",
            _ => match parse_exact_json(stdout)
                .ok()
                .and_then(|v| v.get("api_error_status").and_then(JsonInteger::from_exact))
                .and_then(JsonInteger::to_u64)
            {
                Some(401) => "interview provider rejected authentication",
                Some(429) => "interview provider rate limited the request",
                _ => "interview client reported an error",
            },
        };
        return Err(message.into());
    }
    if exit != 0 {
        return Err("isolated interview client exited unsuccessfully".into());
    }
    answer(&json, id).ok_or_else(|| "no verified answer from the recorded session".into())
}

#[derive(Deserialize, PartialEq, Eq)]
struct MessageUsage {
    id: String,
    model: String,
    usage: Counts,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Counts {
    input_tokens: u32,
    output_tokens: u32,
    cache_read_input_tokens: u32,
    cache_creation_input_tokens: u32,
    cache_creation: Option<Writes>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Writes {
    ephemeral_5m_input_tokens: u32,
    ephemeral_1h_input_tokens: u32,
}

impl MessageUsage {
    fn price(&self, cfg: &Value) -> Option<f64> {
        if self.id.is_empty() || self.model.is_empty() {
            return None;
        }
        let rates = cfg.get("pricing")?.get(&self.model)?.as_object()?;
        let u = &self.usage;
        let (short, long) = u.cache_creation.as_ref().map_or((0, 0), |w| {
            (w.ephemeral_5m_input_tokens, w.ephemeral_1h_input_tokens)
        });
        if short.checked_add(long)? != u.cache_creation_input_tokens {
            return None;
        }
        let mut cost = 0.0;
        for (field, tokens) in [
            ("input", u.input_tokens),
            ("output", u.output_tokens),
            ("cacheRead", u.cache_read_input_tokens),
            ("cacheWrite", short),
            ("cacheWrite1h", long),
        ] {
            if tokens > 0 {
                let rate = rates.get(field)?.as_f64().filter(|n| *n >= 0.0)?;
                cost = f64::from(tokens).mul_add(rate, cost);
            }
        }
        cost.is_finite().then_some(cost / 1e6)
    }
}

fn persisted(
    before: &[u8],
    after: &[u8],
    id: &str,
    cfg: &Value,
    mut reply: Answer,
) -> Option<Answer> {
    let delta = after.strip_prefix(before)?;
    let mut answered = false;
    let mut usage = None;
    let mut consistent = true;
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
        let fragment = MessageUsage::deserialize(event.get("message")?).ok();
        consistent &= fragment.is_some() && (usage.is_none() || usage == fragment);
        usage = fragment;
    }
    reply.usd = usage.filter(|_| consistent).and_then(|m| m.price(cfg));
    answered.then_some(reply)
}

pub(super) fn interview(
    state: &FilesPower,
    user: &str,
    source: &Source,
    question: &str,
) -> Result<Answer, String> {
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
    private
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
    let (reply, after) = stage(&history, &format!("-tmp/{name}"), &before, |path| {
        let args = arguments(&client, path, id);
        let power = granted_process(RUNNER, &args).map_err(|_error| UNAVAILABLE)?;
        let request = CommandRequest::new(RUNNER, args)
            .with_stdin(format!("Interview question: {question}\n"))
            .with_timeout(Duration::from_secs(110));
        let out = power.run_command(&request).map_err(|_error| UNAVAILABLE)?;
        response(out.exit_code(), out.stdout(), id)
    })?;
    let reply = persisted(&before, &after, id, &source.config, reply)
        .ok_or("no verified answer from the recorded session")?;
    replace_private(&history, &name, &after).map_err(|_error| STORAGE)?;
    Ok(reply)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
