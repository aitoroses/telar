mod lib;

pub use self::lib::{
    ActiveSeat, EligibleSeat, SeatBinding, SeatError, SeatId, SeatPhase, SeatRecord, SeatView,
    ValidatedSeatBinding, ViewCaseNode, ViewKind, ViewPolicy, compute_seat_view, is_seat_eligible,
    seat_eligible_for_case,
};
