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

    fn assistant_seed_row(cwd: &str, uuid: &str, msg_id: &str) -> String {
        format!(
            "{}\n",
            json!({
                "sessionId": "s1",
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "type": "assistant",
                "uuid": uuid,
                "message": { "id": msg_id, "role": "assistant", "content": [] }
            })
        )
    }

    fn padded_three_block_assistant(cwd: &str, uuid: &str, target: usize) -> String {
        let mut parts = [
            String::from("b0-"),
            String::from("b1-"),
            String::from("b2-"),
        ];
        let build = |ps: &[String; 3]| {
            let content: Vec<Value> = ps
                .iter()
                .map(|t| json!({ "type": "text", "text": t }))
                .collect();
            format!(
                "{}\n",
                json!({
                    "sessionId": "s1",
                    "cwd": cwd,
                    "timestamp": "2026-12-14T10:00:01.000Z",
                    "type": "assistant",
                    "uuid": uuid,
                    "message": { "role": "assistant", "content": content }
                })
            )
        };
        let pad = target.checked_sub(build(&parts).len()).unwrap();
        let per = pad / 3;
        let rem = pad % 3;
        for (i, p) in parts.iter_mut().enumerate() {
            p.push_str(&"x".repeat(per.saturating_add(usize::from(i < rem))));
        }
        let row = build(&parts);
        assert_eq!(row.len(), target);
        row
    }

    fn padded_two_id_string_row(cwd: &str, target: usize) -> String {
        let build = |text: &str| {
            format!(
                "{}\n",
                json!({
                    "sessionId": "s1",
                    "cwd": cwd,
                    "type": "assistant",
                    "uuid": "z",
                    "message": { "id": "m", "role": "assistant", "content": text }
                })
            )
        };
        let pad = target.checked_sub(build("").len()).unwrap();
        let row = build(&"y".repeat(pad));
        assert_eq!(row.len(), target);
        row
    }

    fn open_transcript(
        label: &str,
        make_body: impl FnOnce(&str) -> String,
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
        fs::write(&f1, make_body(&cwd)).unwrap();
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

    fn collect_open(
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
    fn history_lf_boundary_seeded_3000_alias_and_two_id_string() {
        let anchor = "m".repeat(3_000);
        let (_r1, _s1, mut ep1, c1, mut ui1) = open_transcript("red-lf-alias", |cwd| {
            format!(
                "{}{}",
                assistant_seed_row(cwd, "A", &anchor),
                padded_three_block_assistant(cwd, "A", 1_048_576)
            )
        });
        let res_alias = collect_open(&mut ep1, &c1, &mut ui1).map(|v| v.len());

        let (_r2, _s2, mut ep2, c2, mut ui2) = open_transcript("red-lf-two-id", |cwd| {
            padded_two_id_string_row(cwd, 1_048_576)
        });
        let res_two_id = collect_open(&mut ep2, &c2, &mut ui2).map(|v| v.len());

        assert!(
            res_alias == Ok(3) && res_two_id == Ok(1),
            "1 MiB LF boundary failed on baseline: seeded_3000_alias={res_alias:?}, two_id_string={res_two_id:?}"
        );
    }
}
