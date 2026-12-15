use super::{Binding, Decoder, ENTRY, TurnBudget, ValidateStep, WireDirection, WireValidateJob};
use serde_json::json;

fn register(id: u64, n: usize) -> WireValidateJob {
    let binding = Binding {
        instance: "acme".to_owned(),
        surface: "acme/surface/chat/1".to_owned(),
        seat: "s-000001".to_owned(),
        generation: "gen-1".to_owned(),
    };
    let frame = json!({
        "kind": "register", "format": "telar.conversation/1",
        "seat": binding.seat, "instance": binding.instance, "generation": binding.generation,
        "surface": binding.surface, "requestId": "x".repeat(n)
    });
    WireValidateJob::new(id, frame.to_string(), binding, WireDirection::ClientToHost)
}

#[test]
fn lost_push_and_drop_replies_keep_ownership_until_confirmed() {
    let entry = ENTRY.replace(
        "BUFS.set(id, next);",
        "BUFS.set(id, next); throw new Error('x'.repeat(100000));",
    );
    let mut decoder = Decoder::load_entry(&entry).unwrap();
    for cycle in 1..=66 {
        let mut job = register(cycle, 300_000);
        let mut turn = TurnBudget::fresh();
        let reply = decoder.step_validate(&mut job, &mut turn);
        assert!(matches!(reply, ValidateStep::Err(_)));
        assert_eq!(decoder.pending_drops.len(), 1, "lost ownership at {cycle}");
        assert_eq!(decoder.step_owner_drops(7, &mut TurnBudget::fresh()), 1);
        assert!(decoder.pending_drops.is_empty());
    }
    let mut fresh = register(67, 16);
    assert!(matches!(
        decoder.step_validate(&mut fresh, &mut TurnBudget::fresh()),
        ValidateStep::Ok(_)
    ));
}
