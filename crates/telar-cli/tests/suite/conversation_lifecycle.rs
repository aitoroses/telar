#[cfg(test)]
mod tests {
    use crate::conversation_kit::{Echo, authority, ping, socket, stalled};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, mpsc};
    use telar_cli::cli::{Authority, ConversationService};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::socket_dir;

    fn start(echo: Echo) -> ConversationService {
        let clock = Box::new(ManualClock::new(TimestampMs::new(1_000)));
        ConversationService::start(Box::new(echo), clock).unwrap()
    }

    fn served(path: &Path) -> BufReader<UnixStream> {
        let stream = UnixStream::connect(path).unwrap();
        (&stream).write_all(b"held\n").unwrap();
        let mut io = BufReader::new(stream);
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        assert_eq!(line, "ok held\n");
        io
    }

    #[test]
    fn stopping_joins_the_worker_closes_peers_and_a_restart_starts_fresh() {
        let state = socket_dir("life-stop").unwrap();
        let service = start(Echo::bind(&state));
        let mut held = served(&socket(&state));
        drop(service);
        assert!(!socket(&state).exists());
        assert_eq!(held.get_mut().read(&mut [0_u8; 8]).unwrap(), 0);
        let again = Echo::bind(&state);
        let fresh = Arc::clone(&again.seen);
        let service = start(again);
        assert_eq!(ping(&socket(&state), "new"), "ok new\n");
        assert!(fresh.lock().unwrap().is_empty());
        drop(service);
    }

    #[test]
    fn a_handoff_while_the_worker_is_busy_keeps_the_latest_revocation() {
        let state = socket_dir("life-handoff").unwrap();
        let mut echo = Echo::bind(&state);
        let ((entered, reached), (release, held)) = (mpsc::channel(), mpsc::channel());
        echo.gate = Some((entered, held));
        let seen = Arc::clone(&echo.seen);
        let service = start(echo);
        reached.recv().unwrap();
        let revoked = Authority {
            seats: [].into(),
            ..authority("gen-1")
        };
        service.offer(authority("gen-1"));
        service.offer(authority("gen-2"));
        service.offer(revoked.clone());
        release.send(()).unwrap();
        for word in 0..1_000 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            assert_eq!(
                ping(&socket(&state), &word.to_string()),
                format!("ok {word}\n")
            );
        }
        assert_eq!(*seen.lock().unwrap(), vec![revoked]);
        drop(service);
    }

    #[test]
    fn a_busy_worker_delivers_distinct_activity_transitions_in_order() {
        use crate::conversation_kit::SEAT;
        use serde_json::json;

        let state = socket_dir("life-activity-order").unwrap();
        let mut echo = Echo::bind(&state);
        let ((entered, reached), (release, held_gate)) = (mpsc::channel(), mpsc::channel());
        echo.gate = Some((entered, held_gate));
        let seen = Arc::clone(&echo.seen);
        let service = start(echo);
        reached.recv().unwrap();
        let mut held = authority("gen-1");
        held.activity
            .insert(SEAT.to_owned(), json!({ "state": "held" }));
        let mut idle = authority("gen-1");
        idle.activity
            .insert(SEAT.to_owned(), json!({ "state": "idle" }));
        service.offer(held.clone());
        service.offer(idle.clone());
        release.send(()).unwrap();
        for word in 0..1_000 {
            if seen.lock().unwrap().len() >= 2 {
                break;
            }
            assert_eq!(
                ping(&socket(&state), &word.to_string()),
                format!("ok {word}\n")
            );
        }
        assert_eq!(*seen.lock().unwrap(), vec![held, idle]);
        drop(service);
    }

    #[test]
    fn activity_handoff_overflow_signals_explicit_gap_and_delivers_latest_authority() {
        use crate::conversation_kit::SEAT;
        use serde_json::json;

        let state = socket_dir("life-activity-gap").unwrap();
        let mut echo = Echo::bind(&state);
        let ((entered, reached), (release, held_gate)) = (mpsc::channel(), mpsc::channel());
        echo.gate = Some((entered, held_gate));
        let (seen, gaps) = (Arc::clone(&echo.seen), Arc::clone(&echo.gaps));
        let service = start(echo);
        reached.recv().unwrap();
        let mut last = authority("gen-1");
        for i in 0..70_u32 {
            let mut next = authority("gen-1");
            let st = if i % 2 == 0 { "held" } else { "idle" };
            next.activity
                .insert(SEAT.to_owned(), json!({ "state": st }));
            last = next.clone();
            service.offer(next);
        }
        release.send(()).unwrap();
        for word in 0..1_000 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            assert_eq!(
                ping(&socket(&state), &word.to_string()),
                format!("ok {word}\n")
            );
        }
        assert_eq!(*gaps.lock().unwrap(), 1);
        assert_eq!(*seen.lock().unwrap(), vec![last]);
        drop(service);
    }

    #[test]
    fn authority_gap_closes_registered_client_with_capability_unavailable() {
        use crate::conversation_kit::{Rig, history};
        use serde_json::json;
        use telar_cli::cli::ConversationDriver;

        let mut rig = Rig::new("life-ep-gap", Some(history(2)));
        let mut ui = rig.registered();
        rig.ep.authority_gap();
        let err = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&err["kind"], &err["code"], &err["requestId"]),
            (
                &json!("error"),
                &json!("CAPABILITY_UNAVAILABLE"),
                &json!("r-1")
            )
        );
        assert!(ui.closed(&mut rig));
        assert_eq!(rig.released.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_worker_that_always_has_work_still_stops() {
        let state = socket_dir("life-busy").unwrap();
        let mut echo = Echo::bind(&state);
        echo.busy = true;
        let service = start(echo);
        assert_eq!(ping(&socket(&state), "busy"), "ok busy\n");
        drop(service);
        assert!(!socket(&state).exists());
    }

    #[test]
    fn a_stalled_peer_delays_no_other_peer_and_roots_stay_separate() {
        let (a, b) = (socket_dir("life-a").unwrap(), socket_dir("life-b").unwrap());
        let (first, second) = (start(Echo::bind(&a)), start(Echo::bind(&b)));
        let stuck = stalled(&socket(&a));
        assert_eq!(ping(&socket(&a), "beside"), "ok beside\n");
        drop(first);
        assert!(!socket(&a).exists());
        assert_eq!(ping(&socket(&b), "other"), "ok other\n");
        drop((stuck, second));
        assert!(!socket(&b).exists());
    }
}

