#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{Page, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_lifecycle::StreamOwner;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scratch::scratch;

    type SnapshotResult = Result<(Vec<Value>, Value), &'static str>;

    struct LiveCheck<'a> {
        b_grp: &'a Binding,
        grp_cur: &'a Value,
        grp_items: &'a [Value],
        combined: &'a str,
        expected_digest: &'a str,
    }

    const CHAT: &str = "acme/surface/chat/1";
    const SESS: &str = "s-batch";

    fn binding(seat: &str, gen_str: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_str.to_owned(),
        }
    }

    fn route(routes: &Routes, (seat, gen_str): (&str, &str), (cwd, path): (&str, &Path)) {
        set_test_route(
            routes,
            seat,
            gen_str,
            SESS,
            (cwd, cwd, &path.display().to_string()),
        );
    }

    fn blocks_row(cwd: &str, uuid: &str, msg_id: Option<&str>, count: usize, tag: &str) -> String {
        let blocks: Vec<Value> = (0..count)
            .map(|i| json!({ "type": "text", "text": format!("{tag}-{i}") }))
            .collect();
        let mut message = json!({
            "role": "assistant",
            "model": "claude-opus-4-5",
            "content": blocks,
        });
        if let (Some(id), Some(obj)) = (msg_id, message.as_object_mut()) {
            obj.insert(String::from("id"), json!(id));
        }
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": uuid,
                "sessionId": SESS,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": message,
            })
        )
    }

    fn hidden_row(cwd: &str, idx: usize) -> String {
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": format!("h-{idx}"),
                "sessionId": SESS,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": {
                    "id": format!("mh-{idx}"),
                    "role": "assistant",
                    "model": "claude-opus-4-5",
                    "content": [{ "type": "thinking", "thinking": format!("secret-{idx}") }],
                },
            })
        )
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn drain_page(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> Result<Page, &'static str> {
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            match hist.page(b, owner, (req, from), &mut tb) {
                Paged::Ready(p) => return Ok(p),
                Paged::Pending => {}
                Paged::Unavailable => return Err("CAPABILITY_UNAVAILABLE"),
            }
        }
        Err("TIMED_OUT")
    }

    fn collect_snapshot(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> SnapshotResult {
        let first = drain_page(hist, b, owner, req, None)?;
        let mut all = first.items;
        let mut cur = first.cursor;
        let mut complete = first.complete;
        let mut steps = 0_usize;
        while !complete {
            steps = steps.saturating_add(1);
            if steps >= 256 {
                return Err("TIMED_OUT");
            }
            let mut tb = TurnBudget::fresh();
            match hist.next(b, owner, &cur, &mut tb) {
                Paged::Ready(p) => {
                    all.extend(p.items);
                    cur = p.cursor;
                    complete = p.complete;
                }
                Paged::Pending => {}
                Paged::Unavailable => return Err("CAPABILITY_UNAVAILABLE"),
            }
        }
        Ok((all, cur))
    }

    fn drain_live_upserts(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        expected: usize,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let batch = hist.changes(b, owner, &mut tb).expect("live tail failed");
            out.extend(batch.into_iter().map(|(_, item)| item));
            if out.len() >= expected {
                break;
            }
        }
        out
    }

    fn fold_by_order(base: &[Value], updates: &[Value]) -> Vec<Value> {
        let mut map: Vec<Value> = base.to_vec();
        for item in updates {
            let ord_u64: u64 = serde_json::from_value(item["order"].clone()).unwrap();
            let ord = usize::try_from(ord_u64).unwrap();
            if ord < map.len() {
                assert_eq!(map[ord]["id"], item["id"]);
                map[ord] = item.clone();
            } else {
                assert_eq!(ord, map.len());
                map.push(item.clone());
            }
        }
        map
    }

    fn assert_pair_case(
        hist: &mut NativeHistory,
        routes: &Routes,
        (tdir, cwd): (&Path, &str),
        (tag, n, want_commits): (&str, usize, usize),
    ) {
        let r1 = blocks_row(
            cwd,
            &format!("u1-{tag}"),
            Some(&format!("m1-{tag}")),
            n,
            "a",
        );
        let r2 = blocks_row(
            cwd,
            &format!("u2-{tag}"),
            Some(&format!("m2-{tag}")),
            n,
            "b",
        );
        let combined = format!("{r1}{r2}");
        let expected_digest = sha256_bytes_hex(combined.as_bytes());
        let p_grouped = tdir.join(format!("{tag}-grouped.jsonl"));
        fs::write(&p_grouped, &combined).unwrap();
        let b_grp = binding(&format!("s-grp-{tag}"), "g1");
        route(routes, (&b_grp.seat, "g1"), (cwd, &p_grouped));
        let (grp_items, grp_cur) = collect_snapshot(hist, &b_grp, StreamOwner(1), "r-grp").unwrap();
        assert_eq!(grp_items.len(), n.saturating_mul(2));
        let st_grp = hist.stream_state_for_test(&b_grp).unwrap();
        assert_eq!(st_grp.committed_end, u64::try_from(combined.len()).unwrap());
        assert_eq!(
            (st_grp.line, st_grp.next_order, st_grp.batch_commits),
            (2, u64::try_from(n.saturating_mul(2)).unwrap(), want_commits)
        );
        assert_eq!(st_grp.prefix_digest, expected_digest);

        assert_split_tail_matches(
            hist,
            routes,
            (tdir, cwd),
            (&r1, &r2, tag, n),
            (&grp_items, &st_grp),
        );
        assert_live_and_reconnect_case(
            hist,
            routes,
            (&p_grouped, tdir, cwd),
            &LiveCheck {
                b_grp: &b_grp,
                grp_cur: &grp_cur,
                grp_items: &grp_items,
                combined: &combined,
                expected_digest: &expected_digest,
            },
            (tag, n, want_commits),
        );
    }

    fn assert_split_tail_matches(
        hist: &mut NativeHistory,
        routes: &Routes,
        (tdir, cwd): (&Path, &str),
        (r1, r2, tag, n): (&str, &str, &str, usize),
        (grp_items, st_grp): (
            &[Value],
            &super::super::conversation_history::StreamStateSnapshot,
        ),
    ) {
        let p_split = tdir.join(format!("{tag}-split.jsonl"));
        fs::write(&p_split, r1).unwrap();
        let b_spl = binding(&format!("s-spl-{tag}"), "g1");
        route(routes, (&b_spl.seat, "g1"), (cwd, &p_split));
        let (spl_first, _) = collect_snapshot(hist, &b_spl, StreamOwner(2), "r-spl").unwrap();
        append_str(&p_split, r2);
        hist.inject_dirty_for_test(&b_spl);
        let spl_tail = drain_live_upserts(hist, &b_spl, StreamOwner(2), n);
        assert_eq!(grp_items, fold_by_order(&spl_first, &spl_tail));
        let st_spl = hist.stream_state_for_test(&b_spl).unwrap();
        assert_eq!(
            (
                st_spl.committed_end,
                st_spl.line,
                st_spl.next_order,
                st_spl.prefix_digest
            ),
            (
                st_grp.committed_end,
                st_grp.line,
                st_grp.next_order,
                st_grp.prefix_digest.clone()
            )
        );
    }

    fn assert_live_and_reconnect_case(
        hist: &mut NativeHistory,
        routes: &Routes,
        (p_grouped, tdir, cwd): (&Path, &Path, &str),
        check: &LiveCheck<'_>,
        (tag, n, want_commits): (&str, usize, usize),
    ) {
        let p_live = tdir.join(format!("{tag}-live.jsonl"));
        fs::write(&p_live, "").unwrap();
        let b_live = binding(&format!("s-live-{tag}"), "g1");
        route(routes, (&b_live.seat, "g1"), (cwd, &p_live));
        assert_eq!(
            collect_snapshot(hist, &b_live, StreamOwner(3), "r-live")
                .unwrap()
                .0,
            Vec::<Value>::new()
        );
        append_str(&p_live, check.combined);
        hist.inject_dirty_for_test(&b_live);
        let live_tail = drain_live_upserts(hist, &b_live, StreamOwner(3), n.saturating_mul(2));
        assert_eq!(live_tail, check.grp_items);
        let st_live = hist.stream_state_for_test(&b_live).unwrap();
        assert_eq!(
            (st_live.batch_commits, st_live.prefix_digest.as_str()),
            (want_commits, check.expected_digest)
        );

        hist.release(check.b_grp, StreamOwner(1));
        let small = blocks_row(
            cwd,
            &format!("u3-{tag}"),
            Some(&format!("m3-{tag}")),
            2,
            "c",
        );
        append_str(p_grouped, &small);
        let resumed = drain_page(
            hist,
            check.b_grp,
            StreamOwner(4),
            "r-res",
            Some(check.grp_cur),
        )
        .unwrap();
        assert_eq!(resumed.cursor["epoch"], check.grp_cur["epoch"]);
        assert_eq!(resumed.items.len(), 2);
        let base = u64::try_from(n.saturating_mul(2)).unwrap();
        assert_eq!(resumed.items[0]["order"], json!(base));
        assert_eq!(resumed.items[1]["order"], json!(base.saturating_add(1)));
    }

    #[test]
    fn history_batch_reference_split_two_257_and_two_300_grouped_vs_split_and_controls() {
        let root = scratch("batch-split-pairs").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        for case in [
            ("p256", 256_usize, 1_usize),
            ("p257", 257, 2),
            ("p300", 300, 2),
        ] {
            assert_pair_case(&mut hist, &routes, (&tdir, &cwd), case);
        }
    }

    #[test]
    fn history_batch_reference_split_single_row_limits_and_intrinsic_513_rejection() {
        let root = scratch("batch-split-single").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));

        for (tag, count, expect_ok) in [
            ("s300", 300_usize, true),
            ("s512", 512, true),
            ("s513", 513, false),
        ] {
            let path = tdir.join(format!("{tag}.jsonl"));
            fs::write(&path, blocks_row(&cwd, tag, Some(tag), count, tag)).unwrap();
            let b = binding(&format!("seat-{tag}"), "g1");
            route(&routes, (&b.seat, "g1"), (&cwd, &path));
            let res = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-1");
            if expect_ok {
                let (items, _) = res.unwrap();
                assert_eq!(items.len(), count);
                assert_eq!(hist.stream_state_for_test(&b).unwrap().batch_commits, 1);
            } else {
                assert_eq!(res, Err("CAPABILITY_UNAVAILABLE"));
            }
        }
    }

    #[test]
    fn history_batch_reference_split_aliases_repeated_keys_hidden_rows_and_revisions_across_cut() {
        let root = scratch("batch-split-aliases").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));

        let r1 = blocks_row(&cwd, "u-a", Some("m-a"), 257, "v0");
        let h1 = hidden_row(&cwd, 1);
        let r2 = blocks_row(&cwd, "u-b", Some("m-b"), 257, "b0");
        let h2 = hidden_row(&cwd, 2);
        let r3 = blocks_row(&cwd, "u-a", None, 2, "v1");
        let r4 = blocks_row(&cwd, "u-b", None, 2, "b1");
        let full = format!("{r1}{h1}{r2}{h2}{r3}{r4}");

        let p_grp = tdir.join("alias-grp.jsonl");
        fs::write(&p_grp, &full).unwrap();
        let b_grp = binding("seat-ag", "g1");
        route(&routes, ("seat-ag", "g1"), (&cwd, &p_grp));
        let (grp_items, _) = collect_snapshot(&mut hist, &b_grp, StreamOwner(1), "r-1").unwrap();
        assert_eq!(grp_items.len(), 514);
        assert_eq!(grp_items[0]["id"], json!("assistant:m:m-a:0"));
        assert_eq!(grp_items[0]["revision"], json!(4));
        assert_eq!(grp_items[0]["text"], json!("v1-0"));
        assert_eq!(grp_items[1]["revision"], json!(4));
        assert_eq!(grp_items[2]["revision"], json!(0));
        assert_eq!(grp_items[257]["id"], json!("assistant:m:m-b:0"));
        assert_eq!(grp_items[257]["revision"], json!(5));
        assert_eq!(grp_items[257]["text"], json!("b1-0"));
        let st_grp = hist.stream_state_for_test(&b_grp).unwrap();
        assert_eq!((st_grp.line, st_grp.next_order), (6, 514));
        assert_eq!(st_grp.prefix_digest, sha256_bytes_hex(full.as_bytes()));

        let p_rep = tdir.join("repeated.jsonl");
        let rep1 = blocks_row(&cwd, "u-r", Some("m-r"), 257, "old");
        let rep2 = blocks_row(&cwd, "u-r", None, 257, "new");
        fs::write(&p_rep, format!("{rep1}{rep2}")).unwrap();
        let b_rep = binding("seat-rep", "g1");
        route(&routes, ("seat-rep", "g1"), (&cwd, &p_rep));
        let (rep_items, _) = collect_snapshot(&mut hist, &b_rep, StreamOwner(2), "r-2").unwrap();
        assert_eq!(rep_items.len(), 257);
        assert_eq!(rep_items[0]["revision"], json!(1));
        assert_eq!(rep_items[0]["text"], json!("new-0"));
        assert_eq!(hist.stream_state_for_test(&b_rep).unwrap().batch_commits, 1);
    }

    #[test]
    fn history_batch_reference_split_atomic_failure_after_first_batch_preserves_prefix() {
        let root = scratch("batch-split-atomic").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));

        let p_open = tdir.join("open-fail.jsonl");
        let ok257 = blocks_row(&cwd, "u-ok", Some("m-ok"), 257, "ok");
        let bad513 = blocks_row(&cwd, "u-bad", Some("m-bad"), 513, "bad");
        fs::write(&p_open, format!("{ok257}{bad513}")).unwrap();
        let b_open = binding("seat-of", "g1");
        route(&routes, ("seat-of", "g1"), (&cwd, &p_open));
        assert_eq!(
            collect_snapshot(&mut hist, &b_open, StreamOwner(1), "r-1"),
            Err("CAPABILITY_UNAVAILABLE")
        );

        let p_live = tdir.join("live-fail.jsonl");
        fs::write(&p_live, "").unwrap();
        let b_live = binding("seat-lf", "g1");
        route(&routes, ("seat-lf", "g1"), (&cwd, &p_live));
        let (init, _) = collect_snapshot(&mut hist, &b_live, StreamOwner(2), "r-2").unwrap();
        assert_eq!(init, Vec::<Value>::new());
        append_str(&p_live, &format!("{ok257}{bad513}"));
        hist.inject_dirty_for_test(&b_live);
        let mut saw_err = false;
        let mut got = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            if let Some(u) = hist.changes(&b_live, StreamOwner(2), &mut tb) {
                got.extend(u);
            } else {
                saw_err = true;
                break;
            }
        }
        assert!(saw_err);
        assert!(got.len() <= 257);
    }
}
