use super::conversation_requests::ConversationRequests;
use super::draft::{OpenedTrail, engine_err};
use super::home::{InstallationHome, state_err};
use super::seat_state::{is_seat_local, write_seat_state};
use super::turn_completion::has_slot;
use super::turn_pool::{CancelReason, TurnPool};
use core::slice;
use serde::{Deserialize, Serialize};
use telar_core::protocol::CasesSpec;
use telar_core::seat::{SeatId, SeatKey, SeatRecord};
use telar_core::world::Clock;
use telar_powers::files::FilesError;
use telar_powers::process::is_pid_alive;
use telar_std::host::{RunnerState, SeatRunnerState, TurnRecord, seat_held_surface, set_seat_held};
use telar_view::doc::StatusHeldDoc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SeatHoldFile {
    pub pid: u32,
    pub force: bool,
    pub requested_at_ms: i64,
    pub attached_at_ms: Option<i64>,
    pub child_pid: Option<u32>,
}

impl SeatHoldFile {
    pub(super) fn holder_alive(&self) -> bool {
        is_pid_alive(self.pid) || self.child_pid.is_some_and(is_pid_alive)
    }
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "the file-size ratchet keeps the hold file beside the hold it proves"
)]
impl InstallationHome {
    pub(super) fn read_seat_hold(&self, seat: &str) -> Result<Option<SeatHoldFile>, String> {
        let raw = self.state_files()?;
        match raw.read_to_string(&format!("holds/{seat}.json")) {
            Ok(raw) => serde_json::from_str(&raw).map(Some).map_err(state_err),
            Err(FilesError::NotFound { .. }) => Ok(None),
            Err(err) => Err(state_err(err)),
        }
    }

    pub(super) fn write_seat_hold(&self, seat: &str, hold: &SeatHoldFile) -> Result<(), String> {
        let text = serde_json::to_string_pretty(hold).map_err(state_err)?;
        self.state_files()?
            .replace_string(&format!("holds/{seat}.json"), &format!("{text}\n"))
            .map_err(state_err)
    }

    pub(super) fn read_hold_ready(&self, seat: &str) -> Result<Option<u32>, String> {
        match self
            .state_files()?
            .read_to_string(&format!("holds/{seat}.ready"))
        {
            Ok(raw) => Ok(raw.trim().parse().ok()),
            Err(FilesError::NotFound { .. }) => Ok(None),
            Err(err) => Err(state_err(err)),
        }
    }

    pub(super) fn remove_seat_hold(&self, seat: &str) -> Result<(), String> {
        let files = self.state_files()?;
        for rel in [format!("holds/{seat}.json"), format!("holds/{seat}.ready")] {
            files.remove_file(&rel).map_err(state_err)?;
        }
        Ok(())
    }
}

pub(super) fn with_trail<T>(
    t: &mut OpenedTrail,
    cs: &CasesSpec,
    f: impl FnOnce(&mut OpenedTrail) -> Result<T, String>,
) -> Result<T, String> {
    t.begin_write()?;
    let res = t.sync_from_store(slice::from_ref(cs)).and_then(|()| f(t));
    res.and_then(|v| t.commit().map(|()| v))
        .inspect_err(|_| t.rollback())
}

pub(super) fn live_seat_hold(
    t: &mut OpenedTrail,
    h: &InstallationHome,
    sid: &SeatId,
) -> Result<Option<String>, String> {
    let seat = t.engine.seats().get(sid);
    let Some(surface) = seat.and_then(seat_held_surface).map(str::to_owned) else {
        return Ok(None);
    };
    if h.read_seat_hold(sid.as_str())?
        .is_some_and(|f| f.holder_alive())
    {
        return Ok(Some(surface));
    }
    set_seat_held(&mut t.engine, sid, None).map_err(|e| engine_err(&e))?;
    h.remove_seat_hold(sid.as_str())?;
    Ok(None)
}

pub(super) fn is_seat_held(
    t: &mut OpenedTrail,
    (cs, h, seat): (&CasesSpec, &InstallationHome, &str),
) -> Result<bool, String> {
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    with_trail(t, cs, |tr| live_seat_hold(tr, h, &sid)).map(|held| held.is_some())
}

pub(super) fn mark_working_unless_held(
    t: &mut OpenedTrail,
    (cs, h, seat): (&CasesSpec, &InstallationHome, &str),
    (state, cases, rec): (&mut SeatRunnerState, Vec<String>, &TurnRecord),
) -> Result<bool, String> {
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    with_trail(t, cs, |tr| {
        let free = live_seat_hold(tr, h, &sid)?.is_none()
            && !ConversationRequests::for_home(h).reserved(seat)?;
        if free {
            (state.last_state, state.in_flight_cases) = (RunnerState::Working, cases);
            write_seat_state(h, seat, state)?;
            h.write_turn(rec)?;
        }
        Ok(free)
    })
}