#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod host {
    use crate::attach_conversation::tests::CHAT;
    use crate::attach_conversation::tests::install_chat;
    use crate::conversation_kit::{Asked, Keys, Pages, Released, authority, key_path, private_dir};
    use crate::conversation_progress::tests::{Chat, connect};
    use crate::host_runners::tests::World;
    use crate::support::pass_wakeup;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::process::{Child, Command};
    use telar_cli::cli::ConversationEndpoint;
    use telar_scratch::socket_dir;

    fn open(dir: &Path, keys: &Keys) -> Result<ConversationEndpoint, String> {
        let none = Pages(Asked::default(), Released::default(), None);
        ConversationEndpoint::open(dir, &keys.host, authority("gen-1"), Box::new(none))
    }

    #[test]
    fn a_stale_socket_is_reclaimed_and_live_or_foreign_entries_are_refused() {
        let dir = socket_dir("life-stale").unwrap();
        let keys = Keys::new("life-stale");
        let conv = dir.join("conversation");
        private_dir(&conv);
        drop(UnixListener::bind(conv.join("host.sock")).unwrap());
        let live = open(&dir, &keys).unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("live endpoint"), "{err}");
        drop(live);
        assert!(!conv.join("host.sock").exists());
        fs::write(conv.join("host.sock"), "not a socket").unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("foreign entry"), "{err}");
        fs::remove_file(conv.join("host.sock")).unwrap();
        fs::set_permissions(&conv, fs::Permissions::from_mode(0o755)).unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("not a private directory"), "{err}");
    }

    pub(crate) fn term(host: &mut Child) {
        #[expect(
            clippy::disallowed_methods,
            reason = "delivers SIGTERM to the compiled host loop in an integration test"
        )]
        let sent = Command::new("kill")
            .args(["-TERM", &host.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        assert!(host.wait().unwrap().success());
    }

    #[test]
    fn stop_closes_the_endpoint_and_a_restart_needs_a_fresh_handshake() {
        let chat = Chat::new("conv-life-restart", 3);
        let mut host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        chat.wait_socket();
        let mut before = connect(&chat.socket());
        term(&mut host);
        drop(held);
        assert!(!chat.socket().exists());
        assert_eq!(before.read(&mut [0_u8; 8]).unwrap(), 0);
        let mut again = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        chat.wait_socket();
        let offer = chat.hello("surface", "s-000001");
        assert!(offer.starts_with("{\"binding\""), "{offer}");
        term(&mut again);
        drop(held);
    }

    #[test]
    fn a_terminal_only_instance_binds_nothing_and_unset_keys_are_visible() {
        let chat = Chat::new("conv-life-terminal", 1);
        let config = chat.w.dir.join("telar.config.ts");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, text.replace(CHAT, "telar.std/surface/terminal/1")).unwrap();
        chat.w.telar().arg("check").assert().code(0);
        let mut host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        drop(held);
        chat.wait_works(1);
        assert!(!chat.socket().parent().unwrap().exists());
        term(&mut host);
        assert!(
            !chat.host_err().contains("CONVERSATION"),
            "{}",
            chat.host_err()
        );
        let unset = Chat::new("conv-life-unset", 1);
        let mut host = unset.spawn(&["host"], None);
        let (held, _) = unset.hold.accept().unwrap();
        unset.wait_err("CONVERSATION_UNAVAILABLE");
        drop(held);
        unset.wait_works(1);
        assert!(!unset.socket().exists());
        term(&mut host);
    }

    const RELAY: &str = concat!(
        "import { answer, childrenEnded, contract, defineClass, defineInstallation, defineSurface, fields, installation, openChild, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const writer = role(\"writer\", { view: \"all\" });\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [writer, reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const title = fields({ title: t.string({ nonEmpty: true }) });\n",
        "const review = protocol(\"review\", { data: title, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const draft = protocol(\"draft\", { data: title, states: [\"open\", \"waiting\", \"done\"], start: \"open\", final: [\"done\"], children: [review], steps: [step(\"draft\", { from: \"open\", to: \"waiting\", needs: [answer(writer, empty)], then: [openChild(review, { for: reviewer, data: { title: \"Review\" } })] }), step(\"close\", { from: \"waiting\", to: \"done\", needs: [childrenEnded({ allowEmpty: false })] })] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [writer, reviewer], classes: [ops], protocols: [draft, review], root: draft, roster: { seating: {}, caps: {}, bindings: {} } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn install_relay(w: &World, cfg: &Value) {
        fs::write(w.dir.join("installation.ts"), RELAY).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let seat = |surface: &str| {
            format!(
                "{{ mode: \"turn\", surface: \"{surface}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }}"
            )
        };
        let roles = format!(
            "{{ writer: {}, reviewer: {} }}",
            seat("telar.std/surface/terminal/1"),
            seat(CHAT)
        );
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"draft\", data: {{ title: \"Chat\" }} }}], seating: {{ roles: {roles} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    #[test]
    fn a_conversation_role_seated_after_a_terminal_role_opens_the_endpoint_without_a_reload() {
        let chat = Chat::with("conv-life-later", install_relay, |writer| {
            let review = json!({ "sessionId": "sess-chat-2", "currentModelId": "model-a", "usage": writer["usage"] });
            vec![writer, review]
        });
        let mut host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (writer, _) = chat.hold.accept().unwrap();
        assert_eq!(chat.w.payloads("seat-bound").len(), 1);
        drop(writer);
        chat.wait_works(2);
        chat.wait_socket();
        let offer = chat.bound_hello("surface", "s-000002");
        assert!(offer.starts_with("{\"binding\""), "{offer}");
        term(&mut host);
    }

    #[test]
    fn a_missing_surface_key_reports_unavailable_once_across_a_reload_and_keeps_the_operator_route()
    {
        let chat = Chat::with("conv-life-nokey", install_chat, |turn| {
            vec![
                json!({ "sessionId": "sess-chat-1", "currentModelId": "model-a", "usage": turn["usage"] }),
            ]
        });
        fs::remove_file(key_path(&chat.keys.host, "surface", CHAT)).unwrap();
        let mut host = chat.spawn(&["host"], Some(&chat.keys.host));
        chat.wait_socket();
        chat.wait_works(1);
        for _ in 0..2 {
            let refused = chat.bound_hello("surface", "s-000001");
            assert!(refused.contains("UNAUTHORIZED"), "{refused}");
        }
        let offer = chat.bound_hello("operator", "s-000001");
        assert!(offer.starts_with("{\"binding\""), "{offer}");
        let config = chat.w.dir.join("telar.config.ts");
        let text = fs::read_to_string(&config).unwrap();
        let wakeup = pass_wakeup(&chat.w);
        fs::write(
            &config,
            text.replace("pollIntervalMs: 250", "pollIntervalMs: 200"),
        )
        .unwrap();
        chat.wait_passes(wakeup, 3);
        let offer = chat.bound_hello("operator", "s-000001");
        assert!(offer.starts_with("{\"binding\""), "{offer}");
        let refused = chat.bound_hello("surface", "s-000001");
        assert!(refused.contains("UNAUTHORIZED"), "{refused}");
        let err = chat.host_err();
        assert_eq!(err.matches("CONVERSATION_UNAVAILABLE").count(), 1, "{err}");
        assert!(err.contains(&format!("{CHAT} has no usable key")), "{err}");
        assert!(!err.contains("not set"), "{err}");
        term(&mut host);
    }
}
