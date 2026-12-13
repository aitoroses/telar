use super::home::{InstallationHome, state_err};
use std::io::Write;
use telar_powers::files::{FilesPower, HeldLock};
use telar_std::host::SeatRunnerState;

const SEAT_BUSY: &str = "SEAT_BUSY";

pub(super) fn is_seat_busy(err: &str) -> bool {
    err.starts_with(SEAT_BUSY)
}

pub(super) fn deferred(err: &mut impl Write, seat: &str, e: &str) -> Result<(), String> {
    writeln!(err, "seat {seat}: {e}").map_err(|e| e.to_string())
}

fn hold_seat(state: &FilesPower, seat: &str) -> Result<(HeldLock, String), String> {
    let lock = format!("seats/{seat}.lock");
    let held = state.try_lock(&lock).map_err(state_err)?;
    let held = held.ok_or_else(|| {
        format!("{SEAT_BUSY}: an earlier turn is still writing the state of {seat}; retrying on the next pass")
    })?;
    Ok((held, lock))
}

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
    let _held = hold_seat(&state, seat)?;
    still_owned()?;
    let rel = format!("seats/{seat}.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(local).map_err(|e| e.to_string())?
    );
    state.replace_string(&rel, &text).map_err(state_err)
}

pub(super) fn with_seat_held(
    home: &InstallationHome,
    seat: &str,
    remove: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let state = home.state_files()?;
    state.ensure_root().map_err(state_err)?;
    let (held, lock) = hold_seat(&state, seat)?;
    let removed = remove().and_then(|()| state.remove_file(&lock).map(drop).map_err(state_err));
    drop(held);
    removed
}

pub(super) fn clean_seat(home: &InstallationHome, seat: &str) -> Result<(), String> {
    with_seat_held(home, seat, || home.clean_seat_private_state(seat))
}

pub(super) fn remove_seat_state(home: &InstallationHome, seat: &str) -> Result<(), String> {
    let state = home.state_files()?;
    let removed = state.remove_file(&format!("seats/{seat}.json"));
    removed.map(drop).map_err(state_err)
}
