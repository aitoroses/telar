use super::config::load_installation_name_from_cwd;
use super::home::{CliEnv, InstallationHome, TRAIL_FILE};
use super::refusal::{cli_refusal, render_refusal};
use super::{Streams, default_evaluators, default_validators};
use std::io::{self, Write};
use telar_core::case::{Refusal, replay_from_store_with};
use telar_powers::files::FilesError;
use telar_powers::process::ExitCode;
use telar_store::sqlite::SqliteTrailStore;

const FIX: &str = "Run telar replay where telar.config.ts is, or with TELAR_SEAT set.";

pub(super) fn cmd_replay<O: Write, E: Write>(
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match replay_home(cli_env) {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

fn replay_home(cli_env: &CliEnv) -> Result<String, Refusal> {
    let failed = |message: String| cli_refusal("REPLAY_FAILED", message, FIX);
    let installation = match cli_env.seat_address().map_err(failed)? {
        Some(addr) => addr.installation,
        None => load_installation_name_from_cwd().map_err(failed)?,
    };
    let home = InstallationHome::resolve(&installation, cli_env).map_err(failed)?;
    let path = home.trail_path_str().map_err(failed)?;
    let files = home.share_files().map_err(failed)?;
    let db = match files.open_existing_sqlite(TRAIL_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. }) => {
            return Err(cli_refusal(
                "NO_TRAIL",
                format!("{path} does not exist"),
                "Run telar host first.",
            ));
        }
        Err(err) => return Err(failed(format!("{path}: {err}"))),
    };
    let store = SqliteTrailStore::open_existing_granted(db)
        .map_err(|err| failed(format!("{path}: {err}")))?;
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|err| failed(format!("{path}: {err}")))?;
    Ok(format!(
        "REPLAY_OK {installation} ({path}): {} cases, {} entries",
        world.cases().len(),
        world.entries().len()
    ))
}
