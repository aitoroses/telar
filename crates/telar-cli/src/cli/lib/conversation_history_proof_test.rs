#[cfg(test)]
#[path = "conversation_cut_test.rs"]
mod cut;
#[cfg(test)]
#[path = "conversation_history_proof_rows.rs"]
mod rows;
#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{Page, Paged, SnapshotSource, WitnessStatus};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_history_test::tests::{
        install_acp_routes as install_acp_with_creds, user_line as user_row,
    };
    use super::super::conversation_lifecycle::StreamOwner;
    use super::rows::{append_str, hidden_row};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use telar_scratch::scratch;

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";

    fn install_acp_routes(root: &Path) -> Routes {
        install_acp_with_creds(root).0
    }

    const fn tb() -> TurnBudget {
        TurnBudget::fresh()
    }

    fn route_seat(
        routes: &Routes,
        (seat, gen_str, sess): (&str, &str, &str),
        (cwd, path): (&str, &Path),
    ) {
        set_test_route(
            routes,
            seat,
            gen_str,
            sess,
            (cwd, cwd, &path.display().to_string()),
        );
    }

    pub(super) fn binding_for(seat: &str, gen_str: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_str.to_owned(),
        }
    }

    pub(super) fn drain_open_page(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> Page {
        for _ in 0..512 {
            match hist.page(b, owner, (req, from), &mut tb()) {
                Paged::Ready(p) => return p,
                Paged::Pending => {}
                Paged::Unavailable => panic!("unexpected Unavailable"),
            }
        }
        panic!("open/resume did not finish within bound");
    }

    fn drain_next_page(hist: &mut NativeHistory, b: &Binding, o: StreamOwner, c: &Value) -> Page {
        for _ in 0..64 {
            if let Paged::Ready(p) = hist.next(b, o, c, &mut tb()) {
                return p;
            }
        }
        panic!("next page did not finish");
    }

    fn hidden_burst_with_old(cwd: &str) -> String {
        let mut burst = String::new();
        for i in 0..1_000_usize {
            burst.push_str(&hidden_row("s1", cwd, i));
            burst.push('\n');
        }
        burst.push_str(&user_row("s1", cwd, "u-old", "old-file"));
        burst.push('\n');
        burst
    }

    fn verify_prefix_edit_and_send_revalidation(
        hist: &mut NativeHistory,
        b: &Binding,
        paths: (&Path, &Path, &str),
        cur_cursor: &Value,
    ) {
        let (tdir, path, cwd) = paths;
        hist.release(b, StreamOwner(3));
        append_str(path, &hidden_burst_with_old(cwd));
        assert_eq!(
            hist.page(b, StreamOwner(4), ("r-4", Some(cur_cursor)), &mut tb()),
            Paged::Pending
        );
        let edited = fs::read_to_string(path)
            .unwrap()
            .replacen("new-file", "MOD-file", 1);
        fs::write(path, edited).unwrap();
        let after_edit = drain_open_page(hist, b, StreamOwner(4), "r-4", Some(cur_cursor));
        assert_ne!(after_edit.cursor["epoch"], cur_cursor["epoch"]);
        assert_eq!(after_edit.decoded_items()[0]["text"], json!("MOD-file"));

        let repl2 = tdir.join("s1.tmp2");
        fs::write(
            &repl2,
            format!("{}\n", user_row("s1", cwd, "u-z", "after-send-check")),
        )
        .unwrap();
        fs::rename(&repl2, path).unwrap();
        assert_eq!(
            hist.revalidate_before_send(b, StreamOwner(4), None, &mut tb()),
            WitnessStatus::Invalid
        );
    }

    fn verify_unchanged_and_live_append(
        hist: &mut NativeHistory,
        b: &Binding,
        path: &Path,
        cwd: &str,
        resumed_cursor: &Value,
    ) -> Value {
        hist.release(b, StreamOwner(2));
        let unchanged = drain_open_page(hist, b, StreamOwner(3), "r-3", Some(resumed_cursor));
        assert_eq!(unchanged.cursor["epoch"], resumed_cursor["epoch"]);
        assert_eq!(unchanged.decoded_items(), Vec::<Value>::new());

        append_str(
            path,
            &format!("{}\n", user_row("s1", cwd, "u-cli-2", "cli-after")),
        );
        let mut live = Vec::new();
        for _ in 0..64 {
            live.extend(hist.changes(b, StreamOwner(3), &mut tb()).unwrap());
            if !live.is_empty() {
                break;
            }
        }
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].1.to_value_for_test()["text"], json!("cli-after"));
        live[0].0.clone()
    }

    #[test]
    fn proof_resume_revalidation_replacement_prefix_edit_and_offline_turns() {
        let root = scratch("prf-res-rev").unwrap();
        let routes = install_acp_routes(&root);
        let tdir = root.join("tr");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        let path = tdir.join("s1.jsonl");
        fs::write(
            &path,
            format!("{}\n", user_row("s1", &cwd, "u-0", "cli-seed")),
        )
        .unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );

        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        let first = drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None);
        hist.release(&b, StreamOwner(1));

        append_str(&path, &hidden_burst_with_old(&cwd));
        assert_eq!(
            hist.page(&b, StreamOwner(2), ("r-2", Some(&first.cursor)), &mut tb()),
            Paged::Pending
        );

        let replacement = tdir.join("s1.tmp");
        let fresh = format!(
            "{}\n{}\n",
            user_row("s1", &cwd, "u-new-1", "new-file"),
            user_row("s1", &cwd, "u-off-1", "offline-turn")
        );
        fs::write(&replacement, &fresh).unwrap();
        fs::rename(&replacement, &path).unwrap();

        let resumed = drain_open_page(&mut hist, &b, StreamOwner(2), "r-2", Some(&first.cursor));
        assert_ne!(resumed.cursor["epoch"], first.cursor["epoch"]);
        let delivered = resumed.decoded_items();
        let texts: Vec<&str> = delivered
            .iter()
            .filter_map(|i| i["text"].as_str())
            .collect();
        assert_eq!(texts, vec!["new-file", "offline-turn"]);

        let live_cursor =
            verify_unchanged_and_live_append(&mut hist, &b, &path, &cwd, &resumed.cursor);
        verify_prefix_edit_and_send_revalidation(&mut hist, &b, (&tdir, &path, &cwd), &live_cursor);
    }

    fn drain_hidden_tail(
        hist: &mut NativeHistory,
        b: &Binding,
        path: &Path,
        cwd: &str,
        count: usize,
    ) {
        let mut tail = String::new();
        for i in 0..count {
            tail.push_str(&hidden_row("s1", cwd, i));
            tail.push('\n');
        }
        append_str(path, &tail);
        hist.inject_dirty_for_test(b);
        for _ in 0..256 {
            assert!(
                hist.changes(b, StreamOwner(1), &mut tb())
                    .unwrap()
                    .is_empty()
            );
            if !hist.has_pending_work(b, StreamOwner(1)) {
                break;
            }
        }
        assert!(!hist.has_pending_work(b, StreamOwner(1)));
    }

    struct ScalingReport {
        input_bytes: usize,
        first_incomplete: bool,
        visible_rows: usize,
        open: HistoryMetrics,
        tail_input: usize,
        tail: HistoryMetrics,
        resume: HistoryMetrics,
        retained_open: usize,
        retained_detached: usize,
    }

    const fn sub_metrics(a: HistoryMetrics, b: HistoryMetrics) -> HistoryMetrics {
        HistoryMetrics {
            proj_calls: a.proj_calls.saturating_sub(b.proj_calls),
            proj_input_bytes: a.proj_input_bytes.saturating_sub(b.proj_input_bytes),
            proj_state_bytes: a.proj_state_bytes.saturating_sub(b.proj_state_bytes),
            proj_wire_bytes: a.proj_wire_bytes.saturating_sub(b.proj_wire_bytes),
            key_visits: a.key_visits.saturating_sub(b.key_visits),
            read_bytes: a.read_bytes.saturating_sub(b.read_bytes),
            hash_bytes: a.hash_bytes.saturating_sub(b.hash_bytes),
            page_encode_bytes: a.page_encode_bytes.saturating_sub(b.page_encode_bytes),
            page_assembly_bytes: a.page_assembly_bytes.saturating_sub(b.page_assembly_bytes),
            worst_pump_bytes: a.worst_pump_bytes,
            pull_calls: a.pull_calls.saturating_sub(b.pull_calls),
            suffix_pulls: a.suffix_pulls.saturating_sub(b.suffix_pulls),
        }
    }

    fn write_rows(
        routes: &Routes,
        root: &Path,
        (dir, rows, pad): (&str, usize, &str),
    ) -> (String, PathBuf, usize) {
        let tdir = root.join(dir);
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        let (path, mut content) = (tdir.join("s1.jsonl"), String::new());
        for i in 0..rows {
            let body = if pad.is_empty() {
                format!("msg-{i}")
            } else {
                format!("msg-{i}-{pad}")
            };
            content.push_str(&user_row("s1", &cwd, &format!("u-{i}"), &body));
            content.push('\n');
        }
        fs::write(&path, &content).unwrap();
        route_seat(routes, (SEAT1, "gen-1", "s1"), (&cwd, &path));
        (cwd, path, content.len())
    }

    pub(super) fn scale_rows(root: &Path, rows: usize) -> (Routes, String, PathBuf, usize) {
        let routes = install_acp_routes(root);
        let (cwd, path, len) = write_rows(&routes, root, ("tr", rows, ""));
        (routes, cwd, path, len)
    }

    fn measure_scaling_fixture(
        routes: &Routes,
        (cwd, path, input_bytes): (&str, &Path, usize),
        hidden_tail: usize,
    ) -> ScalingReport {
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        let b = binding_for(SEAT1, "gen-1");
        let mut page = drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None);
        let (first_incomplete, mut visible_rows) = (!page.complete, page.decoded_items().len());
        while !page.complete {
            page = drain_next_page(&mut hist, &b, StreamOwner(1), &page.cursor);
            visible_rows = visible_rows.saturating_add(page.decoded_items().len());
        }
        let (open, retained_open) = hist.metrics_snapshot();
        let tail_start = fs::metadata(path).unwrap().len();
        if hidden_tail > 0 {
            drain_hidden_tail(&mut hist, &b, path, cwd, hidden_tail);
        }
        let tail_len = fs::metadata(path).unwrap().len().saturating_sub(tail_start);
        let tail_input = usize::try_from(tail_len).unwrap();
        let (after_tail, _) = hist.metrics_snapshot();
        hist.release(&b, StreamOwner(1));
        let (_, retained_detached) = hist.metrics_snapshot();
        let cur = Some(&page.cursor);
        drop(drain_open_page(&mut hist, &b, StreamOwner(2), "r-2", cur));
        let (after_resume, _) = hist.metrics_snapshot();
        ScalingReport {
            input_bytes,
            first_incomplete,
            visible_rows,
            open,
            tail_input,
            tail: sub_metrics(after_tail, open),
            resume: sub_metrics(after_resume, after_tail),
            retained_open,
            retained_detached,
        }
    }

    fn measure_scaling_run(
        routes: &Routes,
        root: &Path,
        rows: usize,
        hidden_tail: usize,
    ) -> ScalingReport {
        let (dir, pad) = (format!("tr-{rows}-{hidden_tail}"), "m".repeat(520));
        let (cwd, path, len) = write_rows(routes, root, (&dir, rows, &pad));
        measure_scaling_fixture(routes, (&cwd, &path, len), hidden_tail)
    }

    fn assert_scaling_tail_and_resume(
        r: &ScalingReport,
        (rows, hidden_batches): (usize, usize),
        (max_state, max_tail_state, max_tail_visits): (usize, usize, usize),
    ) {
        assert!(r.first_incomplete && r.visible_rows == rows);
        assert!(r.open.proj_calls >= rows / 64 && r.open.proj_state_bytes < max_state);
        assert!(r.tail_input > 0 && r.tail.proj_calls >= hidden_batches);
        assert!(r.tail.proj_state_bytes > 0 && r.tail.proj_state_bytes < max_tail_state);
        assert!(r.tail.key_visits <= max_tail_visits);
        assert!(r.retained_detached < r.retained_open && r.resume.proj_calls == 0);
        assert_eq!(
            r.resume.hash_bytes,
            r.input_bytes.saturating_add(r.tail_input)
        );
    }

    fn verify_two_seat_fairness(routes: &Routes, root: &Path) {
        let tdir = root.join("tr-fair");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        let (p1, p2) = (tdir.join("s1.jsonl"), tdir.join("s2.jsonl"));
        let mut big = String::new();
        for i in 0..320_usize {
            big.push_str(&user_row("s1", &cwd, &format!("b-{i}"), "burst"));
            big.push('\n');
        }
        fs::write(&p1, &big).unwrap();
        let fast = format!("{}\n", user_row("s2", &cwd, "u-2", "fast-seat"));
        fs::write(&p2, fast).unwrap();
        route_seat(routes, (SEAT1, "gen-1", "s1"), (&cwd, &p1));
        route_seat(routes, (SEAT2, "gen-2", "s2"), (&cwd, &p2));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        let p1_step = hist.page(&b1, StreamOwner(1), ("r-1", None), &mut tb());
        assert_eq!(p1_step, Paged::Pending);
        let p2_step = hist.page(&b2, StreamOwner(2), ("r-2", None), &mut tb());
        assert!(
            matches!(p2_step, Paged::Ready(_)),
            "seat 2 must progress before seat 1 finishes"
        );
    }

    #[test]
    fn proof_bounded_work_bursts_scaling_hidden_tail_and_fairness() {
        let root = scratch("prf-scale-all").unwrap();
        let routes = install_acp_routes(&root);
        let r1 = measure_scaling_run(&routes, &root, 256, 0);
        let r2 = measure_scaling_run(&routes, &root, 512, 0);
        let r4 = measure_scaling_run(&routes, &root, 1_024, 128);
        let [s1, s2, s4] = [&r1, &r2, &r4].map(|r| r.open.proj_state_bytes);
        let [w1, w2, w4] = [&r1, &r2, &r4].map(|r| r.open.worst_pump_bytes);

        assert!(r1.open.proj_calls >= 4 && r2.open.proj_calls >= 8);
        assert!(r2.input_bytes > 262_144 && r4.input_bytes > 524_288);
        assert_eq!((r1.visible_rows, r2.visible_rows), (256, 512));
        assert!(s1 > 0 && s2 > s1 && s4 > s2);
        assert!(s2 <= s1.saturating_mul(23) / 10, "2x state {s2} vs 1x {s1}");
        assert!(s4 <= s2.saturating_mul(23) / 10, "4x state {s4} vs 2x {s2}");
        assert!(w4 <= w1.saturating_mul(2) && w2 <= w1.saturating_mul(2));
        assert_scaling_tail_and_resume(&r4, (1_024, 2), (3_125_000, 128_000, 384));
        verify_two_seat_fairness(&routes, &root);
    }

    #[test]
    fn proof_bounded_work_bursts_scaling_hidden_tail_and_fairness_absolute_control() {
        let root = scratch("prf-scale-8192").unwrap();
        let (routes, cwd, path, input_bytes) = scale_rows(&root, 8_192);
        let r8 = measure_scaling_fixture(&routes, (&cwd, &path, input_bytes), 1_000);
        assert!(r8.open.proj_state_bytes > 0 && r8.input_bytes > 524_288);
        assert_scaling_tail_and_resume(&r8, (8_192, 16), (25_000_000, 1_000_000, 3_000));
    }

    fn verify_lazy_paging_4k(hist: &mut NativeHistory, b1: &Binding) {
        let page1 = drain_open_page(hist, b1, StreamOwner(1), "r-1", None);
        assert!(!page1.complete);
        let (after_p1, _) = hist.metrics_snapshot();
        assert!(after_p1.page_encode_bytes <= 524_288);
        let wire = page1.encoded_len().unwrap();
        assert_eq!(after_p1.page_assembly_bytes, wire);
        assert!(wire <= 524_288);
        let mut cur_page = drain_next_page(hist, b1, StreamOwner(1), &page1.cursor);
        let (after_p2, _) = hist.metrics_snapshot();
        assert!(after_p2.page_encode_bytes > after_p1.page_encode_bytes);
        while !cur_page.complete {
            cur_page = drain_next_page(hist, b1, StreamOwner(1), &cur_page.cursor);
        }
    }

    fn poll_seat2_once(hist: &mut NativeHistory, b2: &Binding, p2: &Path, cwd: &str) -> bool {
        append_str(
            p2,
            &format!("{}\n", user_row("s2", cwd, "u-s2-live", "s2-during-verify")),
        );
        hist.inject_dirty_for_test(b2);
        for _ in 0..64 {
            let got = hist.changes(b2, StreamOwner(2), &mut tb()).unwrap();
            if !got.is_empty() {
                assert_eq!(
                    got[0].1.to_value_for_test()["text"],
                    json!("s2-during-verify")
                );
                return true;
            }
        }
        false
    }

    fn drain_one_upsert(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
    ) -> Vec<(Value, Value)> {
        let mut out = Vec::new();
        for _ in 0..64 {
            out.extend(
                hist.changes(b, owner, &mut tb())
                    .unwrap()
                    .into_iter()
                    .map(|(c, it)| (c, it.to_value_for_test())),
            );
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    #[test]
    fn proof_bounded_work_bursts_chunked_verify_lazy_paging_and_second_seat() {
        let root = scratch("prf-chunk-ver").unwrap();
        let (routes, cwd, path, _in_bytes) = scale_rows(&root, 8_192);
        let p2 = root.join("tr/s2.jsonl");
        fs::write(&p2, format!("{}\n", user_row("s2", &cwd, "u-s2", "seat-2"))).unwrap();
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &p2.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        verify_lazy_paging_4k(&mut hist, &b1);
        assert!(matches!(
            hist.page(&b2, StreamOwner(2), ("r-2", None), &mut tb()),
            Paged::Ready(_)
        ));
        append_str(
            &path,
            &format!("{}\n", user_row("s1", &cwd, "u-app", "after-4096")),
        );
        hist.inject_dirty_for_test(&b1);
        let mut seat2_progressed = false;
        let mut delivered = Vec::new();
        for _ in 0..32 {
            let (before, _) = hist.metrics_snapshot();
            let batch = hist.changes(&b1, StreamOwner(1), &mut tb()).unwrap();
            let (after, _) = hist.metrics_snapshot();
            let step_hash = after.hash_bytes.saturating_sub(before.hash_bytes);
            assert!(step_hash <= 262_144, "step hashed {step_hash} bytes");
            if !seat2_progressed && batch.is_empty() && hist.has_pending_work(&b1, StreamOwner(1)) {
                seat2_progressed = poll_seat2_once(&mut hist, &b2, &p2, &cwd);
            }
            delivered.extend(batch);
            if !delivered.is_empty() {
                break;
            }
        }
        assert!(seat2_progressed);
        assert_eq!(delivered.len(), 1);
        assert_eq!(
            delivered[0].1.to_value_for_test()["text"],
            json!("after-4096")
        );
    }

    #[test]
    fn proof_observation_free_and_catchup_incomplete_tail_idles_until_lf() {
        let (_root, routes, tdir, cwd) = setup_tr("prf-idle-tail");
        let path = tdir.join("s1.jsonl");
        let seed = format!(
            "{}\n{}\n{}\n{{",
            user_row("s1", &cwd, "u-1", "one"),
            user_row("s1", &cwd, "u-2", "two"),
            user_row("s1", &cwd, "u-3", "three"),
        );
        fs::write(&path, seed).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        let page = drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None);
        assert_eq!(page.decoded_items().len(), 3);
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        let (before, _) = hist.metrics_snapshot();
        for i in 0..100_usize {
            assert!(
                hist.changes(&b, StreamOwner(1), &mut tb())
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                hist.has_pending_work(&b, StreamOwner(1)),
                i.saturating_add(1) % 50 == 49
            );
        }
        let (after, _) = hist.metrics_snapshot();
        assert!(after.read_bytes.saturating_sub(before.read_bytes) < 2_500);
        let full = user_row("s1", &cwd, "u-4", "completed-after-lf");
        append_str(&path, &format!("{}\n", full.trim_start_matches('{')));
        let delivered = drain_one_upsert(&mut hist, &b, StreamOwner(1));
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].1["text"], json!("completed-after-lf"));
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        assert!(
            hist.changes(&b, StreamOwner(1), &mut tb())
                .unwrap()
                .is_empty()
        );
    }

    fn drain_focus_pages(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> Page {
        let mut p = loop {
            match hist.focus(b, owner, req, &mut tb()) {
                Paged::Ready(page) => break page,
                Paged::Pending => {}
                Paged::Unavailable => panic!("focus unavailable for {req}"),
            }
        };
        while !p.complete {
            p = drain_next_page(hist, b, owner, &p.cursor);
        }
        p
    }

    fn setup_tr(tag: &str) -> (telar_scratch::Scratch, Routes, PathBuf, String) {
        let root = scratch(tag).unwrap();
        let routes = install_acp_routes(&root);
        let tdir = root.join("tr");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        (root, routes, tdir, cwd)
    }

    fn verify_aborted_focuses_free_immediately(
        hist: &mut NativeHistory,
        b1: &Binding,
        path: &Path,
        cwd: &str,
    ) {
        drop(drain_open_page(hist, b1, StreamOwner(1), "r-open", None));
        for i in 0..20_usize {
            let req = format!("r-abort-{i}");
            drop(drain_focus_pages(hist, b1, StreamOwner(1), &req));
            hist.abort_focus(b1, StreamOwner(1), &req);
            assert_eq!(hist.stream_and_watch_counts(), (1, 1));
        }
        append_str(
            path,
            &format!("{}\n", user_row("s1", cwd, "u-after-abort", "still-live")),
        );
        let got = drain_one_upsert(hist, b1, StreamOwner(1));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1["text"], json!("still-live"));
        hist.release(b1, StreamOwner(1));
        assert_eq!(hist.stream_and_watch_counts(), (1, 0));
        hist.prune_authority(&BTreeSet::new(), &BTreeMap::new());
        assert_eq!(hist.stream_and_watch_counts(), (0, 0));
    }

    fn verify_delayed_focus_event(hist: &mut NativeHistory, b: &Binding) {
        hist.inject_focus_dirty_for_test(b, StreamOwner(1), "r-foc-fast");
        for step in 0..64 {
            let (before, _) = hist.metrics_snapshot();
            let st = hist.prepare_focus_commit(b, StreamOwner(1), "r-foc-fast", &mut tb());
            let (after, _) = hist.metrics_snapshot();
            assert!(after.read_bytes.saturating_sub(before.read_bytes) <= 262_144);
            assert!(after.hash_bytes.saturating_sub(before.hash_bytes) <= 262_144);
            if step > 0 && st == WitnessStatus::Valid {
                return;
            }
            assert_eq!(st, WitnessStatus::Pending);
        }
        panic!("focus verification never settled after the delayed event");
    }

    fn verify_chunked_focus_ack_and_fast_path(
        hist: &mut NativeHistory,
        (b1, b2): (&Binding, &Binding),
        (p1, p2): (&Path, &Path),
        cwd: &str,
    ) {
        drop(drain_open_page(hist, b1, StreamOwner(1), "r-s1", None));
        drop(drain_open_page(hist, b2, StreamOwner(2), "r-s2", None));
        drop(drain_focus_pages(hist, b1, StreamOwner(1), "r-foc-1"));
        append_str(
            p1,
            &format!(
                "{}\n",
                user_row("s1", cwd, "u-pre-ack", "appended-before-ack")
            ),
        );
        let (mut pending_steps, mut seat2_progressed) = (0_usize, false);
        loop {
            let (before, _) = hist.metrics_snapshot();
            let st = hist.prepare_focus_commit(b1, StreamOwner(1), "r-foc-1", &mut tb());
            let (after, _) = hist.metrics_snapshot();
            assert!(after.read_bytes.saturating_sub(before.read_bytes) <= 262_144);
            assert!(after.hash_bytes.saturating_sub(before.hash_bytes) <= 262_144);
            assert!(after.worst_pump_bytes >= after.read_bytes.saturating_sub(before.read_bytes));
            if st == WitnessStatus::Valid {
                break;
            }
            assert_eq!(st, WitnessStatus::Pending);
            pending_steps = pending_steps.saturating_add(1);
            if !seat2_progressed {
                seat2_progressed = poll_seat2_once(hist, b2, p2, cwd);
            }
        }
        assert!(pending_steps >= 1 && seat2_progressed);
        assert!(hist.commit_focus(b1, StreamOwner(1), "r-foc-1"));
        hist.cleanup_displaced();
        assert_eq!(hist.stream_and_watch_counts(), (2, 2));
        let got = drain_one_upsert(hist, b1, StreamOwner(1));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1["text"], json!("appended-before-ack"));
        drop(drain_focus_pages(hist, b1, StreamOwner(1), "r-foc-fast"));
        verify_delayed_focus_event(hist, b1);
        let (before_fast, _) = hist.metrics_snapshot();
        assert_eq!(
            hist.prepare_focus_commit(b1, StreamOwner(1), "r-foc-fast", &mut tb()),
            WitnessStatus::Valid
        );
        let (after_fast, _) = hist.metrics_snapshot();
        assert_eq!(after_fast.hash_bytes, before_fast.hash_bytes);
        assert!(hist.commit_focus(b1, StreamOwner(1), "r-foc-fast"));
        hist.cleanup_displaced();
        assert_eq!(hist.stream_and_watch_counts(), (2, 2));
    }

    #[test]
    fn proof_delivery_ack_and_focus_aborted_retention_and_chunked_prepare() {
        let (_root, routes, tdir, cwd) = setup_tr("prf-abort-ret");
        let p1 = tdir.join("s1.jsonl");
        let seed = format!(
            "{}\n{}\n{}\n",
            user_row("s1", &cwd, "u-1", "a"),
            user_row("s1", &cwd, "u-2", "b"),
            user_row("s1", &cwd, "u-3", "c"),
        );
        fs::write(&p1, seed).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &p1.display().to_string()),
        );
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let b1 = binding_for(SEAT1, "gen-1");
        verify_aborted_focuses_free_immediately(&mut hist, &b1, &p1, &cwd);

        let root2 = scratch("prf-ack-chunk").unwrap();
        let (routes2, cwd2, p_big, _) = scale_rows(&root2, 2_048);
        let p2 = root2.join("tr/s2.jsonl");
        fs::write(&p2, format!("{}\n", user_row("s2", &cwd2, "u-s2", "s2"))).unwrap();
        set_test_route(
            &routes2,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd2, &cwd2, &p2.display().to_string()),
        );
        let mut hist2 = NativeHistory::new_with_manual_watch(Arc::clone(&routes2));
        let (b_s1, b_s2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        verify_chunked_focus_ack_and_fast_path(&mut hist2, (&b_s1, &b_s2), (&p_big, &p2), &cwd2);
    }

    fn assert_single_turn_250k(routes: &Routes, hist: &mut NativeHistory, tdir: &Path, cwd: &str) {
        let p3 = tdir.join("s3.jsonl");
        let ctrl_text = "y".repeat(250_000);
        fs::write(
            &p3,
            format!("{}\n", user_row("s3", cwd, "u-ctrl", &ctrl_text)),
        )
        .unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-3",
            "s3",
            (cwd, cwd, &p3.display().to_string()),
        );
        let b3 = binding_for(SEAT1, "gen-3");
        let mut ready = false;
        for _ in 0..16 {
            let (mc0, _) = hist.metrics_snapshot();
            let res = hist.page(&b3, StreamOwner(3), ("r-3", None), &mut tb());
            let (mc1, _) = hist.metrics_snapshot();
            assert!(mc1.read_bytes.saturating_sub(mc0.read_bytes) <= 262_144);
            assert!(mc1.hash_bytes.saturating_sub(mc0.hash_bytes) <= 262_144);
            assert!(mc1.page_encode_bytes.saturating_sub(mc0.page_encode_bytes) <= 262_144);
            if matches!(res, Paged::Ready(_)) {
                ready = true;
                break;
            }
            assert!(matches!(res, Paged::Pending));
        }
        assert!(
            ready,
            "250k control must finish cleanly within bounded turns"
        );
    }

    #[test]
    fn proof_bounded_work_bursts_long_split_record_stays_within_turn_budget() {
        let (_root, routes, tdir, cwd) = setup_tr("prf-long-rec");
        let (p1, p2) = (tdir.join("s1.jsonl"), tdir.join("s2.jsonl"));
        fs::write(
            &p1,
            format!("{}\n", user_row("s1", &cwd, "u-long", &"x".repeat(300_000))),
        )
        .unwrap();
        let sibling = user_row("s2", &cwd, "u-short", "fast");
        fs::write(&p2, format!("{sibling}\n")).unwrap();
        route_seat(&routes, (SEAT1, "gen-1", "s1"), (&cwd, &p1));
        route_seat(&routes, (SEAT2, "gen-2", "s2"), (&cwd, &p2));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        let (m0, _) = hist.metrics_snapshot();
        assert_eq!(
            hist.page(&b1, StreamOwner(1), ("r-1", None), &mut tb()),
            Paged::Pending
        );
        let (m1, _) = hist.metrics_snapshot();
        assert!(m1.read_bytes.saturating_sub(m0.read_bytes) <= 262_144);
        assert!(m1.hash_bytes.saturating_sub(m0.hash_bytes) <= 262_144);
        assert!(matches!(
            hist.page(&b2, StreamOwner(2), ("r-2", None), &mut tb()),
            Paged::Ready(_)
        ));
        hist.inject_dirty_for_test(&b1);
        let mut page = None;
        for _ in 0..8 {
            let (mb, _) = hist.metrics_snapshot();
            let step = hist.page(&b1, StreamOwner(1), ("r-1", None), &mut tb());
            let (ma, _) = hist.metrics_snapshot();
            assert!(ma.read_bytes.saturating_sub(mb.read_bytes) <= 262_144);
            assert!(ma.hash_bytes.saturating_sub(mb.hash_bytes) <= 262_144);
            assert!(ma.page_encode_bytes.saturating_sub(mb.page_encode_bytes) <= 262_144);
            if let Paged::Ready(p) = step {
                page = Some(p);
                break;
            }
        }
        let items = page.expect("300k page").decoded_items();
        let (m3, _) = hist.metrics_snapshot();
        assert!(m3.read_bytes < 310_000 && items.len() == 1);
        assert_eq!(
            hist.revalidate_before_send(&b1, StreamOwner(1), None, &mut tb()),
            WitnessStatus::Pending
        );
        assert_eq!(items[0]["text"].as_str().unwrap().len(), 300_000);
        assert_single_turn_250k(&routes, &mut hist, &tdir, &cwd);
    }

    fn verify_oversized_resume_yields_to_seat2(
        hist: &mut NativeHistory,
        (b1, b2): (&Binding, &Binding),
        (p1, p2, cwd): (&Path, &Path, &str),
        cursor: &Value,
    ) {
        let big_body = "z".repeat(100_000);
        for i in 0..12_usize {
            append_str(
                p1,
                &format!(
                    "{}\n",
                    user_row("s1", cwd, &format!("u-big-{i}"), &big_body)
                ),
            );
        }
        let (before_ov, _) = hist.metrics_snapshot();
        let (mut saw_rejected_yield, mut seat2_moved, mut fallback_page) = (false, false, None);
        for _ in 0..64 {
            let (mb, _) = hist.metrics_snapshot();
            let step = hist.page(b1, StreamOwner(3), ("r-ov", Some(cursor)), &mut tb());
            if let Paged::Ready(p) = step {
                fallback_page = Some(p);
                break;
            }
            assert_eq!(step, Paged::Pending);
            let (ma, _) = hist.metrics_snapshot();
            let enc = ma
                .page_encode_bytes
                .saturating_sub(before_ov.page_encode_bytes);
            if !saw_rejected_yield && enc > 524_288 {
                saw_rejected_yield = true;
                assert!(enc < 850_000 && ma.read_bytes.saturating_sub(mb.read_bytes) <= 262_144);
                seat2_moved = poll_seat2_once(hist, b2, p2, cwd);
            }
        }
        assert!(saw_rejected_yield && seat2_moved);
        assert_ne!(fallback_page.unwrap().cursor["epoch"], cursor["epoch"]);
    }

    fn seed_two_resume_files(routes: &Routes, tdir: &Path, cwd: &str) -> (PathBuf, PathBuf) {
        let (p1, p2) = (tdir.join("s1.jsonl"), tdir.join("s2.jsonl"));
        let seed = format!(
            "{}\n{}\n{}\n",
            user_row("s1", cwd, "u-1", "one"),
            user_row("s1", cwd, "u-2", "two"),
            user_row("s1", cwd, "u-3", "three"),
        );
        fs::write(&p1, seed).unwrap();
        fs::write(&p2, format!("{}\n", user_row("s2", cwd, "u-s2", "s2"))).unwrap();
        route_seat(routes, (SEAT1, "gen-1", "s1"), (cwd, &p1));
        route_seat(routes, (SEAT2, "gen-2", "s2"), (cwd, &p2));
        (p1, p2)
    }

    #[test]
    fn proof_resume_revalidation_bounded_delta_and_oversized_yield_fallback() {
        let (_root, routes, tdir, cwd) = setup_tr("prf-res-cap");
        let (p1, p2) = seed_two_resume_files(&routes, &tdir, &cwd);
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        let p_init = drain_open_page(&mut hist, &b1, StreamOwner(1), "r-0", None);
        drop(drain_open_page(
            &mut hist,
            &b2,
            StreamOwner(2),
            "r-s2",
            None,
        ));
        hist.release(&b1, StreamOwner(1));
        append_str(
            &p1,
            &format!("{}\n", user_row("s1", &cwd, "u-fit", "small-delta")),
        );
        let p_fit = drain_open_page(
            &mut hist,
            &b1,
            StreamOwner(2),
            "r-fit",
            Some(&p_init.cursor),
        );
        assert_eq!(p_fit.cursor["epoch"], p_init.cursor["epoch"]);
        assert_eq!(p_fit.decoded_items().len(), 1);
        hist.release(&b1, StreamOwner(2));
        verify_oversized_resume_yields_to_seat2(
            &mut hist,
            (&b1, &b2),
            (&p1, &p2, &cwd),
            &p_fit.cursor,
        );
    }

    fn verify_incompatible_same_length_rewrite(
        routes: &Routes,
        hist: &mut NativeHistory,
        (tdir, cwd): (&Path, &str),
    ) {
        let base = format!(
            "{}\n{}\n{}\n",
            user_row("s2", cwd, "u-1", "one"),
            user_row("s2", cwd, "u-2", "two"),
            user_row("s2", cwd, "u-3", "three"),
        );
        let r4 = user_row("s2", cwd, "u-4", "fourth");
        let (with_space, with_lf) = (format!("{base}{r4} "), format!("{base}{r4}\n"));
        let p = tdir.join("s2.jsonl");
        fs::write(&p, &with_space).unwrap();
        route_seat(routes, (SEAT2, "gen-2", "s2"), (cwd, &p));
        let b2 = binding_for(SEAT2, "gen-2");
        assert_eq!(
            drain_open_page(hist, &b2, StreamOwner(2), "r-2", None)
                .decoded_items()
                .len(),
            3
        );
        let corrupted = with_lf.replacen("one", "ONE", 1);
        assert_eq!(corrupted.len(), with_space.len());
        fs::write(&p, &corrupted).unwrap();
        assert!((0..64).any(|_| { hist.changes(&b2, StreamOwner(2), &mut tb()).is_none() }));
    }

    #[test]
    fn proof_observation_free_and_catchup_same_length_final_lf_and_incompatible_rewrite() {
        let (_root, routes, tdir, cwd) = setup_tr("prf-same-lf");
        let path = tdir.join("s1.jsonl");
        let r4 = user_row("s1", &cwd, "u-4", "same-len-fourth");
        let base = format!(
            "{}\n{}\n{}\n",
            user_row("s1", &cwd, "u-1", "one"),
            user_row("s1", &cwd, "u-2", "two"),
            user_row("s1", &cwd, "u-3", "three"),
        );
        let (with_space, with_lf) = (format!("{base}{r4} "), format!("{base}{r4}\n"));
        assert_eq!(with_space.len(), with_lf.len());
        fs::write(&path, &with_space).unwrap();
        route_seat(&routes, (SEAT1, "gen-1", "s1"), (&cwd, &path));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        assert_eq!(
            drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None)
                .decoded_items()
                .len(),
            3
        );
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        fs::write(&path, &with_lf).unwrap();
        let mut delivered = Vec::new();
        for _ in 0..64 {
            delivered.extend(hist.changes(&b, StreamOwner(1), &mut tb()).unwrap());
            if !delivered.is_empty() {
                break;
            }
        }
        assert_eq!(delivered.len(), 1);
        assert_eq!(
            delivered[0].1.to_value_for_test()["text"],
            json!("same-len-fourth")
        );
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        for _ in 0..200 {
            assert!(
                hist.changes(&b, StreamOwner(1), &mut tb())
                    .unwrap()
                    .is_empty()
            );
        }
        verify_incompatible_same_length_rewrite(&routes, &mut hist, (&tdir, &cwd));
    }
}
