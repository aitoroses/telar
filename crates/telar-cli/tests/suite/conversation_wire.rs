#[cfg(test)]
mod tests {
    use crate::conversation_kit::{Rig, UI_KEY, Ui, history};
    use serde_json::{Value, json};
    use telar_cli::cli::ConversationDriver;

    const MAX: usize = 1_048_576;

    fn client(rig: &mut Rig) -> Ui {
        let mut ui = rig.ui();
        ui.handshake(rig, "surface", UI_KEY);
        ui
    }

    fn submit_of_len(ui: &Ui, len: usize) -> String {
        let empty = ui.frame("submit", &json!({ "requestId": "q", "text": "x" }));
        let pad = "x".repeat(
            len.checked_sub(empty.len())
                .unwrap()
                .checked_add(1)
                .unwrap(),
        );
        let line = ui.frame("submit", &json!({ "requestId": "q", "text": pad }));
        assert_eq!(line.len(), len);
        line
    }

    #[test]
    fn partial_and_coalesced_lines_decode_in_order() {
        let mut rig = Rig::new("wire-lines", Some(history(2)));
        let mut ui = client(&mut rig);
        let register = ui.frame("register", &json!({ "requestId": "r-1" }));
        let (head, tail) = register.split_at(17);
        ui.raw(head.as_bytes());
        rig.settle();
        ui.raw(format!("{tail}\n").as_bytes());
        let page = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (page["kind"].clone(), page["requestId"].clone()),
            (json!("snapshot"), json!("r-1"))
        );
        let a = ui.frame("submit", &json!({ "requestId": "a", "text": "hi" }));
        let b = ui.frame("interrupt", &json!({ "requestId": "b", "attemptId": "t" }));
        ui.raw(format!("{a}\n{b}\n").as_bytes());
        let first = ui.recv(&mut rig).unwrap();
        let second = ui.recv(&mut rig).unwrap();
        assert_eq!(first["requestId"], "a");
        assert_eq!(second["requestId"], "b");
        assert_eq!(first["code"], "CAPABILITY_UNAVAILABLE");
    }

    #[test]
    fn a_frame_of_exactly_one_mebibyte_passes_and_one_byte_more_closes() {
        let mut rig = Rig::new("wire-limit", None);
        let mut ui = client(&mut rig);
        let exact = submit_of_len(&ui, MAX);
        ui.push(&mut rig, format!("{exact}\n").as_bytes());
        let reply = ui.recv(&mut rig).unwrap();
        assert_eq!(reply["code"], "CAPABILITY_UNAVAILABLE");
        ui.push(&mut rig, &vec![b'{'; MAX + 1]);
        let refused = ui.recv(&mut rig).unwrap();
        assert_eq!(refused["code"], "INVALID_FRAME");
        assert!(refused.get("requestId").is_none());
        assert!(ui.closed(&mut rig));
    }

    type Bytes = fn(&Ui) -> Vec<u8>;

    fn refused_then_closed(tag: &str, bytes: Bytes, code: &str) {
        let mut rig = Rig::new(tag, None);
        let mut ui = client(&mut rig);
        ui.raw(&bytes(&ui));
        let reply = ui.recv(&mut rig).unwrap();
        assert_eq!(reply["code"], code, "{reply}");
        assert!(ui.closed(&mut rig));
        let mut next = client(&mut rig);
        next.send(&next.frame("register", &json!({ "requestId": "ok" })));
        assert_eq!(
            next.recv(&mut rig).unwrap()["code"],
            "CAPABILITY_UNAVAILABLE"
        );
    }

    #[test]
    fn duplicate_keys_close_the_peer() {
        let dup = |ui: &Ui| {
            let line = ui.frame("register", &json!({ "requestId": "r" }));
            format!("{},\"requestId\":\"s\"}}\n", line.trim_end_matches('}')).into_bytes()
        };
        refused_then_closed("wire-dup", dup, "INVALID_FRAME");
    }

    #[test]
    fn invalid_utf8_closes_the_peer() {
        let bad = |ui: &Ui| {
            let line = ui.frame("register", &json!({ "requestId": "\u{fffd}" }));
            let mut bytes = line.replace('\u{fffd}', "\u{1}").into_bytes();
            let at = bytes.iter().position(|b| *b == 1).unwrap();
            bytes[at] = 0xff;
            bytes.push(b'\n');
            bytes
        };
        refused_then_closed("wire-utf8", bad, "INVALID_FRAME");
    }

    #[test]
    fn a_frame_for_another_binding_closes_the_peer() {
        let stale = |ui: &Ui| {
            let mut frame: Value =
                serde_json::from_str(&ui.frame("register", &json!({ "requestId": "r" }))).unwrap();
            frame["generation"] = json!("gen-0");
            format!("{frame}\n").into_bytes()
        };
        refused_then_closed("wire-stale", stale, "STALE_BINDING");
    }

    #[test]
    fn a_client_that_outpaces_the_host_stops_being_read() {
        let mut rig = Rig::new("wire-flood", Some(history(2)));
        let mut ui = rig.registered();
        let ack = ui.frame(
            "ack",
            &json!({ "requestId": "none", "cursor": { "epoch": "e1", "offset": 2 } }),
        );
        let lines = format!("{ack}\n").repeat(64);
        let sent: usize = (0..200)
            .map(|_| {
                let n = ui.offer(lines.as_bytes());
                rig.ep.turn(rig.now);
                n
            })
            .sum();
        assert!(sent < 4 * MAX, "the host buffered {sent} unread bytes");
        assert!(ui.open(&mut rig));
    }
}
