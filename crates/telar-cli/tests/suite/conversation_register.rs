#[cfg(test)]
mod tests {
    use crate::conversation_kit::{CHAT, Keys, Rig, SEAT, UI_KEY, Ui, authority, hex, history};
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use telar_cli::cli::{
        Binding, ConversationDriver, ConversationEndpoint, Page, Paged, SnapshotSource,
        StreamOwner, TurnBudget,
    };
    use telar_scratch::socket_dir;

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
        let refused = again.recv(&mut rig).unwrap();
        assert_eq!(
            (&refused["code"], &refused["requestId"]),
            (&json!("REFUSED"), &json!("r-1"))
        );
        let cursor = json!({ "epoch": "e1", "offset": 2 });
        let resume = json!({ "requestId": "r-2", "cursor": cursor });
        again.send(&again.frame("register", &resume));
        let page = again.recv(&mut rig).unwrap();
        assert_eq!(page["requestId"], "r-2");
        assert_eq!(*rig.asked.lock().unwrap(), vec![None, Some(cursor)]);
    }

    fn paged() -> Vec<Page> {
        let item = |i: u64| json!({ "id": format!("m{i}"), "order": i, "revision": 0, "role": "user", "text": format!("text {i}") });
        let page = |i: u64, complete| Page {
            cursor: json!({ "epoch": "e1", "offset": i.checked_add(1).unwrap() }),
            items: vec![item(i)],
            complete,
            encoded_line: None,
        };
        vec![page(0, false), page(1, true)]
    }

    fn refused(ui: &mut Ui, rig: &mut Rig, request: &str) {
        let reply = ui.recv(rig).unwrap();
        assert_eq!(reply["kind"], "error", "{reply}");
        assert_eq!(
            (&reply["code"], &reply["requestId"]),
            (&json!("REFUSED"), &json!(request))
        );
    }

    #[test]
    fn a_registration_is_ready_only_after_the_exact_ack_of_its_last_written_page() {
        let mut rig = Rig::new("reg-exact", Some(paged()));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        let last = json!({ "epoch": "e1", "offset": 2 });
        let register = ui.frame("register", &json!({ "requestId": "r-1" }));
        let early = ui.frame("ack", &json!({ "requestId": "r-1", "cursor": last }));
        ui.send(&format!("{register}\n{early}"));
        let first = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&first["complete"], &first["cursor"]["offset"]),
            (&json!(false), &json!(1))
        );
        refused(&mut ui, &mut rig, "r-1");
        let second = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&second["complete"], &second["cursor"]),
            (&json!(true), &last)
        );
        let wrong = [
            ("r-1", first["cursor"].clone()),
            ("r-9", last.clone()),
            ("r-1", json!({ "epoch": "e0", "offset": 2 })),
        ];
        for (request, cursor) in wrong {
            ui.send(&ui.frame("ack", &json!({ "requestId": request, "cursor": cursor })));
            refused(&mut ui, &mut rig, request);
        }
        let mut foreign = rig.ui();
        foreign.handshake(&mut rig, "surface", UI_KEY);
        foreign.send(&foreign.frame("ack", &json!({ "requestId": "r-1", "cursor": last })));
        refused(&mut foreign, &mut rig, "r-1");
        let err = rig.finish(rig.focus(Duration::from_secs(20))).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
        let exact = ui.frame("ack", &json!({ "requestId": "r-1", "cursor": last }));
        ui.send(&exact);
        let focus = rig.focus(Duration::from_secs(20));
        let lead = ui.recv(&mut rig).unwrap();
        assert_eq!(lead["kind"], "focus");
        let pages = [ui.recv(&mut rig).unwrap(), ui.recv(&mut rig).unwrap()];
        assert!(pages.iter().all(|p| p["requestId"] == lead["requestId"]));
        ui.send(&exact);
        refused(&mut ui, &mut rig, "r-1");
        let ack = json!({ "requestId": lead["requestId"], "cursor": pages[1]["cursor"] });
        ui.send(&ui.frame("ack", &ack));
        rig.finish(focus).unwrap();
    }

    #[test]
    fn a_malformed_client_releases_its_subscription_on_close() {
        let mut rig = Rig::new("reg-malformed-rel", Some(history(2)));
        let mut ui = rig.registered();
        assert_eq!(rig.released.lock().unwrap().len(), 0);
        ui.send("{not valid json");
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "INVALID_FRAME");
        assert!(ui.closed(&mut rig));
        assert_eq!(rig.released.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_dead_client_never_blocks_reconnect_or_releases_a_new_registration() {
        let mut rig = Rig::new("reg-dead-race", Some(history(2)));
        let first = rig.registered();
        let mut second = rig.ui();
        second.handshake(&mut rig, "surface", UI_KEY);
        drop(first);
        second.send(&second.frame("register", &json!({ "requestId": "r-2" })));
        let snap = second.recv(&mut rig).unwrap();
        assert_eq!(snap["kind"], json!("snapshot"), "{snap}");
        assert_eq!(rig.released.lock().unwrap().len(), 1);
        second.send(&second.frame(
            "ack",
            &json!({ "requestId": "r-2", "cursor": snap["cursor"] }),
        ));
        rig.settle();
        let focus = rig.focus(Duration::from_secs(20));
        let lead = second.recv(&mut rig).unwrap();
        let page = second.recv(&mut rig).unwrap();
        second.send(&second.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        rig.finish(focus).unwrap();
        drop(second);
        rig.settle();
        assert_eq!(rig.released.lock().unwrap().len(), 2);
    }

    struct MultiPage {
        pages: Vec<Page>,
        polled: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for MultiPage {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let item = |i: u64| json!({ "id": format!("m{i}"), "order": i, "revision": 0, "role": "user", "text": format!("p{i}") });
            self.pages = vec![Page {
                cursor: json!({ "epoch": "e2", "offset": 2 }),
                items: vec![item(1)],
                complete: true,
                encoded_line: None,
            }];
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e2", "offset": 1 }),
                items: vec![item(0)],
                complete: false,
                encoded_line: None,
            })
        }
        fn next(&mut self, _: &Binding, _: StreamOwner, _: &Value, _: &mut TurnBudget) -> Paged {
            self.pages.pop().map_or(Paged::Unavailable, Paged::Ready)
        }
        fn changes(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            let mut n = self.polled.lock().unwrap();
            *n = n.saturating_add(1);
            drop(n);
            self.pages.clear();
            Some(Vec::new())
        }
    }

    #[test]
    fn a_dead_peer_never_polls_changes_or_breaks_a_multi_page_replacement() {
        let dir = socket_dir("reg-dead-multi").unwrap();
        let keys = Keys::new("reg-dead-multi");
        let polled = Arc::new(Mutex::new(0_usize));
        let src = Box::new(MultiPage {
            pages: Vec::new(),
            polled: Arc::clone(&polled),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut rig = Rig::from_parts(dir, keys, ep);
        let mut first = rig.ui();
        first.handshake(&mut rig, "surface", UI_KEY);
        first.send(&first.frame("register", &json!({ "requestId": "r-1" })));
        let _p1 = first.recv(&mut rig).unwrap();
        let p2 = first.recv(&mut rig).unwrap();
        first.send(&first.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": p2["cursor"] }),
        ));
        rig.settle();
        let mut second = rig.ui();
        second.handshake(&mut rig, "surface", UI_KEY);
        *polled.lock().unwrap() = 0;
        drop(first);
        second.send(&second.frame("register", &json!({ "requestId": "r-2" })));
        let r1 = second.recv(&mut rig).unwrap();
        let r2 = second.recv(&mut rig).unwrap();
        assert_eq!(
            (&r1["kind"], &r1["complete"]),
            (&json!("snapshot"), &json!(false)),
            "{r1}"
        );
        assert_eq!(
            (&r2["kind"], &r2["complete"]),
            (&json!("snapshot"), &json!(true)),
            "{r2}"
        );
        assert_eq!(*polled.lock().unwrap(), 0);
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

    #[test]
    fn a_buffered_ack_past_the_frame_limit_never_satisfies_catchup_before_delivery() {
        let mut rig = Rig::new("reg-buf-ack", Some(history(2)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        let cursor = json!({ "epoch": "e1", "offset": 2 });
        let mut lines = vec![ui.frame("register", &json!({ "requestId": "r-1" }))];
        for i in 0..31 {
            lines.push(ui.frame(
                "error",
                &json!({ "requestId": format!("n-{i}"), "code": "REFUSED" }),
            ));
        }
        lines.push(ui.frame("ack", &json!({ "requestId": "r-1", "cursor": cursor })));
        ui.send(&lines.join("\n"));
        let snap = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&snap["kind"], &snap["complete"], &snap["cursor"]),
            (&json!("snapshot"), &json!(true), &cursor)
        );
        refused(&mut ui, &mut rig, "r-1");
        let err = rig.finish(rig.focus(Duration::from_secs(20))).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
        ui.send(&ui.frame("ack", &json!({ "requestId": "r-1", "cursor": cursor })));
        let focus = rig.focus(Duration::from_secs(20));
        let lead = ui.recv(&mut rig).unwrap();
        let page = ui.recv(&mut rig).unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        rig.finish(focus).unwrap();
    }

    #[test]
    fn a_partial_ack_started_before_delivery_is_refused_after_flush() {
        let mut rig = Rig::new("reg-split-ack", Some(history(2)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        let cursor = json!({ "epoch": "e1", "offset": 2 });
        let reg = ui.frame("register", &json!({ "requestId": "r-1" }));
        let ack = ui.frame("ack", &json!({ "requestId": "r-1", "cursor": cursor }));
        let (head, tail) = ack.as_bytes().split_at(16);
        let mut first_write = format!("{reg}\n").into_bytes();
        first_write.extend_from_slice(head);
        ui.raw(&first_write);
        let snap = ui.recv(&mut rig).unwrap();
        assert_eq!(snap["cursor"], cursor);
        ui.raw(tail);
        ui.raw(b"\n");
        refused(&mut ui, &mut rig, "r-1");
        let err = rig.finish(rig.focus(Duration::from_secs(20))).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
        ui.send(&ack);
        let focus = rig.focus(Duration::from_secs(20));
        let lead = ui.recv(&mut rig).unwrap();
        let page = ui.recv(&mut rig).unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        rig.finish(focus).unwrap();
    }

    struct ResumeSource {
        attached: bool,
        epoch: u64,
        appended: Arc<Mutex<Option<Value>>>,
        releases: Arc<Mutex<usize>>,
        polled: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for ResumeSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            (_, from): (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            if let Some(c) = from
                && !self.attached
                && c["epoch"] == json!(format!("e{}", self.epoch))
            {
                self.attached = true;
                let extra = self.appended.lock().unwrap().take();
                let (offset, items) =
                    extra.map_or_else(|| (1_u64, Vec::new()), |item| (2_u64, vec![item]));
                return Paged::Ready(Page {
                    cursor: json!({ "epoch": c["epoch"], "offset": offset }),
                    items,
                    complete: true,
                    encoded_line: None,
                });
            }
            self.epoch = self.epoch.saturating_add(1);
            self.attached = true;
            Paged::Ready(Page {
                cursor: json!({ "epoch": format!("e{}", self.epoch), "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "hi" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }
        fn changes(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            let mut p = self.polled.lock().unwrap();
            *p = p.saturating_add(1);
            drop(p);
            self.attached.then(Vec::new)
        }
        fn release(&mut self, _: &Binding, _: StreamOwner) {
            self.attached = false;
            let mut n = self.releases.lock().unwrap();
            *n = n.saturating_add(1);
        }
    }

    #[test]
    fn a_same_turn_eof_and_replacement_register_detaches_before_resume() {
        let dir = socket_dir("reg-same-turn-resume").unwrap();
        let keys = Keys::new("reg-same-turn-resume");
        let (releases, polled, appended) = (Arc::default(), Arc::default(), Arc::default());
        let src = Box::new(ResumeSource {
            attached: false,
            epoch: 0,
            appended: Arc::clone(&appended),
            releases: Arc::clone(&releases),
            polled: Arc::clone(&polled),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut rig = Rig::from_parts(dir, keys, ep);
        let mut first = rig.ui();
        first.handshake(&mut rig, "surface", UI_KEY);
        first.send(&first.frame("register", &json!({ "requestId": "r-1" })));
        let snap1 = first.recv(&mut rig).unwrap();
        assert_eq!(snap1["cursor"], json!({ "epoch": "e1", "offset": 1 }));
        first.send(&first.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap1["cursor"] }),
        ));
        rig.settle();
        let mut second = rig.ui();
        second.handshake(&mut rig, "surface", UI_KEY);
        *polled.lock().unwrap() = 0;
        *appended.lock().unwrap() = Some(json!({
            "id": "m1", "order": 1, "revision": 1, "role": "assistant", "text": "delta"
        }));
        drop(first);
        second.send(&second.frame(
            "register",
            &json!({ "requestId": "r-2", "cursor": snap1["cursor"] }),
        ));
        let snap2 = second.recv(&mut rig).unwrap();
        assert_eq!(snap2["cursor"], json!({ "epoch": "e1", "offset": 2 }));
        assert_eq!(snap2["items"].as_array().unwrap().len(), 1);
        assert_eq!(snap2["items"][0]["id"], json!("m1"));
        assert_eq!(snap2["complete"], json!(true));
        assert_eq!(*releases.lock().unwrap(), 1);
        assert_eq!(*polled.lock().unwrap(), 0);
    }
}
