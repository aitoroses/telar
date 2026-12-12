use super::runner::{HeldRef, fit_holder_to_budget, is_retained_trail_entry};
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::NonEmptyString;
use telar_core::seat::{SeatHolder, SeatId, SeatRecord};
use telar_core::trail::TrailStore;
use telar_core::world::Clock;

pub(super) const HELD_KEY: &str = "held";

#[must_use]
pub fn seat_held_surface(seat: &SeatRecord) -> Option<&str> {
    seat.holder()
        .iter()
        .find_map(|(k, v)| (k.as_str() == HELD_KEY).then_some(v.as_str()))
}

pub fn set_seat_held<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    surface: Option<&str>,
) -> Result<HeldRef, EngineError> {
    set_reserved_key(engine, seat_id, HELD_KEY, surface)
}

pub(super) fn set_reserved_key<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    key: &str,
    value: Option<&str>,
) -> Result<HeldRef, EngineError> {
    let Some(seat) = engine.seats().get(seat_id) else {
        return Err(EngineError::UnknownSeat {
            seat_id: seat_id.as_str().to_owned(),
        });
    };
    let mut holder: SeatHolder = seat
        .holder()
        .iter()
        .filter(|(k, v)| is_retained_trail_entry(k.as_str(), v.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Ok(key) = NonEmptyString::new(key) else {
        return Ok(HeldRef::default());
    };
    match value.and_then(|v| NonEmptyString::new(v).ok()) {
        Some(value) => holder.insert(key, value),
        None => holder.remove(&key),
    };
    let fitted = fit_holder_to_budget(seat, holder, seat.identity().cloned())
        .map_err(|reason| EngineError::InvalidSeatBinding { reason })?;
    let entries = engine.hold_seat(seat_id, fitted.holder, fitted.identity)?;
    Ok(HeldRef {
        entries,
        spilled: fitted.delta.spilled,
    })
}
