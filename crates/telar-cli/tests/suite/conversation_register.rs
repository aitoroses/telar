#[cfg(test)]
mod tests {
    use crate::conversation_kit::{CHAT, Rig, SEAT, UI_KEY, Ui, hex, history};
    use core::time::Duration;
    use serde_json::{Value, json};
    use telar_cli::cli::ConversationDriver;

    #[test]
    fn a_connection_registers_once_and_catches_up_on_the_sent_page() {
        let mut rig = Rig::new("reg-once", Some(history(2)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let page = ui.recv(&mut rig).unwrap();
        assert_eq!(page["kind"], "snapshot");
        assert_eq!(page["complete"], true);
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-2" })));
        let again = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (again["code"].clone(), again["requestId"].clone()),
            (json!("CONFLICT"), json!("r-2"))
        );
        assert_eq!(*rig.asked.lock().unwrap(), vec![None]);
    }

    #[test]
    fn a_duplicate_client_is_refused_and_the_healthy_one_keeps_the_binding() {
        let mut rig = Rig::new("reg-dup", Some(history(2)));
        let mut first = rig.registered();
        let mut second = rig.ui();
        second.handshake(&mut rig, "surface", UI_KEY);
        second.send(&second.frame("register", &json!({ "requestId": "r-9" })));
        assert_eq!(second.recv(&mut rig).unwrap()["code"], "CONFLICT");
        let focus = rig.focus(Duration::from_secs(20));
        let lead = first.recv(&mut rig).unwrap();
        assert_eq!(lead["kind"], "focus");
        let page = first.recv(&mut rig).unwrap();
        let ack = json!({ "requestId": lead["requestId"], "cursor": page["cursor"] });
        first.send(&first.frame("ack", &ack));
        rig.finish(focus).unwrap();
    }

    #[test]
    fn a_reconnect_registers_again_and_resumes_from_its_cursor() {
        let mut rig = Rig::new("reg-again", Some(history(2)));
        let first = rig.registered();
        drop(first);
        rig.settle();
        let mut again = rig.ui();
        again.handshake(&mut rig, "surface", UI_KEY);
        let early = json!({ "requestId": "r-1", "cursor": { "epoch": "e1", "offset": 2 } });
        again.send(&again.frame("ack", &early));
        let cursor = json!({ "epoch": "e1", "offset": 2 });
        let resume = json!({ "requestId": "r-2", "cursor": cursor });
        again.send(&again.frame("register", &resume));
        let page = again.recv(&mut rig).unwrap();
        assert_eq!(page["requestId"], "r-2");
        assert_eq!(*rig.asked.lock().unwrap(), vec![None, Some(cursor)]);
    }

    #[test]
    fn an_absent_projection_is_capability_unavailable_not_empty_history() {
        let mut rig = Rig::new("reg-absent", None);
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let reply = ui.recv(&mut rig).unwrap();
        assert_eq!(reply["kind"], "error");
        assert_eq!(reply["code"], "CAPABILITY_UNAVAILABLE");
        assert_eq!(reply["requestId"], "r-1");
        assert!(reply.get("items").is_none_or(Value::is_null));
    }

    #[test]
    fn an_authenticated_client_that_never_registers_is_closed() {
        let mut rig = Rig::new("reg-idle", Some(history(2)));
        let mut kept = rig.registered();
        let mut idle = rig.ui();
        idle.handshake(&mut rig, "surface", UI_KEY);
        rig.now += 10_000;
        assert!(idle.open(&mut rig));
        rig.now += 1;
        assert!(!idle.open(&mut rig));
        assert!(kept.open(&mut rig));
    }

    #[test]
    fn a_register_read_after_the_deadline_closes_the_connection() {
        let mut rig = Rig::new("reg-late", Some(history(2)));
        let mut late = rig.ui();
        late.handshake(&mut rig, "surface", UI_KEY);
        rig.now += 10_001;
        late.send(&late.frame("register", &json!({ "requestId": "r-1" })));
        assert!(late.closed(&mut rig));
        assert!(rig.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn arrivals_past_the_accept_budget_wait_while_an_open_peer_progresses() {
        let mut rig = Rig::new("reg-burst", Some(history(2)));
        let mut ui = rig.ui();
        rig.settle();
        let mut burst: Vec<Ui> = (0..24).map(|_| rig.ui()).collect();
        let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": "surface", "surface": CHAT, "seat": SEAT, "nonce": hex(&[3_u8; 32]) });
        ui.send(&hello.to_string());
        let dropped = |burst: &mut Vec<Ui>| {
            burst
                .iter_mut()
                .map(|b| b.peek().0)
                .filter(|open| !open)
                .count()
        };
        rig.ep.turn(rig.now);
        let (open, offered) = ui.peek();
        assert!(open && offered > 0);
        let first = dropped(&mut burst);
        assert!(first > 0 && first <= 8, "{first}");
        rig.ep.turn(rig.now);
        rig.ep.turn(rig.now);
        assert_eq!(dropped(&mut burst), 21);
    }
}
