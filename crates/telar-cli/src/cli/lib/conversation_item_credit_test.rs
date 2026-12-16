use super::super::conversation_history_compact::{CompactHistoryItem, CompactItemId, CompactRole};
use super::{
    Binding, HistoryMetrics, ItemEncodeStep, ItemFrameEncoder, PageBuildStep, PageBuilder,
    TurnBudget, observe,
};
#[cfg(test)]
use std::sync::Arc;

fn item(n: u64) -> CompactHistoryItem {
    CompactHistoryItem {
        id: CompactItemId::Full(Arc::from("a\nb")),
        order: n,
        revision: u64::MAX,
        role: CompactRole::User,
        text: String::from("a\"🐱"),
    }
}

#[test]
fn item_credit_exact_first_stops_before_second_prefix() {
    let binding = Binding {
        instance: "inst".into(),
        surface: "surface".into(),
        seat: "s-000001".into(),
        generation: "one".into(),
    };
    let mut items = [Arc::new(item(0)), Arc::new(item(1))];
    let expected = items.iter().map(|i| i.to_value()).collect::<Vec<_>>();
    let cap = serde_json::to_vec(&expected[0]).unwrap().len();
    let mut builder = PageBuilder::new(
        &binding,
        &super::super::conversation_inbound_frame::RequestId::from_str("req"),
        "epoch",
        0,
        items.iter().map(|i| i.text.len()).sum(),
    );
    let mut m = HistoryMetrics::default();
    assert_eq!(
        builder.ensure_envelope(&mut TurnBudget::fresh(), &mut m),
        Some(true)
    );
    observe::reset();
    let mut b = TurnBudget::with_caps(0, 0, cap);
    assert!(matches!(
        builder.step(&mut items, &mut b, &mut m),
        PageBuildStep::Pending
    ));
    assert_eq!(builder.cur_index, 1);
    assert_eq!(b.encode_rem(), 0);
    assert_eq!(builder.body.len(), cap);
    assert_eq!(observe::seat_bytes("_unscoped").encode, cap);
    assert_eq!(items[1].text, expected[1]["text"]);
    assert!(builder.active.is_none());
    let PageBuildStep::Ready { page, .. } =
        builder.step(&mut items, &mut TurnBudget::fresh(), &mut m)
    else {
        panic!("unfinished page")
    };
    assert_eq!(page.decoded_items(), expected);
}

#[test]
fn item_credit_rejects_prefix_without_emitting_or_allocating() {
    let meta = item(0).without_text();
    let mut m = HistoryMetrics::default();
    let mut b = TurnBudget::with_caps(0, 0, 256);
    observe::reset();
    let info = super::super::conversation_allocation_test::measure(|| {
        let mut writer = ItemFrameEncoder::new(&meta, String::new(), 1, None);
        assert!(matches!(
            writer.step(&mut b, &mut m),
            ItemEncodeStep::Overflow
        ));
    });
    assert_eq!(info.bytes_max, 0);
    assert_eq!(b.encode_rem(), 256);
    assert_eq!(observe::seat_bytes("_unscoped").encode, 0);
}