pub(super) fn claim_seat_hold(
    t: &mut OpenedTrail,
    (cs, h, sid): (&CasesSpec, &InstallationHome, &SeatId),
    (hold, surface): (&SeatHoldFile, &str),
) -> Result<(), String> {
    with_trail(t, cs, |tr| {
        if has_slot(h, sid.as_str())? {
            return Err(format!("ATTACH_BLOCKED: {sid} has a completion record"));
        }
        if ConversationRequests::for_home(h).reserved(sid.as_str())? {
            return Err(format!("ATTACH_BLOCKED: {sid} has a conversation request"));
        }
        if let Some(by) = live_seat_hold(tr, h, sid)? {
            return Err(format!("SEAT_HELD: {sid} is held by {by}"));
        }
        h.write_seat_hold(sid.as_str(), hold)?;
        set_seat_held(&mut tr.engine, sid, Some(surface)).map_err(|e| engine_err(&e))
    })
    .map(drop)
}

pub(super) fn release_seat_hold(
    t: &mut OpenedTrail,
    (cs, h, sid): (&CasesSpec, &InstallationHome, &SeatId),
    (owner_pid, wall): (u32, &dyn Clock),
) -> Result<(), String> {
    let owns = || {
        Ok::<_, String>(
            h.read_seat_hold(sid.as_str())?
                .is_some_and(|f| f.pid == owner_pid),
        )
    };
    let released = with_trail(t, cs, |tr| {
        let owned = owns()?;
        if owned {
            tr.advance_to_wall(wall, None);
            set_seat_held(&mut tr.engine, sid, None).map_err(|e| engine_err(&e))?;
        }
        Ok(owned)
    })?;
    if !released {
        return Ok(());
    }
    with_trail(t, cs, |_| {
        if owns()? {
            h.remove_seat_hold(sid.as_str())?;
        }
        Ok(())
    })
}

pub(super) fn sweep_seat_holds(
    t: &mut OpenedTrail,
    (cs, h, settled): (&CasesSpec, &InstallationHome, bool),
    (turns, withheld): (&mut TurnPool, &Withheld<'_>),
) -> Result<(), String> {
    t.sync_from_store(slice::from_ref(cs))?;
    let seats = t.engine.seats().iter();
    let held: Vec<SeatId> = seats
        .filter_map(|(id, r)| seat_held_surface(r).map(|_| id.clone()))
        .collect();
    for sid in held {
        match sweep_seat_hold(t, (cs, h, settled), (turns, withheld), &sid) {
            Err(e) if !is_seat_local(&e) => return Err(e),
            Ok(()) | Err(_) => {}
        }
    }
    Ok(())
}

type Withheld<'a> = dyn Fn(&str) -> Result<bool, String> + 'a;

fn sweep_seat_hold(
    t: &mut OpenedTrail,
    (cs, h, settled): (&CasesSpec, &InstallationHome, bool),
    (turns, withheld): (&mut TurnPool, &Withheld<'_>),
    sid: &SeatId,
) -> Result<(), String> {
    let (seat, busy) = (sid.as_str(), turns.contains(sid.as_str()));
    let holder = h.read_seat_hold(seat)?.filter(SeatHoldFile::holder_alive);
    if holder.is_some() && !busy {
        turns.park(seat)?;
    }
    match holder {
        Some(f) if busy && f.force => drop(turns.cancel(seat, CancelReason::Attach)),
        Some(f) if busy || !settled || h.read_hold_ready(seat)? == Some(f.pid) => {}
        Some(_) if withheld(seat)? => {}
        None if has_slot(h, seat).unwrap_or(true) => {}
        _ => with_trail(t, cs, |tr| match live_seat_hold(tr, h, sid)? {
            Some(_) => mark_hold_ready(h, seat),
            None => Ok(()),
        })?,
    }
    Ok(())
}

fn mark_hold_ready(h: &InstallationHome, seat: &str) -> Result<(), String> {
    let Some(f) = h.read_seat_hold(seat)? else {
        return Ok(());
    };
    let ready = (format!("holds/{seat}.ready"), f.pid.to_string());
    h.state_files()?
        .replace_string(&ready.0, &ready.1)
        .map_err(state_err)
}

pub(super) fn held_seat_docs<'a>(
    seats: impl Iterator<Item = &'a SeatRecord>,
) -> Vec<StatusHeldDoc> {
    seats
        .filter(|r| r.as_active().is_some())
        .filter_map(|r| {
            Some(StatusHeldDoc {
                role: r.role().as_str().to_owned(),
                case: seat_case_id(r),
                surface: seat_held_surface(r)?.to_owned(),
            })
        })
        .collect()
}

pub(super) fn seat_case_id(rec: &SeatRecord) -> Option<String> {
    match rec.binding() {
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => {
            Some(case_id.as_str().to_owned())
        }
        SeatKey::All | SeatKey::Field { .. } => None,
    }
}
