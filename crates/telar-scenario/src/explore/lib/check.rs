use super::world::Eng;

pub(super) fn replay_diff(live: &Eng, replayed: &Eng) -> Option<String> {
    let pairs = [
        (live.iter_snapshots().ne(replayed.iter_snapshots()), "cases"),
        (live.seats() != replayed.seats(), "seats"),
        (
            live.role_availability() != replayed.role_availability(),
            "role availability",
        ),
        (
            live.open_receipts() != replayed.open_receipts(),
            "open receipts",
        ),
        (
            live.extension_observations() != replayed.extension_observations(),
            "extension observations",
        ),
    ];
    if let Some((_, what)) = pairs.iter().find(|(differs, _)| *differs) {
        return Some(format!("{what} differ"));
    }
    for (case, _) in live.iter_snapshots() {
        if live.debts(case) != replayed.debts(case) {
            return Some(format!("debts of {case} differ"));
        }
        if live.case_awaited_checks(case) != replayed.case_awaited_checks(case) {
            return Some(format!("awaited checks of {case} differ"));
        }
    }
    let seats = live.seats().keys();
    seats
        .into_iter()
        .find(|s| live.seat_debts(s) != replayed.seat_debts(s))
        .map(|s| format!("debts of seat {s} differ"))
}
