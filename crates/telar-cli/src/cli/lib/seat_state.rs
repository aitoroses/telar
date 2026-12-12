use super::home::{InstallationHome, state_err};
use telar_std::host::SeatRunnerState;

pub(super) fn write_seat_state(
    home: &InstallationHome,
    seat: &str,
    local: &SeatRunnerState,
) -> Result<(), String> {
    write_seat_state_while(home, seat, local, || Ok(()))
}

pub(super) fn write_seat_state_while(
    home: &InstallationHome,
    seat: &str,
    local: &SeatRunnerState,
    still_owned: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let state = home.state_files()?;
    state.ensure_root().map_err(state_err)?;
    let _held = state
        .lock(&format!("seats/{seat}.lock"))
        .map_err(state_err)?;
    still_owned()?;
    let rel = format!("seats/{seat}.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(local).map_err(|e| e.to_string())?
    );
    state.replace_string(&rel, &text).map_err(state_err)
}

pub(super) fn remove_seat_state(home: &InstallationHome, seat: &str) -> Result<(), String> {
    let state = home.state_files()?;
    let file = format!("seats/{seat}.json");
    if !state.probe_exists(&file).map_err(state_err)? {
        return Ok(());
    }
    let lock = format!("seats/{seat}.lock");
    let held = state.lock(&lock).map_err(state_err)?;
    let removed = state
        .remove_file(&file)
        .and_then(|_| state.remove_file(&lock));
    drop(held);
    removed.map(drop).map_err(state_err)
}
