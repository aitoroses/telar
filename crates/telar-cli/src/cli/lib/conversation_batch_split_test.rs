#[cfg(test)]
mod tests {
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";

    fn x_blocks_row(cwd: &str, uuid: &str, count: usize) -> String {
        let content: Vec<Value> = (0..count)
            .map(|_| json!({ "type": "text", "text": "x" }))
            .collect();
        format!(
            "{}\n",
            json!({
                "sessionId": "s1",
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "type": "user",
                "uuid": uuid,
                "message": { "role": "user", "content": content }
            })
        )
    }

    fn open_pair_fixture(
        label: &str,
        per_row: usize,
    ) -> (
        Scratch,
        Scratch,
        ConversationEndpoint,
        ManualClock,
        ClientSock,
    ) {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let body = format!(
            "{}{}",
            x_blocks_row(&cwd, "u0", per_row),
            x_blocks_row(&cwd, "u1", per_row)
        );
        fs::write(&f1, body).unwrap();
        fs::write(&f2, format!("{}\n", user_line("s2", &cwd, "s2-0", "ok"))).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &f1.display().to_string()),
        );
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &f2.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let turn: TurnWorkMap = Arc::new(Mutex::new(BTreeMap::new()));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth,
            Box::new(PeerMeteredSource { hist, turn }),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-open" })));
        (root, sock_dir, ep, clock, ui)
    }

    fn step_open_frame(
        f: &Value,
        ui: &mut ClientSock,
        items: &mut Vec<Value>,
    ) -> Option<Result<(), String>> {
        if f["kind"] == json!("error") {
            return Some(Err(f["code"].as_str().unwrap_or("UNKNOWN").to_owned()));
        }
        if f["kind"] != json!("snapshot") {
            return None;
        }
        items.extend(f["items"].as_array()?.iter().cloned());
        if f["complete"] == json!(true) {
            return Some(Ok(()));
        }
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": f["requestId"], "cursor": f["cursor"] }),
        ));
        None
    }

    fn drain_open_turn(ui: &mut ClientSock, items: &mut Vec<Value>) -> Option<Result<(), String>> {
        for f in ui.drain().1 {
            if let Some(done) = step_open_frame(&f, ui, items) {
                return Some(done);
            }
        }
        None
    }

    fn collect_open_result(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
    ) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        for _ in 0..400_usize {
            let _ = ep.turn_clock(clock);
            if let Some(done) = drain_open_turn(ui, &mut items) {
                return done.map(|()| items);
            }
        }
        Err(String::from("TIMED_OUT"))
    }

    #[test]
    fn history_batch_reference_split_two_257_and_two_300_rows() {
        let (_r0, _s0, mut ep0, c0, mut ui0) = open_pair_fixture("red-pair-256", 256);
        let ok_256 = collect_open_result(&mut ep0, &c0, &mut ui0).unwrap();
        assert_eq!(ok_256.len(), 512, "256+256 control must produce 512 items");

        let (_r1, _s1, mut ep1, c1, mut ui1) = open_pair_fixture("red-pair-257", 257);
        let res_257 = collect_open_result(&mut ep1, &c1, &mut ui1);

        let (_r2, _s2, mut ep2, c2, mut ui2) = open_pair_fixture("red-pair-300", 300);
        let res_300 = collect_open_result(&mut ep2, &c2, &mut ui2);

        let got_257 = res_257.as_ref().map(Vec::len);
        let got_300 = res_300.as_ref().map(Vec::len);
        assert!(
            got_257 == Ok(514) && got_300 == Ok(600),
            "grouped reference split failed on baseline: 257+257={got_257:?}, 300+300={got_300:?}"
        );
    }
}
