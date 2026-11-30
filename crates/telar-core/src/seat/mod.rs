mod lib;

pub use self::lib::{
    ActiveSeat, EligibleSeat, LEGACY_SCOPE_FIELD, Lineage, SeatError, SeatHolder, SeatId, SeatKey,
    SeatLabels, SeatPhase, SeatRecord, SeatView, SeatingCase, ValidatedSeatKey, ViewCaseNode,
    ViewKind, ViewPolicy, compute_seat_view, seat_eligible_for_case,
};
