use super::super::conversation_budget::observe;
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
    let entry = entry.replace("const BUFS", "let missed = false; const BUFS")
        .replace("export const dropBuf = id => {", "export const dropBuf = id => { if (!missed) { missed=true; BUFS.delete(id); throw Error('lost'); } missed=false;");
    let mut decoder = Decoder::load_entry(&entry).unwrap();
    for cycle in 1..=66 {
        let mut job = register(cycle, 300_000);
        let mut turn = TurnBudget::fresh();
        observe::reset();
        let reply = decoder.step_validate(7, &mut job, &mut turn);
        assert!(matches!(reply, ValidateStep::Err(_)));
        assert_eq!(decoder.pending_drops.len(), 1, "lost ownership at {cycle}");
        assert_eq!(turn.encode_rem(), 0);
        assert_eq!(observe::seat_bytes("_unscoped").encode, 262_144 - 4);
        assert_eq!(decoder.step_owner_drops(7, &mut turn), 0);
        assert_eq!(decoder.step_owner_drops(9, &mut TurnBudget::fresh()), 0);
        assert_eq!(decoder.step_owner_drops(7, &mut TurnBudget::fresh()), 1);
        assert_eq!(decoder.pending_drops.len(), 1);
        assert_eq!(decoder.step_owner_drops(7, &mut TurnBudget::fresh()), 1);
        assert!(decoder.pending_drops.is_empty());
    }
    let mut fresh = register(67, 16);
    assert!(matches!(
        decoder.step_validate(7, &mut fresh, &mut TurnBudget::fresh()),
        ValidateStep::Ok(_)
    ));
}

#[test]
fn unknown_final_status_retires_the_existing_prefix_without_recharging() {
    let entry = ENTRY.replace(
        "  BUFS.delete(id);\n  const binding",
        "  if (id === 1n) return 'x'.repeat(100000); BUFS.delete(id);\n  const binding",
    );
    let mut decoder = Decoder::load_entry(&entry).unwrap();
    let mut job = register(1, 300_000);
    let mut first = TurnBudget::fresh();
    assert!(matches!(
        decoder.step_validate(7, &mut job, &mut first),
        ValidateStep::Pending
    ));
    assert_eq!(first.encode_rem(), 0);
    observe::reset();
    let mut second = TurnBudget::fresh();
    assert!(matches!(
        decoder.step_validate(7, &mut job, &mut second),
        ValidateStep::Err("INVALID_FRAME")
    ));
    assert_eq!(decoder.pending_drops.len(), 1);
    let measured = observe::seat_bytes("_unscoped").encode;
    assert_eq!(
        measured
            .saturating_add(4)
            .saturating_add(second.encode_rem()),
        262_144
    );
    assert_eq!(decoder.step_owner_drops(7, &mut second), 1);
    assert!(decoder.pending_drops.is_empty());
    assert_eq!(
        observe::seat_bytes("_unscoped").encode,
        measured.saturating_add(12)
    );
}
