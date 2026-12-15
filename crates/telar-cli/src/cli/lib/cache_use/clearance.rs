use super::super::conversation_requests::ConversationRequests;
use super::super::disk::canonical_seat_id;
use super::super::home::InstallationHome;
use super::super::host_runner::turn_identity::{
    GateInspection, inspect_seat_gate, is_paid_turn_settled, is_seat_ended_in_trail,
    seat_ended_and_idle,
};
use super::super::seat_state::read_seat_state_opt;
use super::super::turn_pool::TurnPool;
use super::DeferReason;
use telar_core::case::Engine;
use telar_core::seat::{SeatId, SeatRecord};
use telar_core::world::ManualClock;
use telar_std::host::seat_held_surface;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClearanceMode {
    UserAttempt,
    EndedSeatOwner,
}

pub(super) fn check_seat_cleared_readonly(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    pool: &TurnPool,
    seat: &SeatId,
    mode: ClearanceMode,
) -> Result<(), DeferReason> {
    if canonical_seat_id(seat.as_str()).as_ref() != Some(seat) {
        return Err(DeferReason::SeatNotSettled {
            seat: seat.as_str().to_owned(),
            detail: String::from("noncanonical seat id"),
        });
    }
    let Some(rec) = engine.seats().get(seat) else {
        return Err(DeferReason::MissingOwner(seat.as_str().to_owned()));
    };
    let name = seat.as_str();
    check_seat_liveness(engine, home, pool, (name, rec), mode)?;
    let Some(state) = read_seat_state_opt(home, name).map_err(DeferReason::Io)? else {
        return Err(DeferReason::LostSeatState(name.to_owned()));
    };
    map_gate_inspection(
        name,
        inspect_seat_gate((engine.store(), home), (seat, Some(rec), None), &state)
            .map_err(DeferReason::Io)?,
    )
}

pub(super) fn check_paid_turn_settled(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    seat: &SeatId,
    ordinal: u64,
) -> Result<(), DeferReason> {
    let name = seat.as_str();
    let Some(state) = read_seat_state_opt(home, name).map_err(DeferReason::Io)? else {
        return Err(DeferReason::LostSeatState(name.to_owned()));
    };
    let settled =
        is_paid_turn_settled(engine.store(), seat, &state, ordinal).map_err(|detail| {
            DeferReason::SeatNotSettled {
                seat: name.to_owned(),
                detail,
            }
        })?;
    if settled {
        Ok(())
    } else {
        Err(DeferReason::SeatNotSettled {
            seat: name.to_owned(),
            detail: format!("paid turn {ordinal} is not settled in committed trail history"),
        })
    }
}

fn check_seat_liveness(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    pool: &TurnPool,
    (name, rec): (&str, &SeatRecord),
    mode: ClearanceMode,
) -> Result<(), DeferReason> {
    if mode == ClearanceMode::EndedSeatOwner {
        if !is_seat_ended_in_trail(engine, name) {
            return Err(DeferReason::ActiveOwner(name.to_owned()));
        }
        if !seat_ended_and_idle(engine, pool, name) {
            return Err(DeferReason::SeatPoolActive(name.to_owned()));
        }
    }
    if pool.has_live_or_pending(name) {
        return Err(DeferReason::SeatPoolActive(name.to_owned()));
    }
    if seat_held_surface(rec).is_some()
        || home
            .read_seat_hold(name)
            .map_err(DeferReason::Io)?
            .is_some()
    {
        return Err(DeferReason::SeatHeld(name.to_owned()));
    }
    if ConversationRequests::for_home(home)
        .reserved(name)
        .map_err(DeferReason::Io)?
    {
        return Err(DeferReason::SeatReserved(name.to_owned()));
    }
    Ok(())
}

fn map_gate_inspection(name: &str, status: GateInspection) -> Result<(), DeferReason> {
    match status {
        GateInspection::Settled => Ok(()),
        GateInspection::HasLease => Err(DeferReason::SeatHasLease(name.to_owned())),
        GateInspection::NeedsRepair => Err(DeferReason::SeatNotSettled {
            seat: name.to_owned(),
            detail: String::from("seat has pending recovery or repair"),
        }),
        GateInspection::Unproven => Err(DeferReason::SeatNotSettled {
            seat: name.to_owned(),
            detail: String::from("seat exit is unproven"),
        }),
        GateInspection::Staged => Err(DeferReason::SeatNotSettled {
            seat: name.to_owned(),
            detail: String::from("seat has a staged completion"),
        }),
        GateInspection::Conflict(detail) => Err(DeferReason::SeatNotSettled {
            seat: name.to_owned(),
            detail,
        }),
    }
}
