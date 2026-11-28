use telar_core::protocol::{CaseId, FactId};
use telar_core::seat::SeatId;
use telar_core::trail::{Attempt, MessageDelivery};

fn main() {
    let _ = MessageDelivery {
        case_id: CaseId::from_counter(1),
        message: FactId::from_counter(1),
        seat_id: SeatId::from_counter(1),
        attempt: Attempt::FIRST,
    };
}
