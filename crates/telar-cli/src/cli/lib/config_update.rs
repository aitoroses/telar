use super::Streams;
use super::config_modules::{collect_modules, lock_for, pinned_imports};
use super::config_types::write_editor_types;
use super::configuration::{ConfigFailure, check_refusal, refused};
use super::home::files_for_dir;
use super::installation::{CONFIG, LOCK, locked_hashes};
use super::refusal::cli_refusal;
use super::sdk::TYPES_DIR;
use std::io::{self, Write};
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;
use telar_powers::files::FilesError;
use telar_powers::process::ExitCode;

pub(super) fn cmd_update(
    dir: &Path,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match update(dir) {
        Ok(lines) => {
            for line in lines {
                writeln!(streams.out, "{line}")?;
            }
            writeln!(streams.out, "UPDATED {LOCK}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => refused(streams.err, &check_refusal(failure)),
    }
}

fn update(dir: &Path) -> Result<Vec<String>, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let text = match files.read_to_string(CONFIG) {
        Ok(text) => text,
        Err(FilesError::NotFound { .. }) => {
            return Err(ConfigFailure::Refused(cli_refusal(
                "CONFIG_NOT_FOUND",
                format!("{CONFIG} is missing"),
                "run telar init <installation>",
            )));
        }
        Err(err) => return Err(format!("{CONFIG}: {err}").into()),
    };
    let collected = collect_modules(dir, &text)?;
    let runtime: Vec<String> = collected
        .iter()
        .filter(|(_, module)| module.runtime)
        .map(|(source, _)| source.clone())
        .collect();
    let pinned = pinned_imports(&collected, &runtime);
    let lock = lock_for(&pinned)?;
    let previous = locked_hashes(dir);
    let lines = pinned
        .iter()
        .map(|item| {
            let now = sha256_bytes_hex(&item.bytes);
            match previous.get(&item.source) {
                Some(was) if *was == now => format!("{} {now}", item.source),
                Some(was) => format!("{} {was} -> {now}", item.source),
                None => format!("{} new {now}", item.source),
            }
        })
        .collect();
    files
        .replace_string(LOCK, &lock)
        .map_err(|err| err.to_string())?;
    if files.exists(TYPES_DIR).map_err(|err| err.to_string())? {
        write_editor_types(&files, collected.keys().map(String::as_str))?;
    }
    Ok(lines)
}
