#[cfg(test)]
pub(super) mod tests {
    use super::super::conversation_auth::{Binding, Credentials, Purpose, Transcript};
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, reinstall, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::{Authority, ConversationDriver};
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use super::super::home::InstallationHome;
    use super::super::host::load_host_state;
    use super::super::host_runner_test::unresolved_launch_crash::test_cli_env;
    use super::super::js_transport::{HostBridges, JsPool};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_js::{JsPlugin, Limits, VerifiedModule};
    use telar_powers::process::CallDeadline;
    use telar_scenario::plugin::{PluginTransport, StdioFrame, decode_wire_frame};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const CHAT2: &str = "acme/surface/chat/2";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const SEAT3: &str = "s-000003";
    const TURN_CAP: usize = 262_144;
    const MAX_STAGED_BYTES: usize = 1_048_576;

    fn binding_for(surface: &str, seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: surface.to_owned(),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn write_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().saturating_mul(2));
        for b in bytes {
            use core::fmt::Write as _;
            write!(&mut out, "{b:02x}").unwrap();
        }
        out
    }

    fn write_surface_key(dir: &Path, surface: &str, key: [u8; 32]) {
        let name = sha256_bytes_hex(format!("acme\0surface\0{surface}").as_bytes());
        let path = dir.join(name);
        fs::write(&path, format!("{}\n", write_hex(&key))).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn auth_surfaces_and_seats(surfaces: &[&str], seats: &[(&str, &str)]) -> Authority {
        Authority {
            instance: String::from("acme"),
            surfaces: surfaces.iter().map(|s| (*s).to_owned()).collect(),
            seats: seats
                .iter()
                .map(|(s, g)| ((*s).to_owned(), (*g).to_owned()))
                .collect(),
            activity: BTreeMap::new(),
        }
    }

    fn handshake_surface(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut ClientSock,
        (surface, seat): (&str, &str),
        creds: &Path,
    ) {
        let nonce = write_hex(&[17_u8; 32]);
        sock.send(
            &json!({
                "auth": "telar.conversation-auth/1",
                "purpose": "surface",
                "surface": surface,
                "seat": seat,
                "nonce": nonce
            })
            .to_string(),
        );
        let _ = ep.turn_clock(clock);
        let offer = sock.drain().1.into_iter().next().unwrap();
        let binding: Binding = serde_json::from_value(offer["binding"].clone()).unwrap();
        let t = Transcript {
            purpose: Purpose::Surface,
            binding: &binding,
            epoch: offer["epoch"].as_str().unwrap(),
            nonce: &nonce,
            challenge: offer["challenge"].as_str().unwrap(),
        };
        let key = Credentials::open(creds)
            .unwrap()
            .key("acme", Purpose::Surface, surface)
            .unwrap();
        let proof = key.prove("peer", &t).unwrap();
        sock.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn_clock(clock);
        let (_, frames) = sock.drain();
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
    }

    fn frame_for(binding: &Binding, kind: &str, body: &Value) -> String {
        let mut f = json!({
            "format": "telar.conversation/1",
            "kind": kind,
            "instance": binding.instance,
            "surface": binding.surface,
            "seat": binding.seat,
            "generation": binding.generation
        });
        for (k, v) in body.as_object().unwrap() {
            f[k] = v.clone();
        }
        f.to_string()
    }

    fn append_raw(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn blocks_row(cwd: &str, uuid: &str, count: usize, prefix: &str) -> String {
        let blocks: Vec<Value> = (0..count)
            .map(|i| json!({ "type": "text", "text": format!("{prefix}{i}") }))
            .collect();
        json!({
            "sessionId": "s1",
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    fn assert_all_seats_bounded(tag: &str, step: usize) {
        for (seat, obs) in observe::snapshot() {
            assert!(
                obs.read <= TURN_CAP,
                "{tag} turn {step}: {seat} read {} > {TURN_CAP}",
                obs.read
            );
            assert!(
                obs.hash.saturating_add(obs.js_source_digest) <= TURN_CAP,
                "{tag} turn {step}: {seat} hash {} > {TURN_CAP}",
                obs.hash.saturating_add(obs.js_source_digest)
            );
            assert!(
                obs.total_encode() <= TURN_CAP,
                "{tag} turn {step}: {seat} encode {} (enc={} req={} resp={}) > {TURN_CAP}",
                obs.total_encode(),
                obs.encode,
                obs.bridge_req,
                obs.bridge_resp
            );
        }
    }

    fn push_snapshot_frame(f: &Value, items: &mut Vec<Value>, tag: &str) -> Option<Value> {
        assert_ne!(
            f["kind"],
            json!("error"),
            "{tag}: unexpected error frame {f}"
        );
        if f["kind"] != json!("snapshot") {
            return None;
        }
        let arr = f["items"].as_array()?;
        items.extend(arr.iter().cloned());
        (f["complete"] == json!(true)).then(|| f["cursor"].clone())
    }

    fn drain_snapshot_turn(
        ui: &mut ClientSock,
        items: &mut Vec<Value>,
        tag: &str,
    ) -> Option<Value> {
        for f in ui.drain().1 {
            if let Some(cur) = push_snapshot_frame(&f, items, tag) {
                return Some(cur);
            }
        }
        None
    }

    fn collect_snapshot_unchecked(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        tag: &str,
    ) -> (Vec<Value>, Value) {
        let mut items = Vec::new();
        for step in 0..512_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_all_seats_bounded(tag, step);
            if let Some(cur) = drain_snapshot_turn(ui, &mut items, tag) {
                return (items, cur);
            }
        }
        panic!("{tag}: snapshot never completed");
    }

    fn drain_upserts_turn(ui: &mut ClientSock, items: &mut Vec<Value>, tag: &str) {
        for f in ui.drain().1 {
            assert_ne!(
                f["kind"],
                json!("error"),
                "{tag}: unexpected error frame {f}"
            );
            if f["kind"] == json!("upsert") {
                items.push(f["item"].clone());
            }
        }
    }

    fn collect_upserts_unchecked(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        want: usize,
        tag: &str,
    ) -> Vec<Value> {
        let mut items = Vec::new();
        for step in 0..512_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_all_seats_bounded(tag, step);
            drain_upserts_turn(ui, &mut items, tag);
            if items.len() >= want {
                return items;
            }
        }
        panic!("{tag}: received only {} of {want} upserts", items.len());
    }

    fn assert_500_items(items: &[Value], uuid: &str, prefix: &str, rev: u64) {
        assert_eq!(items.len(), 500);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item["id"], json!(format!("user:u:{uuid}:{i}")));
            assert_eq!(item["order"], json!(i));
            assert_eq!(item["revision"], json!(rev));
            assert_eq!(item["text"], json!(format!("{prefix}{i}")));
        }
    }

    struct SingleEp {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        creds: PathBuf,
        cwd: String,
        file: PathBuf,
    }

    fn open_single_ep(label: &str, initial_body: &str) -> SingleEp {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("s1.jsonl");
        fs::write(&file, initial_body.replace("__CWD__", &cwd)).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(hist);
        let ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        SingleEp {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            creds,
            cwd,
            file,
        }
    }

    #[test]
    fn history_bridge_r2_finding_1_500_block_separate_chunk_revision() {
        let uuid = "字".repeat(1_000);
        let row1 = format!("{}\n", blocks_row("__CWD__", &uuid, 500, "a"));
        let mut fx = open_single_ep("r2-f1", &row1);
        observe::reset_stage_retained();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-1" })));
        let (first_items, cur) =
            collect_snapshot_unchecked(&mut fx.ep, &fx.clock, &mut ui1, "f1-open");
        assert_500_items(&first_items, &uuid, "a", 0);
        let (open_live, peak_open) = observe::stage_retained_snapshot();
        assert!(
            peak_open <= MAX_STAGED_BYTES,
            "open retained {peak_open} > {MAX_STAGED_BYTES}"
        );
        assert_eq!(open_live, 0);
        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-1", "cursor": cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        append_raw(
            &fx.file,
            &format!("{}\n", blocks_row(&fx.cwd, &uuid, 500, "b")),
        );
        let revised = collect_upserts_unchecked(&mut fx.ep, &fx.clock, &mut ui1, 500, "f1-rev");
        assert_500_items(&revised, &uuid, "b", 1);
        let (rev_live, peak_rev) = observe::stage_retained_snapshot();
        assert!(
            peak_rev <= MAX_STAGED_BYTES,
            "revision retained {peak_rev} > {MAX_STAGED_BYTES}"
        );
        assert_eq!(rev_live, 0);
        drop(ui1);
        let _ = fx.ep.turn_clock(&fx.clock);
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-2" })));
        let (reconn, _) = collect_snapshot_unchecked(&mut fx.ep, &fx.clock, &mut ui2, "f1-reconn");
        assert_500_items(&reconn, &uuid, "b", 1);
    }

    fn send_and_wait_frame(
        fx: &mut SingleEp,
        ui: &mut ClientSock,
        wire: &str,
        tag: &str,
        pred: impl Fn(&Value) -> bool,
    ) -> Value {
        let bytes = wire.as_bytes();
        let mut off = 0_usize;
        for step in 0..128_usize {
            if off < bytes.len() {
                let end = off.saturating_add(32_768).min(bytes.len());
                ui.send_raw_nonblocking(&bytes[off..end], &mut off);
            }
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_all_seats_bounded(tag, step);
            assert_eq!(
                observe::seat_bytes("_unscoped").total_encode(),
                0,
                "{tag} turn {step}: unscoped encode bytes"
            );
            if let Some(f) = ui.drain().1.into_iter().find(&pred) {
                return f;
            }
        }
        assert_eq!(off, bytes.len(), "incomplete request");
        panic!(
            "{tag}: request complete ({off}), partial reply {} bytes",
            ui.buf.len()
        );
    }

    fn matched_oversized_registration(capacity: usize) {
        let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "hi"));
        let mut fx = open_single_ep("matched-gap", &row);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        assert_eq!(fx.ep.peers.len(), 1);
        if capacity > 0 {
            for peer in fx.ep.peers.values() {
                peer.io.set_fixture_send_capacity(capacity).unwrap();
            }
        }
        let request = "q".repeat(600_000);
        let wire = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": request }))
        );
        let reply = send_and_wait_frame(&mut fx, &mut ui, &wire, "matched-gap", |f| {
            f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
        });
        assert_eq!(reply["requestId"], json!(request));
    }

    #[test]
    fn matched_ordinary_response() {
        matched_oversized_registration(0);
    }

    #[test]
    fn matched_wide_response() {
        matched_oversized_registration(65_536);
    }

    #[test]
    fn matched_constrained_response() {
        matched_oversized_registration(if cfg!(target_os = "macos") {
            4096
        } else {
            2048
        });
    }

    fn verify_oversized_gap_budget(fx: &mut SingleEp) {
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        let req_big = "q".repeat(600_000);
        let oversized_register = format!(
            "{}\n",
            ui2.frame("register", &json!({ "requestId": req_big }))
        );
        let err2 = send_and_wait_frame(fx, &mut ui2, &oversized_register, "f2-gap600", |f| {
            f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
        });
        assert_eq!(err2["requestId"], json!(req_big));
    }

    #[test]
    fn history_bridge_r2_finding_2_300k_register_and_error_budget() {
        let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "hi"));
        let mut fx = open_single_ep("r2-f2", &row);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let req300 = "r".repeat(300_000);
        let reg_wire = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": req300 }))
        );
        let snap = send_and_wait_frame(&mut fx, &mut ui, &reg_wire, "f2-reg300", |f| {
            f["kind"] == json!("snapshot") && f["complete"] == json!(true)
        });
        assert_eq!(snap["requestId"], json!(req300));
        let sub_wire = format!(
            "{}\n",
            ui.frame("submit", &json!({ "requestId": req300, "text": "hello" }))
        );
        let err1 = send_and_wait_frame(&mut fx, &mut ui, &sub_wire, "f2-err300", |f| {
            f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
        });
        assert_eq!(err1["requestId"], json!(req300));
        drop(ui);
        let _ = fx.ep.turn_clock(&fx.clock);
        verify_oversized_gap_budget(&mut fx);
    }

    fn load_finding_3_plugin() -> JsPlugin {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "p3", capabilities: [], opens: [], fills: [], wraps: [] };
