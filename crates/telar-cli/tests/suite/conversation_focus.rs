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
            offer["proof"] = json!(mac(key, "host", &offer, &nonce));
            send(io, &offer);
            let proof = recv(io);
            let Ok(got) = serde_json::from_str::<Value>(&proof) else {
                return Some(proof);
            };
            if got["proof"] == json!(mac(OPERATOR_KEY, "peer", &offer, &nonce)) {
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
