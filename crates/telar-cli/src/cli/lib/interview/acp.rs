use super::super::acp_client::interview_session;
use super::super::home::files_for_dir;
use super::Source;
use super::adapters::resolve;
use super::isolation::{MAX_HISTORY, RUNNER, STORAGE, Sandbox, safe_path};
use super::isolation::{history, stage};
use std::path::Path;
use telar_core::protocol::{sha256_bytes_hex, sha256_hex};
use telar_powers::files::{FilesError, FilesPower, read_private, replace_private};
use telar_powers::process::StdioRequest;

#[cfg(test)]
#[path = "acp_test.rs"]
mod tests;

fn continuation(store: &FilesPower, original: Vec<u8>, binding: &str) -> Result<Vec<u8>, String> {
    match read_private(store, "source", 64) {
        Ok(hash) if hash == binding.as_bytes() => {}
        Err(FilesError::NotFound { .. }) => {
            if !matches!(
                read_private(store, "history", MAX_HISTORY),
                Err(FilesError::NotFound { .. })
            ) {
                return Err(STORAGE.into());
            }
            replace_private(store, "source", binding.as_bytes()).map_err(|_error| STORAGE)?;
        }
        _ => return Err("interview source changed".into()),
    }
    match read_private(store, "history", MAX_HISTORY) {
        Ok(bytes) if !bytes.is_empty() => Ok(bytes),
        Err(FilesError::NotFound { .. }) => Ok(original),
        _ => Err(STORAGE.into()),
    }
}

fn staged(
    store: &FilesPower,
    root: &str,
    file: &str,
    ask: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let original = history(root, file)?;
    let digest = sha256_bytes_hex(&original);
    let before = continuation(store, original, &digest)?;
    let (answer, after) = stage(store, file, &before, ask)?;
    if answer
        .trim_start_matches(['⚠', '\u{fe0f}', ' ', '\n'])
        .starts_with("Individual quota reached")
    {
        return Err("provider quota reached".into());
    }
    if before == after || sha256_bytes_hex(&history(root, file)?) != digest {
        return Err("could not verify a private continuation".into());
    }
    replace_private(store, "history", &after).map_err(|_error| STORAGE)?;
    Ok(answer)
}

pub(super) fn interview(
    state: &FilesPower,
    user: &str,
    source: &Source,
    question: &str,
) -> Result<String, String> {
    let id = &source.session;
    let adapter = resolve(user, &source.config, id)?;
    let key = sha256_hex(&format!("{}\0{id}", source.profile));
    let _lock = state
        .try_lock(&format!("interviews/{key}.lock"))
        .map_err(|_error| STORAGE)?
        .ok_or("interview busy")?;
    let store = files_for_dir(
        &state
            .ensure_subroot("interviews")
            .map_err(|_error| STORAGE)?
            .join(&key),
    )?;
    staged(&store, &adapter.root, &adapter.file, |private| {
        if !safe_path(private, user) || Path::new(private).starts_with(&adapter.root) {
            return Err(STORAGE.into());
        }
        let sandbox = Sandbox {
            id: &key,
            private,
            destination: &adapter.destination,
            read_only: adapter.read_only,
            env: adapter.env,
            command: adapter.command,
        };
        let request = StdioRequest {
            executable: RUNNER.into(),
            args: sandbox.arguments(),
            env: Vec::new(),
            cwd: Some("/tmp".into()),
        };
        interview_session(&request, id, question)
    })
}
