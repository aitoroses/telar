#[cfg(test)]
mod tests {
    use crate::conversation_kit::{Rig, UI_KEY, history};
    use core::time::Duration;
    use serde_json::{Value, json};
    use telar_cli::cli::Page;

    const LIMIT: Duration = Duration::from_secs(25);

    fn huge(pages: usize) -> Vec<Page> {
        let item = |i: usize| json!({ "id": format!("m{i}"), "order": i, "revision": 0, "role": "user", "text": "y".repeat(1_000_000) });
        (1..=pages)
            .map(|i| Page {
                cursor: json!({ "epoch": "e1", "offset": i }),
                items: vec![item(i)],
                complete: i == pages,
            })
            .collect()
    }

    #[test]
    fn a_reader_that_never_reads_is_disconnected_and_a_sibling_progresses() {
        let mut slow = Rig::new("prog-slow", Some(huge(5)));
        let mut sibling = Rig::new("prog-sib", Some(history(2)));
        let mut stuck = slow.ui();
        stuck.handshake(&mut slow, "surface", UI_KEY);
        stuck.send(&stuck.frame("register", &json!({ "requestId": "r-1" })));
        slow.settle();
        let mut ui = sibling.registered();
        let focus = sibling.focus(LIMIT);
        let lead = ui.recv(&mut sibling).unwrap();
        let page: Value = ui.recv(&mut sibling).unwrap();
        let ack = json!({ "requestId": lead["requestId"], "cursor": page["cursor"] });
        ui.send(&ui.frame("ack", &ack));
        assert_eq!(sibling.finish(focus), Ok(()));
        assert!(stuck.closed(&mut slow));
    }

    #[test]
    fn an_oversized_history_stops_fetching_pages_at_the_output_budget() {
        let mut rig = Rig::new("prog-budget", Some(huge(40)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        rig.settle();
        let fetched = rig.asked.lock().unwrap().len();
        assert!(fetched <= 5, "{fetched}");
        assert!(ui.closed(&mut rig));
    }
}
