#[cfg(test)]
pub(super) mod tests {
    use super::super::attach_transcript::Transcript;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{Page, Paged, SnapshotSource};
    use super::super::conversation_history::{
        NativeHistory, Routes, StreamStateSnapshot, set_test_route,
    };
    use super::super::conversation_history_index::{HistoryIndex, HistoryMetrics, PAGE_BYTES};
    use super::super::conversation_history_stage::{ReduceLimits, StageTracker};
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
    use super::super::conversation_source_view::{SourceCache, SourceView};
    use super::super::conversation_stream_reader::StreamFileCursor;
    use super::super::runner_impl::ExchangeReply;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scratch::scratch;

    type SnapshotResult = Result<(Vec<Value>, Value), &'static str>;
    type SplitExpect<'a> = (&'a [Value], &'a [Value], &'a StreamStateSnapshot);
    type GroupedPair = (PathBuf, Binding, Vec<Value>, Value, StreamStateSnapshot);

    struct LiveCheck<'a> {
        b_grp: &'a Binding,
        grp_cur: &'a Value,
        grp_items: &'a [Value],
        combined: &'a str,
        expected_digest: &'a str,
    }

    pub(in super::super) fn test_profile() -> Value {
        json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": "acct-test",
            "cfg": { "executable": "/bin/echo", "args": [] },
        })
    }

    pub(in super::super) fn direct_project(
        hist: &mut NativeHistory,
        cwd: &str,
        raw: &str,
    ) -> Vec<Value> {
        let world = hist.world_for_test_mut().unwrap();
        let profile = test_profile();
        let args = json!({
            "runtime": profile.get("runtime"),
            "profile": profile,
            "session": SESS,
            "context": { "cwd": cwd },
            "transcript": raw,
        });
        match world.exchange_frame("runtime:history", args, None).unwrap() {
            ExchangeReply::Answer(v) => v.as_array().unwrap().clone(),
            ExchangeReply::Error { .. } => panic!("direct runtime:history failed"),
        }
    }

    fn collect_snapshot_from(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> SnapshotResult {
        let first = drain_page(hist, b, owner, req, from)?;
        let mut all = first.decoded_items();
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
                    all.extend(p.decoded_items());
                    cur = p.cursor;
                    complete = p.complete;
                }
                Paged::Pending => {}
                Paged::Unavailable => return Err("CAPABILITY_UNAVAILABLE"),
            }
        }
        Ok((all, cur))
    }

    const CHAT: &str = "acme/surface/chat/1";
    const SESS: &str = "s-batch";

    pub(in super::super) fn binding(seat: &str, gen_str: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_str.to_owned(),
        }
    }

    pub(in super::super) fn route(
        routes: &Routes,
        (seat, gen_str): (&str, &str),
        (cwd, path): (&str, &Path),
    ) {
        set_test_route(
            routes,
            seat,
            gen_str,
            SESS,
            (cwd, cwd, &path.display().to_string()),
        );
    }

    pub(in super::super) fn blocks_row(
        cwd: &str,
        uuid: &str,
        msg_id: Option<&str>,
        count: usize,
        tag: &str,
    ) -> String {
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

    #[derive(Copy, Clone)]
    enum FirstRevision {
        BeforeRelease,
        AfterRelease,
    }

    fn verify_replacement_resume(first: FirstRevision) {
        let pre_disconnect = matches!(first, FirstRevision::BeforeRelease);
        let root = scratch("real-reconnect-overlap").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let path = tdir.join("resume.jsonl");
        fs::write(&path, "").unwrap();
        let b = binding("s-replace", "g1");
        route(&routes, (&b.seat, "g1"), (&cwd, &path));
        let (_, cursor) = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-open").unwrap();
        if !pre_disconnect {
            hist.release(&b, StreamOwner(1));
        }
        append_str(
            &path,
            &blocks_row(&cwd, "u-r", Some("m-r"), 1, &"a".repeat(280_000)),
        );
        if pre_disconnect {
            hist.inject_dirty_for_test(&b);
            let got = drain_live_upserts(&mut hist, &b, StreamOwner(1), 1);
            assert_eq!(got.len(), 1);
            hist.release(&b, StreamOwner(1));
        }
        let text = "b".repeat(280_000);
        append_str(&path, &blocks_row(&cwd, "u-r", Some("m-r"), 1, &text));
        let p = drain_page(&mut hist, &b, StreamOwner(2), "r-res", Some(&cursor)).unwrap();
        assert_eq!(
            p.cursor["epoch"], cursor["epoch"],
            "unnecessary fallback pre_disconnect={pre_disconnect}, cursor={cursor} after={}",
            p.cursor
        );
        assert!(p.complete);
        assert_eq!(p.decoded_items().len(), 1);
        assert_eq!(p.decoded_items()[0]["revision"], json!(1));
        assert_eq!(p.decoded_items()[0]["text"], json!(format!("{text}-0")));
        assert_eq!(p.cursor["offset"], json!(2));
    }
    #[test]
    fn history_batch_reference_split_resume_overlap_single_suffix() {
        verify_replacement_resume(FirstRevision::AfterRelease);
    }
    #[test]
    fn history_batch_reference_split_resume_overlap_prior() {
        verify_replacement_resume(FirstRevision::BeforeRelease);
    }

    fn replacement_pair(cwd: &str, growing: usize, [small, large, mid]: [usize; 3]) -> String {
        let mut rows = String::new();
        for revision in 0..2 {
            let mut row: Value =
                serde_json::from_str(&blocks_row(cwd, "u-r", Some("m-r"), 2, "tmp")).unwrap();
            for slot in 0..2 {
                let text = match (revision, slot == growing) {
                    (0, true) => "a".repeat(small),
                    (0, false) => "B".repeat(large),
                    (_, true) => "A".repeat(mid),
                    (_, false) => "b".repeat(small),
                };
                row["message"]["content"][slot]["text"] = Value::String(text);
            }
            rows.push_str(&row.to_string());
            rows.push('\n');
        }
        rows
    }

    #[test]
    fn history_batch_reference_split_replaces_all_prior_slots_before_encoding() {
        for (growing, live) in [(0, false), (1, false), (0, true), (1, true)] {
            let root = scratch("resume-two-slots").unwrap();
            let (routes, _) = install_acp_routes(&root);
            let dir = root.join("transcripts");
            fs::create_dir_all(&dir).unwrap();
            let cwd = dir.display().to_string();
            let path = dir.join("resume.jsonl");
            fs::write(&path, "").unwrap();
            let b = binding("s-swap", "g1");
            route(&routes, (&b.seat, "g1"), (&cwd, &path));
            let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
            let (_, cursor) = collect_snapshot(&mut hist, &b, StreamOwner(1), "open").unwrap();
            let sizes = if live {
                [10, 440_000, 150_000]
            } else {
                [1, 400_000, 160_000]
            };
            let rows = replacement_pair(&cwd, growing, sizes);
            let remaining = if live {
                let (first, next) = rows.split_once('\n').unwrap();
                append_str(&path, &format!("{first}\n"));
                hist.inject_dirty_for_test(&b);
                assert_eq!(
                    drain_live_upserts(&mut hist, &b, StreamOwner(1), 2).len(),
                    2
                );
                next
            } else {
                rows.as_str()
            };
            hist.release(&b, StreamOwner(1));
            append_str(&path, remaining);
            let (out, after) =
                collect_snapshot_from(&mut hist, &b, StreamOwner(2), "resume", Some(&cursor))
                    .unwrap();
            assert_eq!(after["epoch"], cursor["epoch"], "growing slot {growing}");
            if !live {
                assert!(hist.metrics_snapshot().0.suffix_pulls > 0);
            }
            assert_eq!(after["offset"], json!(4));
            assert_eq!(out, direct_project(&mut hist, &cwd, &rows));
        }
    }

    pub(in super::super) fn append_str(path: &Path, data: &str) {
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

    pub(in super::super) fn collect_snapshot(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> SnapshotResult {
        collect_snapshot_from(hist, b, owner, req, None)
    }

    pub(in super::super) fn drain_live_upserts(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        expected: usize,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let batch = hist.changes(b, owner, &mut tb).expect("live tail failed");
            out.extend(batch.into_iter().map(|(_, item)| item.to_value_for_test()));
            if out.len() >= expected {
                break;
            }
        }
        out
    }

    pub(in super::super) fn fold_by_order(base: &[Value], updates: &[Value]) -> Vec<Value> {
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

    fn open_grouped_pair(
        hist: &mut NativeHistory,
        routes: &Routes,
        (tdir, cwd, tag): (&Path, &str, &str),
        (combined, n, want_commits): (&str, usize, usize),
    ) -> GroupedPair {
        let p_grouped = tdir.join(format!("{tag}-grouped.jsonl"));
        fs::write(&p_grouped, combined).unwrap();
        let b_grp = binding(&format!("s-grp-{tag}"), "g1");
        route(routes, (&b_grp.seat, "g1"), (cwd, &p_grouped));
        let (grp_items, grp_cur) = collect_snapshot(hist, &b_grp, StreamOwner(1), "r-grp").unwrap();
        let st_grp = hist.stream_state_for_test(&b_grp).unwrap();
        assert_eq!(st_grp.committed_end, u64::try_from(combined.len()).unwrap());
        assert_eq!(
            (st_grp.line, st_grp.next_order, st_grp.batch_commits),
            (2, u64::try_from(n.saturating_mul(2)).unwrap(), want_commits)
        );
        (p_grouped, b_grp, grp_items, grp_cur, st_grp)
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
        let (p_grouped, b_grp, grp_items, grp_cur, st_grp) =
            open_grouped_pair(hist, routes, (tdir, cwd, tag), (&combined, n, want_commits));
        let direct_r1 = direct_project(hist, cwd, &r1);
        let direct_pair = direct_project(hist, cwd, &combined);
        assert_eq!(grp_items, direct_pair);
        assert_eq!(st_grp.prefix_digest, expected_digest);
        let check = LiveCheck {
            b_grp: &b_grp,
            grp_cur: &grp_cur,
            grp_items: &grp_items,
            combined: &combined,
            expected_digest: &expected_digest,
        };
        assert_split_tail_matches(
            hist,
            routes,
            (tdir, cwd),
            (&r1, &r2, tag, n),
            (&direct_r1, &direct_pair, &st_grp),
        );
        assert_reconnect_across_pair(
            hist,
            routes,
            (tdir, cwd),
            (&r1, &r2, tag, n),
            (&direct_r1, &direct_pair),
        );
        assert_live_and_reconnect_case(
            hist,
            routes,
            (&p_grouped, tdir, cwd),
            &check,
            (tag, n, want_commits),
        );
    }

    fn assert_split_tail_matches(
        hist: &mut NativeHistory,
        routes: &Routes,
        (tdir, cwd): (&Path, &str),
        (r1, r2, tag, n): (&str, &str, &str, usize),
        (direct_r1, direct_pair, st_grp): SplitExpect<'_>,
    ) {
        let p_split = tdir.join(format!("{tag}-split.jsonl"));
        fs::write(&p_split, r1).unwrap();
        let b_spl = binding(&format!("s-spl-{tag}"), "g1");
        route(routes, (&b_spl.seat, "g1"), (cwd, &p_split));
        let (spl_first, _) = collect_snapshot(hist, &b_spl, StreamOwner(2), "r-spl").unwrap();
        assert_eq!(spl_first, direct_r1);
        append_str(&p_split, r2);
        hist.inject_dirty_for_test(&b_spl);
        let spl_tail = drain_live_upserts(hist, &b_spl, StreamOwner(2), n);
        assert_eq!(direct_pair, fold_by_order(&spl_first, &spl_tail));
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

    fn assert_reconnect_across_pair(
        hist: &mut NativeHistory,
        routes: &Routes,
        (tdir, cwd): (&Path, &str),
        (r1, r2, tag, n): (&str, &str, &str, usize),
        (direct_r1, direct_pair): (&[Value], &[Value]),
    ) {
        let p_cross = tdir.join(format!("{tag}-cross.jsonl"));
        fs::write(&p_cross, r1).unwrap();
        let b_cross = binding(&format!("s-cross-{tag}"), "g1");
        route(routes, (&b_cross.seat, "g1"), (cwd, &p_cross));
        let (first, cur1) = collect_snapshot(hist, &b_cross, StreamOwner(5), "r-c1").unwrap();
        assert_eq!(first, direct_r1);
        assert_eq!(cur1["offset"], json!(n));
        hist.release(&b_cross, StreamOwner(5));
        append_str(&p_cross, r2);
        let (rec_items, rec_cur) =
            collect_snapshot_from(hist, &b_cross, StreamOwner(6), "r-c2", Some(&cur1)).unwrap();
        assert_eq!(rec_cur["offset"], json!(n.saturating_mul(2)));
        if n <= 256 {
            assert_eq!(rec_cur["epoch"], cur1["epoch"]);
            assert_eq!(rec_items, direct_pair[n..]);
        } else {
            assert_ne!(rec_cur["epoch"], cur1["epoch"]);
            assert_eq!(rec_items, direct_pair);
        }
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
        let direct_full = direct_project(hist, cwd, &format!("{}{small}", check.combined));
        let resumed = drain_page(
            hist,
            check.b_grp,
            StreamOwner(4),
            "r-res",
            Some(check.grp_cur),
        )
        .unwrap();
        let want_off = n.saturating_mul(2).saturating_add(2);
        assert_eq!(
            resumed.cursor,
            json!({ "epoch": check.grp_cur["epoch"], "offset": want_off })
        );
        assert_eq!(resumed.decoded_items(), direct_full[n.saturating_mul(2)..]);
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

    #[test]
    fn history_batch_reference_split_grouped_live_revisions_3x500_match_split_and_direct() {
        let root = scratch("batch-split-3x500").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let rows: Vec<String> = (0..3_usize)
            .map(|rev| blocks_row(&cwd, "u-r", Some("m-r"), 500, &format!("tag{rev}")))
            .collect();
        let all_three = rows.concat();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));

        let p_grp = tdir.join("rev-grp.jsonl");
        fs::write(&p_grp, "").unwrap();
        let b_grp = binding("seat-3x500-grp", "g1");
        route(&routes, ("seat-3x500-grp", "g1"), (&cwd, &p_grp));
        assert_eq!(
            collect_snapshot(&mut hist, &b_grp, StreamOwner(1), "r-1")
                .unwrap()
                .0,
            Vec::<Value>::new()
        );
        append_str(&p_grp, &all_three);
        hist.inject_dirty_for_test(&b_grp);
        let grp_upserts = drain_live_upserts(&mut hist, &b_grp, StreamOwner(1), 1_500);
        assert_eq!(grp_upserts.len(), 1_500);

        let p_spl = tdir.join("rev-spl.jsonl");
        fs::write(&p_spl, "").unwrap();
        let b_spl = binding("seat-3x500-spl", "g1");
        route(&routes, ("seat-3x500-spl", "g1"), (&cwd, &p_spl));
        assert_eq!(
            collect_snapshot(&mut hist, &b_spl, StreamOwner(2), "r-2")
                .unwrap()
                .0,
            Vec::<Value>::new()
        );
        let mut spl_upserts = Vec::new();
        for row in &rows {
            append_str(&p_spl, row);
            hist.inject_dirty_for_test(&b_spl);
            spl_upserts.extend(drain_live_upserts(&mut hist, &b_spl, StreamOwner(2), 500));
        }
        assert_eq!(grp_upserts, spl_upserts);

        let direct = direct_project(&mut hist, &cwd, &all_three);
        assert_eq!(fold_by_order(&[], &grp_upserts), direct);
        assert_eq!(direct.len(), 500);
        assert_eq!(direct[0]["revision"], json!(2));
        assert_eq!(direct[499]["text"], json!("tag2-499"));
    }

    fn drive_seed_row(
        world: &mut super::super::runner_impl::InstallationWorld,
        (profile, cwd, r0): (&Value, &str, &str),
        (idx, tracker): (&mut HistoryIndex, &StageTracker),
    ) {
        let p = Path::new(cwd).join("seed-row.jsonl");
        fs::write(&p, r0).unwrap();
        let at = Transcript::locate(cwd, &p.display().to_string()).unwrap();
        let stamp = at.stamp().unwrap();
        let cursor = StreamFileCursor::new(stamp.id(), stamp, (0, stamp.size()), &Sha256::new());
        let mut pass0 = RangeReducerPass::new(cursor, idx, (1, String::from("s")), tracker.clone());
        let mut cache = SourceCache::new(4);
        let mut m0 = HistoryMetrics::default();
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            if let RangeReduceStep::Done(red) = pass0.step(
                world,
                (profile, SESS, cwd),
                (&at, &mut cache, idx),
                (&mut tb, &mut m0),
            ) {
                let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut m0);
                drop(red.commit_index(idx, &mut view).unwrap());
                return;
            }
        }
        panic!("seed row reduction did not finish");
    }

    use telar_powers::files::FileStamp;
    fn revision_cursor(stamp: FileStamp, start: u64) -> StreamFileCursor {
        StreamFileCursor::new(stamp.id(), stamp, (start, stamp.size()), &Sha256::new())
    }
    fn assert_pre_materialization_cap_exceeded(
        hist: &mut NativeHistory,
        (cwd, _path): (&str, &Path),
        (r0, r1): (&str, &str),
    ) {
        let world = hist.world_for_test_mut().unwrap();
        let profile = test_profile();
        let mut idx = HistoryIndex::default();
        let tracker = StageTracker::new();
        drive_seed_row(world, (&profile, cwd, r0), (&mut idx, &tracker));
        let p1 = Path::new(cwd).join("seed-row.jsonl");
        let base_off = u64::try_from(r0.len()).unwrap();
        fs::write(&p1, format!("{r0}{r1}")).unwrap();
        let at1 = Transcript::locate(cwd, &p1.display().to_string()).unwrap();
        let stamp1 = at1.stamp().unwrap();
        let cursor1 = revision_cursor(stamp1, base_off);
        let mut pass1 = RangeReducerPass::new(cursor1, &idx, (1, String::from("s")), tracker)
            .with_limits(ReduceLimits {
                item_max_changes: None,
                item_max_incoming_bytes: Some(PAGE_BYTES),
                max_changes: 256,
                max_change_bytes: Some(PAGE_BYTES),
                max_incoming_bytes: PAGE_BYTES,
                inline_changes: false,
            });
        let mut cache = SourceCache::new(4);
        let mut m1 = HistoryMetrics::default();
        let mut saw_cap = false;
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            match pass1.step(
                world,
                (&profile, SESS, cwd),
                (&at1, &mut cache, &idx),
                (&mut tb, &mut m1),
            ) {
                RangeReduceStep::Pending => {}
                RangeReduceStep::CapacityExceeded => {
                    saw_cap = true;
                    break;
                }
                RangeReduceStep::Done(_)
                | RangeReduceStep::StampChanged(_)
                | RangeReduceStep::Incomplete { .. }
                | RangeReduceStep::Failed => {
                    panic!("500-block revision over 256-log cap must exceed capacity before pull")
                }
            }
        }
        assert!(saw_cap);
        assert_eq!(
            m1.pull_calls, 0,
            "fallback must happen before any pull call"
        );
    }

    #[test]
    fn history_batch_reference_split_reconnect_500_revision_falls_back_before_pull() {
        let root = scratch("batch-split-reconn-500").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let r0 = blocks_row(&cwd, "u-r", Some("m-r"), 500, "rev0");
        let r1 = blocks_row(&cwd, "u-r", Some("m-r"), 500, "rev1");
        let p = tdir.join("reconn-500.jsonl");
        fs::write(&p, &r0).unwrap();
        let b = binding("seat-rec-500", "g1");
        route(&routes, ("seat-rec-500", "g1"), (&cwd, &p));

        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (first, cur0) = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-0").unwrap();
        assert_eq!(first.len(), 500);
        assert_eq!(cur0["offset"], json!(500));
        assert_pre_materialization_cap_exceeded(&mut hist, (&cwd, &p), (&r0, &r1));
        hist.release(&b, StreamOwner(1));
        append_str(&p, &r1);
        let (rec, cur1) =
            collect_snapshot_from(&mut hist, &b, StreamOwner(2), "r-1", Some(&cur0)).unwrap();
        assert_ne!(cur1["epoch"], cur0["epoch"]);
        assert_eq!(hist.metrics_snapshot().0.suffix_pulls, 0);
        assert_eq!(cur1["offset"], json!(500));
        let direct = direct_project(&mut hist, &cwd, &format!("{r0}{r1}"));
        assert_eq!(rec, direct);
    }

    #[test]
    fn history_batch_reference_split_reconnect_256_same_epoch_vs_257_fallback_before_pull() {
        let root = scratch("batch-split-reconn-256-257").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        for (blocks, same_epoch) in [(256_usize, true), (257_usize, false)] {
            let p = tdir.join(format!("reconn-{blocks}.jsonl"));
            fs::write(&p, "").unwrap();
            let seat = format!("seat-rec-{blocks}");
            let b = binding(&seat, "g1");
            route(&routes, (&seat, "g1"), (&cwd, &p));
            let (empty, cur0) = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-0").unwrap();
            assert_eq!(empty.len(), 0);
            let row = blocks_row(&cwd, "u-b", Some("m-b"), blocks, "v0");
            if !same_epoch {
                let probe = tdir.join("probe-257.jsonl");
                let empty_seed = blocks_row(&cwd, "u-seed", Some("m-seed"), 1, "s");
                fs::write(&probe, &empty_seed).unwrap();
                assert_pre_materialization_cap_exceeded(
                    &mut hist,
                    (&cwd, &probe),
                    (&empty_seed, &row),
                );
            }
            hist.release(&b, StreamOwner(1));
            append_str(&p, &row);
            let before = hist.metrics_snapshot().0.suffix_pulls;
            let (rec, cur1) =
                collect_snapshot_from(&mut hist, &b, StreamOwner(2), "r-1", Some(&cur0)).unwrap();
            if !same_epoch {
                assert_eq!(hist.metrics_snapshot().0.suffix_pulls, before);
            }
            assert_eq!(cur1["epoch"] == cur0["epoch"], same_epoch);
            assert_eq!(cur1["offset"], json!(blocks));
            assert_eq!(rec, direct_project(&mut hist, &cwd, &row));
        }
    }
    #[test]
    fn history_batch_reference_split_index_and_working_payload_are_separate() {
        let root = scratch("long-index").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let cwd = root.display().to_string();
        let path = root.join("history.jsonl");
        let mut rows = String::new();
        for i in 0..420 {
            let uuid = format!("{}-{i}", "字".repeat(1_000));
            rows.push_str(&blocks_row(&cwd, &uuid, None, 1, "entry"));
        }
        fs::write(&path, &rows).unwrap();
        let b = binding("s-index", "g1");
        route(&routes, (&b.seat, "g1"), (&cwd, &path));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (items, cursor) = collect_snapshot(&mut hist, &b, StreamOwner(1), "start")
            .unwrap_or_else(|e| panic!("{e} metrics={:?}", hist.metrics_snapshot()));
        assert_eq!(items.len(), 420);
        assert_eq!(cursor["offset"], 420);
        append_str(&path, &blocks_row(&cwd, "small", None, 1, "last"));
        hist.inject_dirty_for_test(&b);
        let tail = drain_live_upserts(&mut hist, &b, StreamOwner(1), 1);
        hist.release(&b, StreamOwner(1));
        let (resumed, next) =
            collect_snapshot_from(&mut hist, &b, StreamOwner(2), "again", Some(&cursor)).unwrap();
        assert_eq!(resumed, tail);
        assert_eq!(next["epoch"], cursor["epoch"]);
        assert_eq!(next["offset"], 421);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0]["text"], "last-0");
    }
}
