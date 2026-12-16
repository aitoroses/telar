#[cfg(test)]
pub(super) use imp::*;
#[cfg(test)]
mod imp {
    use super::super::super::conversation_allocation_test as allocation_counter;
    use super::super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::super::conversation_history_test::tests::{ClientSock, handshake};
    use super::super::super::conversation_host::ConversationDriver;
    use serde_json::{Value, json};
    use std::{fs::OpenOptions, io::Write, path::Path};
    use telar_core::world::ManualClock;
    pub(in super::super) const WARMUP_SEAT: &str = "s-warmup";
    pub(in super::super) fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    pub(in super::super) fn blocks_row(
        cwd: &str,
        sess: &str,
        uuid: &str,
        msg_id: Option<&str>,
        texts: &[String],
    ) -> String {
        let blocks: Vec<Value> = texts
            .iter()
            .map(|t| json!({ "type": "text", "text": t }))
            .collect();
        let mut msg = json!({
            "role": "assistant",
            "model": "claude-opus-4-5",
            "content": blocks,
        });
        if let (Some(id), Some(obj)) = (msg_id, msg.as_object_mut()) {
            obj.insert(String::from("id"), json!(id));
        }
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": uuid,
                "sessionId": sess,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": msg,
            })
        )
    }

    pub(in super::super) fn anchor_3k() -> String {
        "字".repeat(1_000)
    }

    pub(in super::super) fn small_first_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| {
                let n = if i < 170 { 10 } else { 3_040 };
                format!("{tag}-{i:03}-{}", "x".repeat(n))
            })
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    pub(in super::super) fn uniform_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| format!("{tag}-{i:03}-{}", "x".repeat(2_020)))
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    pub(in super::super) fn large_first_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| {
                let n = if i == 0 { 450_000 } else { 1_122 };
                format!("{tag}-{i:03}-{}", "x".repeat(n))
            })
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    pub(in super::super) fn client_got_complete(sock: &mut ClientSock) -> bool {
        let mut done = false;
        allocation_counter::opt_out(|| {
            done = sock
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
        });
        done
    }

    pub(in super::super) fn five_repeated_live_rows(cwd: &str) -> String {
        (0..5_usize)
            .map(|r| {
                blocks_row(
                    cwd,
                    "s1",
                    "u-live-rep",
                    Some("m-live-rep"),
                    &[format!("v{r}-{}", "R".repeat(49_900))],
                )
            })
            .collect()
    }

    pub(in super::super) fn open_inline_repeated_rows(
        cwd: &str,
        anchor: &str,
        base_block: usize,
        repl: usize,
    ) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| format!("a-{i:03}-{}", "x".repeat(base_block)))
            .collect();
        let mut raw = blocks_row(cwd, "s1", anchor, None, &texts);
        raw.push_str(&blocks_row(
            cwd,
            "s1",
            anchor,
            None,
            &[format!("r0-{}", "x".repeat(repl))],
        ));
        for len in 15_000..=15_003_usize {
            raw.push_str(&blocks_row(
                cwd,
                "s1",
                "u-rep-open",
                None,
                &["x".repeat(len)],
            ));
        }
        raw
    }

    pub(in super::super) fn run_warmup_seat(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
    ) -> usize {
        let mut warm = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut warm, ("surface", WARMUP_SEAT), creds);
        let init_info = allocation_counter::measure(|| {
            allocation_counter::opt_out(|| {
                warm.send(&warm.frame("register", &json!({ "requestId": "r-w" })));
            });
            let mut n = 0_usize;
            while n < 64 && !client_got_complete(&mut warm) {
                let _ = ep.turn_clock(clock);
                n = n.saturating_add(1);
            }
            drop(warm);
            let _ = ep.turn_clock(clock);
        });
        usize::try_from(init_info.bytes_max).unwrap_or(usize::MAX)
    }
}
