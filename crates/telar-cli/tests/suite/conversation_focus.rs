#[cfg(test)]
mod tests {
    use crate::conversation_kit::{
        CHAT, INSTANCE, Keys, OPERATOR_KEY, Responder, SEAT, Script, UI_KEY, hex, key_path, mac,
        offer_for, private_dir, recv, send, socket,
    };
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use telar_cli::cli::{FocusEnv, FocusTarget, request_focus};
    use telar_powers::process::{Monotonic, Stopwatch};
    use telar_scratch::socket_dir;

    const WAIT: Duration = Duration::from_secs(20);
    const TARGET: FocusTarget<'static> = FocusTarget {
        instance: INSTANCE,
        surface: CHAT,
        seat: SEAT,
    };

    fn env<'a>(state: &'a Path, keys: &'a Path, wait: Duration) -> FocusEnv<'a> {
        FocusEnv {
            state_dir: state,
            credentials: Some(keys),
            seat_context: None,
            time: Arc::new(Stopwatch::start()),
            wait,
        }
    }

    fn proven(key: [u8; 32], seat: &'static str, result: &'static str) -> Script {
        Box::new(move |io, hello| {
            let nonce = hello["nonce"].as_str().unwrap().to_owned();
            let mut offer = offer_for(hello, seat);
            offer["proof"] = json!(mac(key, "host", "operator", &offer, &nonce));
            send(io, &offer);
            let proof = recv(io);
            let Ok(got) = serde_json::from_str::<Value>(&proof) else {
                return Some(proof);
            };
            if got["proof"] == json!(mac(OPERATOR_KEY, "peer", "operator", &offer, &nonce)) {
                send(io, &json!({ "accepted": true }));
                send(io, &json!({ "result": result }));
            } else {
                send(io, &json!({ "refused": "UNAUTHORIZED" }));
            }
            Some(proof)
        })
    }

    type Answered = (Result<(), String>, Vec<String>);

    fn answered(tag: &str, script: Script) -> Answered {
        let keys = Keys::new(tag);
        let host = Responder::serve(tag, script);
        let got = request_focus(&env(&host.state, &keys.operator, WAIT), &TARGET);
        (got, host.join())
    }

    #[test]
    fn a_matching_operator_key_proves_both_sides_and_never_sends_the_key() {
        let (got, heard) = answered("focus-ok", proven(OPERATOR_KEY, SEAT, "FOCUSED"));
        assert_eq!(got, Ok(()));
        let hello: Value = serde_json::from_str(&heard[0]).unwrap();
        assert_eq!(hello["auth"], "telar.conversation-auth/1");
        assert_eq!(
            (&hello["purpose"], &hello["surface"], &hello["seat"]),
            (&json!("operator"), &json!(CHAT), &json!(SEAT))
        );
        assert_eq!(hello["nonce"].as_str().unwrap().len(), 64);
        for line in &heard {
            assert!(!line.contains(&hex(&OPERATOR_KEY)), "{line}");
        }
    }

    #[test]
    fn a_host_proving_another_scope_or_binding_is_unauthorized() {
        let (got, heard) = answered("focus-scope", proven(UI_KEY, SEAT, "FOCUSED"));
        assert!(got.unwrap_err().starts_with("CONVERSATION_UNAUTHORIZED"));
        assert_eq!(
            heard.len(),
            2,
            "the requester answered a host that proved no operator key"
        );
        assert_eq!(heard[1], "");
        let (got, _) = answered("focus-bind", proven(OPERATOR_KEY, "s-000002", "FOCUSED"));
        let err = got.unwrap_err();
        assert!(err.contains("another binding"), "{err}");
    }

    fn offered(tag: &str, edit: fn(&mut Value)) -> String {
        let script: Script = Box::new(move |io, hello| {
            let mut offer = offer_for(hello, SEAT);
            edit(&mut offer);
            send(io, &offer);
            Some(recv(io))
        });
        answered(tag, script).0.unwrap_err()
    }

    #[test]
    fn a_malformed_or_missing_host_proof_is_refused() {
        let malformed = offered("focus-bad-proof", |o| o["proof"] = json!("zz"));
        assert!(
            malformed.starts_with("CONVERSATION_UNAUTHORIZED"),
            "{malformed}"
        );
        let missing = offered("focus-no-proof", |o| {
            drop(o.as_object_mut().unwrap().remove("proof"));
        });
        assert!(missing.starts_with("CONVERSATION_PROTOCOL"), "{missing}");
    }

    #[test]
    fn a_refusal_and_a_failed_focus_name_their_code() {
        let refuse: Script = Box::new(|io, _| {
            send(io, &json!({ "refused": "UNKNOWN_BINDING" }));
            None
        });
        let (got, _) = answered("focus-refused", refuse);
        assert!(got.unwrap_err().starts_with("CONVERSATION_UNKNOWN_BINDING"));
        let (got, _) = answered("focus-noclient", proven(OPERATOR_KEY, SEAT, "NO_CLIENT"));
        assert!(got.unwrap_err().starts_with("CONVERSATION_NO_CLIENT"));
    }

    #[test]
    fn a_silent_host_times_out_and_an_absent_host_is_offline() {
        let keys = Keys::new("focus-silent");
        let state = socket_dir("focus-silent").unwrap();
        private_dir(&state.join("conversation"));
        let silent = UnixListener::bind(socket(&state)).unwrap();
        let short = env(&state, &keys.operator, Duration::ZERO);
        let err = request_focus(&short, &TARGET).unwrap_err();
        assert!(
            err.starts_with("CONVERSATION_HOST_OFFLINE") && err.contains("timed out"),
            "{err}"
        );
        let mut heard = String::new();
        silent
            .accept()
            .unwrap()
            .0
            .read_to_string(&mut heard)
            .unwrap();
        assert_eq!(heard, "", "a requester out of time wrote a line");
        let empty = socket_dir("focus-absent").unwrap();
        let err = request_focus(&env(&empty, &keys.operator, WAIT), &TARGET).unwrap_err();
        assert!(err.starts_with("CONVERSATION_HOST_OFFLINE"), "{err}");
    }

    #[derive(Debug, Default)]
    struct ExpiresOnFourthRead(AtomicU32);

    impl Monotonic for ExpiresOnFourthRead {
        fn elapsed(&self) -> Duration {
            if self.0.fetch_add(1, Ordering::SeqCst) < 3 {
                Duration::ZERO
            } else {
                WAIT
            }
        }
    }

    #[test]
    fn a_deadline_that_expires_after_the_hello_ends_the_exchange_before_a_ready_offer() {
        let keys = Keys::new("focus-expire");
        let host = Responder::serve("focus-expire", proven(OPERATOR_KEY, SEAT, "FOCUSED"));
        let expiring = FocusEnv {
            time: Arc::new(ExpiresOnFourthRead::default()),
            ..env(&host.state, &keys.operator, WAIT)
        };
        let err = request_focus(&expiring, &TARGET).unwrap_err();
        assert!(
            err.starts_with("CONVERSATION_HOST_OFFLINE") && err.contains("timed out"),
            "{err}"
        );
        let heard = host.join();
        assert_eq!(heard.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(&heard[0]).unwrap()["seat"],
            SEAT
        );
        assert_eq!(heard[1], "", "the requester answered after its deadline");
    }

    fn surface_for(len: usize) -> String {
        let empty = json!({ "auth": "telar.conversation-auth/1", "purpose": "operator", "surface": "", "seat": SEAT, "nonce": "0".repeat(64) });
        let room = len.checked_sub(empty.to_string().len()).unwrap();
        let quotes = room.checked_div(4).unwrap();
        let plain = room.checked_sub(quotes.checked_mul(2).unwrap()).unwrap();
        format!("{}{}", "\"".repeat(quotes), "x".repeat(plain))
    }

    #[test]
    fn a_preface_of_exactly_4096_bytes_is_sent_and_one_more_is_refused_before_connecting() {
        let keys = Keys::new("focus-preface");
        let refuse: Script = Box::new(|io, _| {
            send(io, &json!({ "refused": "UNKNOWN_BINDING" }));
            None
        });
        let host = Responder::serve("focus-preface", refuse);
        let exact = surface_for(4096);
        let target = FocusTarget {
            surface: &exact,
            ..TARGET
        };
        let err = request_focus(&env(&host.state, &keys.operator, WAIT), &target).unwrap_err();
        assert!(err.starts_with("CONVERSATION_UNKNOWN_BINDING"), "{err}");
        assert_eq!(host.join()[0].len(), 4097);
        let state = socket_dir("focus-over").unwrap();
        private_dir(&state.join("conversation"));
        let listener = UnixListener::bind(socket(&state)).unwrap();
        let over = surface_for(4097);
        let target = FocusTarget {
            surface: &over,
            ..TARGET
        };
        let err = request_focus(&env(&state, &keys.operator, WAIT), &target).unwrap_err();
        assert!(err.starts_with("CONVERSATION_INVALID_PREFACE"), "{err}");
        assert!(untouched(&listener));
    }

    fn untouched(listener: &UnixListener) -> bool {
        listener.set_nonblocking(true).unwrap();
        matches!(listener.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    #[test]
    fn a_seat_context_or_unusable_key_refuses_before_connecting() {
        let state = socket_dir("focus-seat").unwrap();
        private_dir(&state.join("conversation"));
        let listener = UnixListener::bind(socket(&state)).unwrap();
        let nowhere = Path::new("/nonexistent/telar-conversation");
        let seat = FocusEnv {
            seat_context: Some("acme/s-000001"),
            ..env(&state, nowhere, WAIT)
        };
        let err = request_focus(&seat, &TARGET).unwrap_err();
        assert!(err.starts_with("SEAT_VIEW_REFUSED"), "{err}");
        let unset = FocusEnv {
            credentials: None,
            ..env(&state, nowhere, WAIT)
        };
        let keys = Keys::new("focus-keyless");
        let op = key_path(&keys.operator, "operator", "");
        fs::set_permissions(&op, fs::Permissions::from_mode(0o640)).unwrap();
        let shared = env(&state, &keys.operator, WAIT);
        for attempt in [&unset, &shared] {
            let err = request_focus(attempt, &TARGET).unwrap_err();
            assert!(err.starts_with("CONVERSATION_UNAUTHORIZED"), "{err}");
        }
        fs::remove_file(&op).unwrap();
        let err = request_focus(&shared, &TARGET).unwrap_err();
        assert!(err.contains("no operator credential"), "{err}");
        assert!(untouched(&listener));
    }
}

#[cfg(test)]
mod endpoint {
    use crate::conversation_kit::{
        Keys, OPERATOR_KEY, Rig, UI_KEY, Ui, WRONG_KEY, authority, history, write_key,
    };
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use telar_cli::cli::{
        Binding, ConversationEndpoint, Page, Paged, SnapshotSource, StreamOwner, TurnBudget,
    };
    use telar_scratch::socket_dir;

    const WAIT: Duration = Duration::from_secs(20);

    fn focused(rig: &mut Rig, ui: &mut Ui) -> (Value, Value) {
        let lead = ui.recv(rig).unwrap();
        assert_eq!(lead["kind"], "focus");
        let page = ui.recv(rig).unwrap();
        assert_eq!(page["requestId"], lead["requestId"]);
        assert_eq!(page["complete"], true);
        (lead, page)
    }

    #[test]
    fn one_focus_gets_one_result_only_from_its_own_correlated_ack() {
        let mut rig = Rig::new("focus-ok", Some(history(2)));
        let mut ui = rig.registered();
        let focus = rig.focus(WAIT);
        let (lead, page) = focused(&mut rig, &mut ui);
        let stale = [
            json!({ "requestId": "r-1", "cursor": page["cursor"] }),
            json!({ "requestId": lead["requestId"], "cursor": { "epoch": "e1", "offset": 1 } }),
        ];
        for ack in stale {
            ui.send(&ui.frame("ack", &ack));
            let reply = ui.recv(&mut rig).unwrap();
            assert_eq!(
                (&reply["code"], &reply["requestId"]),
                (&json!("REFUSED"), &ack["requestId"])
            );
            assert!(!focus.is_finished());
        }
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        assert_eq!(rig.finish(focus), Ok(()));
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
        let second = rig.focus(WAIT);
        let (again, _) = focused(&mut rig, &mut ui);
        assert_ne!(again["requestId"], lead["requestId"]);
        ui.send(&ui.frame(
            "error",
            &json!({ "code": "REFUSED", "requestId": again["requestId"] }),
        ));
        let err = rig.finish(second).unwrap_err();
        assert!(err.starts_with("CONVERSATION_REFUSED"), "{err}");
    }

    #[test]
    fn an_unavailable_ui_returns_a_visible_result() {
        let mut rig = Rig::new("focus-ui", Some(history(2)));
        let mut ui = rig.registered();
        let focus = rig.focus(WAIT);
        let (lead, _) = focused(&mut rig, &mut ui);
        let refusal = json!({ "code": "CAPABILITY_UNAVAILABLE", "requestId": lead["requestId"] });
        ui.send(&ui.frame("error", &refusal));
        let err = rig.finish(focus).unwrap_err();
        assert!(err.starts_with("CONVERSATION_UI_UNAVAILABLE"), "{err}");
        let second = rig.focus(WAIT);
        let (lead2, page2) = focused(&mut rig, &mut ui);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page2["cursor"] }),
        ));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead2["requestId"], "cursor": page2["cursor"] }),
        ));
        rig.finish(second).unwrap();
    }

    #[test]
    fn a_timed_out_or_disconnected_focus_frees_the_client_for_the_next_operator() {
        let mut rig = Rig::new("ep-retire", Some(history(2)));
        let mut ui = rig.registered();
        let first = rig.focus(WAIT);
        let (lead1, page1) = focused(&mut rig, &mut ui);
        rig.now = rig.now.checked_add(10_001).unwrap();
        let err = rig.finish(first).unwrap_err();
        assert!(err.starts_with("CONVERSATION_TIMEOUT"), "{err}");
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead1["requestId"], "cursor": page1["cursor"] }),
        ));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
        let second = rig.focus(WAIT);
        let (lead2, page2) = focused(&mut rig, &mut ui);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead2["requestId"], "cursor": page2["cursor"] }),
        ));
        rig.finish(second).unwrap();
        let mut op = rig.ui();
        op.handshake(&mut rig, "operator", OPERATOR_KEY);
        let lead3 = ui.recv(&mut rig).unwrap();
        let page3 = ui.recv(&mut rig).unwrap();
        assert_eq!(lead3["kind"], "focus");
        drop(op);
        rig.settle();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead3["requestId"], "cursor": page3["cursor"] }),
        ));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
        let third = rig.focus(WAIT);
        let (lead4, page4) = focused(&mut rig, &mut ui);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead4["requestId"], "cursor": page4["cursor"] }),
        ));
        rig.finish(third).unwrap();
    }

    #[test]
    fn an_extra_operator_line_retires_focus_for_the_next_operator() {
        let mut rig = Rig::new("ep-op-extra", Some(history(2)));
        let mut ui = rig.registered();
        let mut op = rig.ui();
        op.handshake(&mut rig, "operator", OPERATOR_KEY);
        let (lead1, page1) = focused(&mut rig, &mut ui);
        op.send("unexpected-extra-line");
        rig.settle();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead1["requestId"], "cursor": page1["cursor"] }),
        ));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
        let next = rig.focus(WAIT);
        let (lead2, page2) = focused(&mut rig, &mut ui);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead2["requestId"], "cursor": page2["cursor"] }),
        ));
        rig.finish(next).unwrap();
    }

    #[test]
    fn an_ack_read_after_the_deadline_times_out_even_when_it_was_ready_or_partial() {
        for (tag, split) in [("focus-ready", 0), ("focus-partial", 20)] {
            let mut rig = Rig::new(tag, Some(history(2)));
            let mut ui = rig.registered();
            let focus = rig.focus(WAIT);
            let (lead, page) = focused(&mut rig, &mut ui);
            let ack = ui.frame(
                "ack",
                &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
            );
            let (early, late) = ack.as_bytes().split_at(split);
            ui.raw(early);
            rig.settle();
            rig.now += 10_001;
            ui.raw(late);
            ui.raw(b"\n");
            let err = rig.finish(focus).unwrap_err();
            assert!(err.starts_with("CONVERSATION_TIMEOUT"), "{tag}: {err}");
        }
    }

    #[test]
    fn repeated_focuses_return_cursor_state_to_its_registration_baseline_on_every_path() {
        let mut rig = Rig::new("focus-many", Some(history(2)));
        let mut ui = rig.registered();
        let baseline = rig.cursors();
        for round in 0..9 {
            let (focus, op) = if round % 3 == 2 {
                let mut op = rig.ui();
                op.handshake(&mut rig, "operator", OPERATOR_KEY);
                (None, Some(op))
            } else {
                (Some(rig.focus(WAIT)), None)
            };
            let (lead, page) = focused(&mut rig, &mut ui);
            assert_eq!(rig.cursors(), baseline + 1);
            let ack = json!({ "requestId": lead["requestId"], "cursor": page["cursor"] });
            drop(op);
            rig.settle();
            if round % 3 == 1 {
                rig.now += 10_001;
            }
            ui.send(&ui.frame("ack", &ack));
            match (round % 3, focus.map(|f| rig.finish(f))) {
                (0, Some(got)) => assert_eq!(got, Ok(())),
                (1, Some(got)) => {
                    assert!(got.unwrap_err().starts_with("CONVERSATION_TIMEOUT"));
                    assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
                }
                (_, got) => {
                    assert!(got.is_none());
                    assert_eq!(ui.recv(&mut rig).unwrap()["code"], "REFUSED");
                }
            }
            assert!(ui.open(&mut rig));
            assert_eq!(rig.cursors(), baseline, "round {round}");
        }
    }

    #[test]
    fn a_client_that_disconnects_mid_focus_returns_disconnected() {
        let mut rig = Rig::new("focus-gone", Some(history(2)));
        let mut ui = rig.registered();
        let focus = rig.focus(WAIT);
        drop(focused(&mut rig, &mut ui));
        drop(ui);
        let err = rig.finish(focus).unwrap_err();
        assert!(err.starts_with("CONVERSATION_DISCONNECTED"), "{err}");
    }

    #[test]
    fn missing_client_and_absent_projection_refuse_without_a_focus_frame() {
        let mut rig = Rig::new("focus-none", None);
        let err = rig.finish(rig.focus(WAIT)).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        assert_eq!(ui.recv(&mut rig).unwrap()["code"], "CAPABILITY_UNAVAILABLE");
        assert!(ui.closed(&mut rig));
        let err = rig.finish(rig.focus(WAIT)).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
    }

    #[test]
    fn stopping_the_host_answers_a_waiting_requester() {
        let mut rig = Rig::new("focus-stop", Some(history(2)));
        let mut ui = rig.registered();
        let focus = rig.focus(WAIT);
        drop(focused(&mut rig, &mut ui));
        let socket = rig.ep.socket().to_path_buf();
        drop(rig);
        let err = focus.join().unwrap().unwrap_err();
        assert!(err.starts_with("CONVERSATION_HOST_STOPPED"), "{err}");
        assert!(!socket.exists());
    }

    struct StagedFocus {
        active: String,
        staged: Option<String>,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
        emit: Arc<Mutex<bool>>,
    }

    impl SnapshotSource for StagedFocus {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": self.active, "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "reg" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }
        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            self.staged = Some(String::from("e-focus"));
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-focus", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "foc" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }
        fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
            if let Some(ep) = self.staged.take() {
                self.active = ep;
                let mut n = self.committed.lock().unwrap();
                *n = n.saturating_add(1);
                true
            } else {
                false
            }
        }
        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            if self.staged.take().is_some() {
                let mut n = self.aborted.lock().unwrap();
                *n = n.saturating_add(1);
            }
        }
        fn changes(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            let mut emit = self.emit.lock().unwrap();
            if !*emit {
                return Some(Vec::new());
            }
            *emit = false;
            drop(emit);
            Some(vec![(
                json!({ "epoch": self.active, "offset": 2 }),
                json!({ "id": "m1", "order": 1, "revision": 1, "role": "user", "text": "next" }),
            )])
        }
    }

    #[test]
    fn a_revoked_operator_focus_ack_never_commits_staged_history() {
        let dir = socket_dir("focus-revoked-ack").unwrap();
        let keys = Keys::new("focus-revoked-ack");
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let emit = Arc::new(Mutex::new(false));
        let src = Box::new(StagedFocus {
            active: String::from("e-reg"),
            staged: None,
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
            emit: Arc::clone(&emit),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut rig = Rig::from_parts(dir, keys, ep);
        let mut ui = rig.registered();
        let focus = rig.focus(WAIT);
        let (lead, page) = focused(&mut rig, &mut ui);
        assert_eq!(page["cursor"]["epoch"], json!("e-focus"));
        write_key(&rig.keys.host, "operator", "", WRONG_KEY);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        let err = rig.finish(focus).unwrap_err();
        assert!(err.starts_with("CONVERSATION_REVOKED"), "{err}");
        assert_eq!(*committed.lock().unwrap(), 0);
        assert_eq!(*aborted.lock().unwrap(), 1);
        let refused = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&refused["kind"], &refused["code"], &refused["requestId"]),
            (&json!("error"), &json!("REFUSED"), &lead["requestId"])
        );
        *emit.lock().unwrap() = true;
        let upsert = ui.recv(&mut rig).unwrap();
        assert_eq!(upsert["kind"], json!("upsert"));
        assert_eq!(upsert["cursor"]["epoch"], json!("e-reg"));
    }
}