class Boxed { constructor() { this.a = 1; } }
export function call(frame) {
  const m = frame.args.mode;
  if (m === "big") return { type: "answer", id: frame.id, value: { s: "x".repeat(50000) } };
  if (m === "big_utf8") return { type: "answer", id: frame.id, value: { s: "字".repeat(100000) } };
  if (m === "big_key") return { type: "answer", id: frame.id, value: { ["k".repeat(50000)]: 1 } };
  if (m === "throw") throw new Error("boom-" + "z".repeat(4000));
  if (m === "partial_throw") return { type: "answer", id: frame.id, value: { a: "x".repeat(180), get b() { throw new Error("e".repeat(4000)); } } };
  if (m === "partial_big") return { type: "answer", id: frame.id, value: { a: "x".repeat(180), b: "y".repeat(50000) } };
  if (m === "class_inst") return { type: "answer", id: frame.id, value: new Boxed() };
  if (m === "date_inst") return { type: "answer", id: frame.id, value: new Date(0) };
  return { type: "answer", id: frame.id, value: { ok: true } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut plugin = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
        drop(plugin.declare_line().unwrap());
        plugin
    }

    #[test]
    fn history_bridge_r2_finding_3_quickjs_preflight_and_plain_object() {
        let mut plugin = load_finding_3_plugin();
        for mode in ["big", "big_utf8", "big_key"] {
            let req =
                format!(r#"{{"type":"call","id":"1","point":"p","args":{{"mode":"{mode}"}}}}"#);
            let (err_bytes, res) = plugin.call_line_bounded(&req, 256, || false);
            assert!(res.is_err(), "{mode} must fail");
            let prod = plugin.last_bounded_production();
            assert!(
                prod.converted_str <= 256 && prod.converted_key <= 256,
                "{mode}: excess pre-cap conversion str={} key={}",
                prod.converted_str,
                prod.converted_key
            );
            assert!(
                err_bytes <= 256 && prod.sink.saturating_add(prod.error_message) <= 256,
                "{mode}: produced exceeded cap (err={err_bytes}, sink={}, msg={})",
                prod.sink,
                prod.error_message
            );
        }
        for mode in ["throw", "partial_throw", "partial_big"] {
            let req =
                format!(r#"{{"type":"call","id":"2","point":"p","args":{{"mode":"{mode}"}}}}"#);
            let (err_bytes, res) = plugin.call_line_bounded(&req, 256, || false);
            assert!(res.is_err(), "{mode} must fail");
            let prod = plugin.last_bounded_production();
            assert!(
                prod.converted_err <= 256 && prod.converted_str <= 256,
                "{mode}: excess conversion err={} str={}",
                prod.converted_err,
                prod.converted_str
            );
            assert!(err_bytes <= 256, "{mode}: err_bytes {err_bytes} > 256");
        }
        for mode in ["class_inst", "date_inst"] {
            let req =
                format!(r#"{{"type":"call","id":"3","point":"p","args":{{"mode":"{mode}"}}}}"#);
            let (_, res) = plugin.call_line_bounded(&req, 256, || false);
            assert!(res.is_err(), "{mode}: non-plain object must be rejected");
        }
    }

    struct ChurnSetup {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
        cwd: String,
        f1_big: PathBuf,
        f2: PathBuf,
    }

    fn seed_three_churn_routes(
        routes: &super::super::conversation_history::Routes,
        cwd: &str,
        files: (&Path, &Path, &Path),
    ) {
        let big = "\"".repeat(70_000);
        fs::write(files.0, format!("{}\n", user_line("s1", cwd, "u1", &big))).unwrap();
        fs::write(
            files.1,
            format!("{}\n", user_line("s2", cwd, "u2", "s2-init")),
        )
        .unwrap();
        fs::write(
            files.2,
            format!("{}\n", user_line("s3", cwd, "u3", "s3-ok")),
        )
        .unwrap();
        for (seat, gen_id, sess, path) in [
            (SEAT1, "gen-1", "s1", files.0),
            (SEAT2, "gen-2", "s2", files.1),
            (SEAT3, "gen-3", "s3", files.2),
        ] {
            set_test_route(
                routes,
                seat,
                gen_id,
                sess,
                (cwd, cwd, &path.display().to_string()),
            );
        }
    }

    fn setup_same_seat_churn(label: &str) -> ChurnSetup {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        write_surface_key(&creds, CHAT2, [8_u8; 32]);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1_big, f2, f3) = (
            dir.join("s1.jsonl"),
            dir.join("s2.jsonl"),
            dir.join("s3.jsonl"),
        );
        seed_three_churn_routes(&routes, &cwd, (&f1_big, &f2, &f3));
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let auth = auth_surfaces_and_seats(
            &[CHAT, CHAT2],
            &[(SEAT1, "gen-1"), (SEAT2, "gen-2"), (SEAT3, "gen-3")],
        );
        let ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        ChurnSetup {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            hist,
            creds,
            cwd,
            f1_big,
            f2,
        }
    }

    fn register_and_ack_surface(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        (surface, seat, gen_id, req): (&str, &str, &str, &str),
    ) -> ClientSock {
        let mut ui = ClientSock::connect(ep.socket());
        handshake_surface(ep, clock, &mut ui, (surface, seat), creds);
        let b = binding_for(surface, seat, gen_id);
        ui.send(&frame_for(&b, "register", &json!({ "requestId": req })));
        let (_, cur) = collect_snapshot_unchecked(ep, clock, &mut ui, req);
        let ack_before = ep.counters().ack_accepted;
        ui.send(&frame_for(
            &b,
            "ack",
            &json!({ "requestId": req, "cursor": cur }),
        ));
        for _ in 0..16 {
            let _ = ep.turn_clock(clock);
            if ep.counters().ack_accepted > ack_before {
                break;
            }
        }
        assert!(
            ep.counters().ack_accepted > ack_before,
            "{req}: ack not accepted"
        );
        ui
    }

    fn wait_active_stage(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
    ) {
        for _ in 0..8 {
            let _ = ep.turn_clock(clock);
            if !hist.lock().unwrap().active_stage_ids_for_test().is_empty() {
                return;
            }
        }
        panic!("churn cycle never entered active stage");
    }

    fn run_one_churn_cycle(
        s: &mut ChurnSetup,
        ui_b: &mut ClientSock,
        (both, only_b): (&Authority, &Authority),
        cycle: usize,
    ) {
        let b1a = binding_for(CHAT, SEAT1, "gen-1");
        s.ep.set_authority(both.clone());
        let mut ui_a = ClientSock::connect(s.ep.socket());
        handshake_surface(&mut s.ep, &s.clock, &mut ui_a, (CHAT, SEAT1), &s.creds);
        ui_a.send(&frame_for(
            &b1a,
            "register",
            &json!({ "requestId": format!("r-a-{cycle}") }),
        ));
        wait_active_stage(&mut s.ep, &s.clock, &s.hist);
        s.ep.set_authority(only_b.clone());
        observe::reset();
        let _ = s.ep.turn_clock(&s.clock);
        assert_eq!(observe::seat_bytes("_unscoped").total_encode(), 0);
        drop(ui_a);
        if cycle % 16 == 15 {
            let tag = format!("live-{cycle}");
            append_raw(
                &s.f1_big,
                &format!("{}\n", user_line("s1", &s.cwd, &tag, &tag)),
            );
            drop(collect_upserts_unchecked(
                &mut s.ep,
                &s.clock,
                ui_b,
                1,
                &format!("f4-ui-b-cycle-{cycle}"),
            ));
        }
    }

    #[test]
    fn history_bridge_r2_finding_4_same_seat_surviving_surface_churn() {
        let mut s = setup_same_seat_churn("r2-f4");
        let mut ui_b = register_and_ack_surface(
            &mut s.ep,
            &s.clock,
            &s.creds,
            (CHAT2, SEAT1, "gen-1", "r-b"),
        );
        let mut ui_s2 = register_and_ack_surface(
            &mut s.ep,
            &s.clock,
            &s.creds,
            (CHAT2, SEAT2, "gen-2", "r-s2"),
        );
        let seats = [(SEAT1, "gen-1"), (SEAT2, "gen-2"), (SEAT3, "gen-3")];
        let both = auth_surfaces_and_seats(&[CHAT, CHAT2], &seats);
        let only_b = auth_surfaces_and_seats(&[CHAT2], &seats);
        for cycle in 0..64_usize {
            run_one_churn_cycle(&mut s, &mut ui_b, (&both, &only_b), cycle);
        }
        s.ep.set_authority(both);
        append_raw(
            &s.f2,
            &format!("{}\n", user_line("s2", &s.cwd, "s2-after", "s2-after")),
        );
        drop(collect_upserts_unchecked(
            &mut s.ep, &s.clock, &mut ui_s2, 1, "f4-ui-s2",
        ));
        let mut ui_s3 = ClientSock::connect(s.ep.socket());
        handshake_surface(&mut s.ep, &s.clock, &mut ui_s3, (CHAT, SEAT3), &s.creds);
        let b3 = binding_for(CHAT, SEAT3, "gen-3");
        ui_s3.send(&frame_for(&b3, "register", &json!({ "requestId": "r-s3" })));
        let (items_s3, _) = collect_snapshot_unchecked(&mut s.ep, &s.clock, &mut ui_s3, "f4-s3");
        assert_eq!(items_s3.len(), 1);
        assert_eq!(items_s3[0]["text"], json!("s3-ok"));
    }

    fn probe_pool_drop_count(pool: &JsPool, stage_ids: &[String], cwd: &str) -> u64 {
        let mut tr = pool
            .acquire_powers(HostBridges::default(), CallDeadline::default_call())
            .unwrap();
        let profile = json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": "acct-test",
            "cfg": {
                "executable": "/bin/echo",
                "args": [],
                "env": { "CLAUDE_CONFIG_DIR": cwd },
                "transcriptLayout": "claude-project"
            }
        });
        let req = json!({
            "type": "call",
            "id": "drop-probe",
            "point": "runtime:history",
            "args": {
                "runtime": "telar.std/runtime/acp/1",
                "profile": profile,
                "session": "s1",
                "context": {
                    "cwd": cwd,
                    "reducer": { "phase": "drop", "stageIds": stage_ids, "line": 0 }
                },
                "transcript": ""
            }
        });
        let call = decode_wire_frame(&req.to_string()).unwrap();
        let ans = tr.exchange(&call, CallDeadline::default_call()).unwrap();
        let dropped: u64 = match ans {
            StdioFrame::Answer { value, .. } => {
                assert_eq!(value["phase"], json!("drop"), "bad drop reply: {value}");
                serde_json::from_value(value["dropped"].clone()).unwrap()
            }
            other @ (StdioFrame::Declare { .. }
            | StdioFrame::Call { .. }
            | StdioFrame::Error { .. }) => {
                panic!("unexpected drop probe frame: {other:?}")
            }
        };
        pool.release(tr);
        dropped
    }

    fn stage_one_inflight(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> Vec<String> {
        for _ in 0..8 {
            drop(hist.page(b, owner, (req, None), &mut TurnBudget::fresh()));
            let ids = hist.active_stage_ids_for_test();
            if !ids.is_empty() {
                return ids;
            }
        }
        panic!("never reached an in-flight stage");
    }

    fn bind_two_pool_routes(
        routes: &super::super::conversation_history::Routes,
        cwd: &str,
        f1: &Path,
        f2: &Path,
    ) {
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "s1",
            (cwd, cwd, &f1.display().to_string()),
        );
        set_test_route(
            routes,
            SEAT2,
            "gen-2",
            "s2",
            (cwd, cwd, &f2.display().to_string()),
        );
    }

    #[test]
    fn history_bridge_r2_finding_5_world_retire_destroys_staged_pool_context() {
        let root = scratch("r2-f5").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let env = test_cli_env(&root);
        let home = InstallationHome::resolve("acme", &env).unwrap();
        let loaded = load_host_state(&root.join("team")).unwrap();
        let pool_a = Arc::clone(loaded.config.js_pool.as_ref().unwrap());
        reinstall(&routes, &loaded.config, &home);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let big = "中".repeat(70_000);
        fs::write(&f1, format!("{}\n", user_line("s1", &cwd, "u1", &big))).unwrap();
        fs::write(&f2, format!("{}\n", user_line("s2", &cwd, "u2", "ok"))).unwrap();
        bind_two_pool_routes(&routes, &cwd, &f1, &f2);
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let (b1, b2) = (
            binding_for(CHAT, SEAT1, "gen-1"),
            binding_for(CHAT, SEAT2, "gen-2"),
        );
        let ids_a = stage_one_inflight(&mut hist, &b1, StreamOwner(1), "r-a");
        let loaded2 = load_host_state(&root.join("team")).unwrap();
        reinstall(&routes, &loaded2.config, &home);
        bind_two_pool_routes(&routes, &cwd, &f1, &f2);
        drop(hist.page(&b2, StreamOwner(2), ("r-b", None), &mut TurnBudget::fresh()));
        let leaked_a = probe_pool_drop_count(&pool_a, &ids_a, &cwd);
        assert_eq!(
            leaked_a, 0,
            "world replacement returned live STAGED_CHUNKS ({ids_a:?}) to JsPool"
        );
        let pool_b = Arc::clone(loaded2.config.js_pool.as_ref().unwrap());
        let ids_b = stage_one_inflight(&mut hist, &b1, StreamOwner(3), "r-c");
        drop(hist);
        let leaked_b = probe_pool_drop_count(&pool_b, &ids_b, &cwd);
        assert_eq!(
            leaked_b, 0,
            "NativeHistory drop returned live STAGED_CHUNKS ({ids_b:?}) to JsPool"
        );
    }

    fn arm_24b_snapshot_cut_seam(fx: &mut SingleEp) {
        let tmp = fx.file.with_extension("tmp");
        let (f_hook, t_hook, c_hook) = (fx.file.clone(), tmp, fx.cwd.clone());
        fx.ep
            .set_delivery_seam(Some(Arc::new(move |point, kind, sent| {
                if point == super::super::conversation_lifecycle::DeliverySeamPoint::AfterPreflight
                    && kind == super::super::conversation_lifecycle::SeamKind::Stream
                    && sent == 24
                {
                    fs::write(
                        &t_hook,
                        format!("{}\n", user_line("s1", &c_hook, "u1", "new")),
                    )
                    .unwrap();
                    fs::rename(&t_hook, &f_hook).unwrap();
                }
            })));
        fx.ep.set_client_write_cap(Some(24));
    }

    #[test]
    fn history_bridge_r2_finding_6_partial_snapshot_boundary_eof() {
        let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "seed"));
        let mut fx = open_single_ep("r2-f6", &row);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        arm_24b_snapshot_cut_seam(&mut fx);
        let mut raw = Vec::new();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-24" })));
        let mut reached_eof = false;
        for _ in 0..32 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let st = ui.pull_eof_checked(&mut raw);
            assert_ne!(st, PullStatus::Err);
            if st == PullStatus::Eof {
                reached_eof = true;
                break;
            }
        }
        assert!(reached_eof, "socket must reach genuine EOF after 24b cut");
        assert_eq!(raw.len(), 48, "got {:?}", String::from_utf8_lossy(&raw));
        assert_eq!(ui.buf.len(), 48);
        assert!(raw.starts_with(b"{\"complete\":true,\"cursor\":{\"epoch\":\""));
    }

    fn verify_49_quiescent_then_due_turn_50(hist: &mut NativeHistory, b: &Binding) {
        for turn in 1..=49_usize {
            assert!(!hist.has_pending_work(b, StreamOwner(1)), "turn {turn}");
            let (m0, _) = hist.metrics_snapshot();
            let ups = hist
                .changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                .unwrap();
            let (m1, _) = hist.metrics_snapshot();
            assert_eq!(ups.len(), 0, "quiescent turn {turn} delivered early");
            assert_eq!(m1.read_bytes, m0.read_bytes, "quiescent turn {turn} read");
            assert_eq!(m1.hash_bytes, m0.hash_bytes, "quiescent turn {turn} hashed");
        }
        assert!(hist.has_pending_work(b, StreamOwner(1)));
        let (due_before, _) = hist.metrics_snapshot();
        let mut got = hist
            .changes(b, StreamOwner(1), &mut TurnBudget::fresh())
            .unwrap();
        let (due_after, _) = hist.metrics_snapshot();
        assert!(
            due_after.read_bytes > due_before.read_bytes
                && due_after.hash_bytes > due_before.hash_bytes
        );
        for _ in 0..16 {
            if !got.is_empty() {
                break;
            }
            got.extend(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1["text"], json!("same-len-row"));
    }

    fn verify_disabled_periodic_negative_control(
        hist: &mut NativeHistory,
        b: &Binding,
        file: &Path,
        cwd: &str,
        with_lf: &str,
    ) {
        let r2 = user_line("s1", cwd, "u-2", "second-frozen");
        fs::write(file, format!("{with_lf}{r2} ")).unwrap();
        for _ in 0..8 {
            drop(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            if !hist.has_pending_work(b, StreamOwner(1)) {
                break;
            }
        }
        hist.disable_periodic_poll_for_test(b);
        fs::write(file, format!("{with_lf}{r2}\n")).unwrap();
        hist.freeze_stamp_to_current_for_test(b);
        let (dis_before, _) = hist.metrics_snapshot();
        for _ in 0..60 {
            assert!(!hist.has_pending_work(b, StreamOwner(1)));
            assert_eq!(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap()
                    .len(),
                0
            );
        }
        let (dis_after, _) = hist.metrics_snapshot();
        assert_eq!(dis_after.read_bytes, dis_before.read_bytes);
        assert_eq!(dis_after.hash_bytes, dis_before.hash_bytes);
    }

    #[test]
    fn history_bridge_r2_finding_8_periodic_poll_exact_boundary() {
        let root = scratch("r2-f8").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("eq.jsonl");
        let base = format!("{}\n", user_line("s1", &cwd, "u-0", &"p".repeat(300_000)));
        let r1 = user_line("s1", &cwd, "u-1", "same-len-row");
        let (with_sp, with_lf) = (format!("{base}{r1} "), format!("{base}{r1}\n"));
        fs::write(&file, &with_sp).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(CHAT, SEAT1, "gen-1");
        for _ in 0..128 {
            if matches!(
                hist.page(&b, StreamOwner(1), ("r-0", None), &mut TurnBudget::fresh()),
                Paged::Ready(_)
            ) {
                break;
            }
        }
        fs::write(&file, &with_lf).unwrap();
        hist.freeze_stamp_to_current_for_test(&b);
        verify_49_quiescent_then_due_turn_50(&mut hist, &b);
        verify_disabled_periodic_negative_control(&mut hist, &b, &file, &cwd, &with_lf);
    }
}
