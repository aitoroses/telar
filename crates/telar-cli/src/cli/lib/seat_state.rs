use super::home::{InstallationHome, files_for_dir, state_err};
use core::cell::RefCell;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use telar_powers::files::{FilesError, HeldLock};
use telar_std::host::SeatRunnerState;

const SEAT_BUSY: &str = "SEAT_BUSY";

pub(super) fn is_seat_busy(err: &str) -> bool {
    err.starts_with(SEAT_BUSY)
}

pub(super) fn is_seat_local(err: &str) -> bool {
    is_seat_busy(err)
        || err.starts_with("STATE_ERROR: invalid seat state")
        || err.starts_with("STATE_ERROR: unreadable seat state")
        || err.starts_with("COMPLETION_CONFLICT")
        || err.starts_with("REQUESTS_BLOCKED")
}

pub(super) fn deferred(err: &mut impl Write, seat: &str, e: &str) {
    drop(writeln!(err, "seat {seat}: {e}"));
}

pub(super) fn report_seat_failure(err: &mut impl Write, seat: &str, e: &str) -> Result<(), String> {
    if is_seat_local(e) {
        deferred(err, seat, e);
        return Ok(());
    }
    writeln!(err, "seat {seat}: {e}").map_err(|w| w.to_string())
}

thread_local!(static HELD: RefCell<BTreeSet<PathBuf>> = const { RefCell::new(BTreeSet::new()) });

pub(super) struct SeatGuard(Option<(HeldLock, PathBuf)>);

impl Drop for SeatGuard {
    fn drop(&mut self) {
        if let Some((_, key)) = &self.0 {
            HELD.with_borrow_mut(|held| held.remove(key));
        }
    }
}

pub(super) fn guard_seat(home: &InstallationHome, seat: &str) -> Result<SeatGuard, String> {
    guard_seat_in(&home.state_dir, seat)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(super) fn held_seats_in(state_dir: &Path) -> BTreeSet<String> {
    let prefix = state_dir.join("seats");
    HELD.with_borrow(|held| {
        held.iter()
            .filter_map(|path| path.strip_prefix(&prefix).ok())
            .filter_map(|rel| rel.to_str())
            .filter_map(|name| name.strip_suffix(".lock"))
            .map(ToOwned::to_owned)
            .collect()
    })
}

pub(super) fn guard_seat_in(state_dir: &Path, seat: &str) -> Result<SeatGuard, String> {
    let (lock, state) = (format!("seats/{seat}.lock"), files_for_dir(state_dir)?);
    let key = state_dir.join(&lock);
    if HELD.with_borrow(|held| held.contains(&key)) {
        return Ok(SeatGuard(None));
    }
    state.ensure_root().map_err(state_err)?;
    let held = state.try_lock(&lock).map_err(state_err)?.ok_or_else(|| {
        format!("{SEAT_BUSY}: an earlier turn is still writing the state of {seat}; retrying on the next pass")
    })?;
    HELD.with_borrow_mut(|h| h.insert(key.clone()));
    Ok(SeatGuard(Some((held, key))))
}

pub(super) fn read_seat_state_opt(
    home: &InstallationHome,
    seat: &str,
) -> Result<Option<SeatRunnerState>, String> {
    let state = home.state_files()?;
    let rel = format!("seats/{seat}.json");
    match state.read_to_string(&rel) {
        Ok(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| format!("STATE_ERROR: invalid seat state {rel}: {e}")),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(_) => Err(format!("STATE_ERROR: unreadable seat state {rel}")),
    }
}

pub(super) fn read_held(
    home: &InstallationHome,
    seat: &str,
) -> Result<(SeatGuard, SeatRunnerState), String> {
    let guard = guard_seat(home, seat)?;
    Ok((guard, home.read_seat_state(seat)?))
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
    let _held = guard_seat(home, seat)?;
    let state = home.state_files()?;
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
    let removed = state.remove_file(&format!("seats/{seat}.json"));
    let removed = removed.and_then(|_| state.remove_file(&format!("seats/{seat}.lock")));
    removed.map(drop).map_err(state_err)
}
