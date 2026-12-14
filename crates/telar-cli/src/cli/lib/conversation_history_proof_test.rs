#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_endpoint::{Page, Paged, SnapshotSource, WitnessStatus};
    use super::super::conversation_history::{NativeHistory, Routes, reinstall, set_test_route};
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::home::InstallationHome;
    use super::super::host::load_host_state;
    use super::super::host_runner_test::unresolved_launch_crash::test_cli_env;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn install_acp_routes(root: &Path) -> Routes {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        fs::write(team.join("installation.ts"), INST).unwrap();
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], surfaces: {{ \"{CHAT}\": {{}} }}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-test\", cfg: {{ executable: \"/bin/echo\", args: [] }} }} }} }} }} }} as never);\n"
        );
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        let env = test_cli_env(root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        let routes = Routes::default();
        reinstall(&routes, &loaded.config, &home);
        routes
    }

    fn user_row(session: &str, cwd: &str, uuid: &str, text: &str) -> String {
        json!({
            "type": "user",
            "uuid": uuid,
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": { "role": "user", "content": text }
        })
        .to_string()
    }

    fn hidden_row(session: &str, cwd: &str, idx: usize) -> String {
        json!({
            "type": "assistant",
            "uuid": format!("h-{idx}"),
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": {
                "id": format!("mh-{idx}"),
                "role": "assistant",
                "model": "claude-opus-4-5",
                "content": [{ "type": "thinking", "thinking": format!("secret-{idx}") }]
            }
        })
        .to_string()
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn binding_for(seat: &str, gen_str: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_str.to_owned(),
        }
    }

    fn drain_open_page(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> Page {
        for _ in 0..512 {
            match hist.page(b, owner, req, from) {
                Paged::Ready(p) => return p,
                Paged::Pending => {}
                Paged::Unavailable => panic!("unexpected Unavailable"),
            }
        }
        panic!("open/resume did not finish within bound");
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
            hist.page(b, StreamOwner(4), "r-4", Some(cur_cursor)),
            Paged::Pending
        );
        let edited = fs::read_to_string(path)
            .unwrap()
            .replacen("new-file", "MOD-file", 1);
        fs::write(path, edited).unwrap();
        let after_edit = drain_open_page(hist, b, StreamOwner(4), "r-4", Some(cur_cursor));
        assert_ne!(after_edit.cursor["epoch"], cur_cursor["epoch"]);
        assert_eq!(after_edit.items[0]["text"], json!("MOD-file"));

        let repl2 = tdir.join("s1.tmp2");
        fs::write(
            &repl2,
            format!("{}\n", user_row("s1", cwd, "u-z", "after-send-check")),
        )
        .unwrap();
        fs::rename(&repl2, path).unwrap();
        assert_eq!(
            hist.revalidate_before_send(b, StreamOwner(4), None),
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
        assert_eq!(unchanged.items, Vec::<Value>::new());

        append_str(
            path,
            &format!("{}\n", user_row("s1", cwd, "u-cli-2", "cli-after")),
        );
        let mut live = Vec::new();
        for _ in 0..64 {
            live.extend(hist.changes(b, StreamOwner(3)).unwrap());
            if !live.is_empty() {
                break;
            }
        }
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].1["text"], json!("cli-after"));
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
            hist.page(&b, StreamOwner(2), "r-2", Some(&first.cursor)),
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
        let texts: Vec<&str> = resumed
            .items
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
        for _ in 0..256 {
            drop(hist.changes(b, StreamOwner(1)).unwrap());
            if !hist.has_pending_work(b, StreamOwner(1)) {
                break;
            }
        }
    }

    struct ScalingReport {
        input_bytes: usize,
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
            worst_pump_bytes: a.worst_pump_bytes,
        }
    }

    fn write_scaling_fixture(root: &Path, rows: usize) -> (Routes, String, PathBuf, usize) {
        let routes = install_acp_routes(root);
        let tdir = root.join("tr");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        let path = tdir.join("s1.jsonl");
        let mut content = String::new();
        for i in 0..rows {
            content.push_str(&user_row(
                "s1",
                &cwd,
                &format!("u-{i}"),
                &format!("msg-{i}"),
            ));
            content.push('\n');
        }
        fs::write(&path, &content).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );
        (routes, cwd, path, content.len())
    }

    fn measure_scaling_run(rows: usize, hidden_tail: usize) -> ScalingReport {
        let tag = format!("prf-scale-{rows}-{hidden_tail}");
        let root = scratch(&tag).unwrap();
        let (routes, cwd, path, input_bytes) = write_scaling_fixture(&root, rows);
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        let mut page = drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None);
        while !page.complete {
            let Paged::Ready(next) = hist.next(&b, StreamOwner(1), &page.cursor) else {
                panic!("expected next page");
            };
            page = next;
        }
        let (open, retained_open) = hist.metrics_snapshot();

        let tail_start = fs::metadata(&path).unwrap().len();
        if hidden_tail > 0 {
            drain_hidden_tail(&mut hist, &b, &path, &cwd, hidden_tail);
        }
        let tail_input = usize::try_from(
            fs::metadata(&path)
                .unwrap()
                .len()
                .saturating_sub(tail_start),
        )
        .unwrap();
        let (after_tail, _) = hist.metrics_snapshot();
        hist.release(&b, StreamOwner(1));
        let (_, retained_detached) = hist.metrics_snapshot();
        drop(drain_open_page(
            &mut hist,
            &b,
            StreamOwner(2),
            "r-2",
            Some(&page.cursor),
        ));
        let (after_resume, _) = hist.metrics_snapshot();
        ScalingReport {
            input_bytes,
            open,
            tail_input,
            tail: sub_metrics(after_tail, open),
            resume: sub_metrics(after_resume, after_tail),
            retained_open,
            retained_detached,
        }
    }

    fn verify_two_seat_fairness() {
        let root = scratch("prf-fair-two").unwrap();
        let routes = install_acp_routes(&root);
        let tdir = root.join("tr");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
        let (p1, p2) = (tdir.join("s1.jsonl"), tdir.join("s2.jsonl"));
        let mut big = String::new();
        for i in 0..320_usize {
            big.push_str(&user_row("s1", &cwd, &format!("b-{i}"), "burst"));
            big.push('\n');
        }
        fs::write(&p1, &big).unwrap();
        fs::write(
            &p2,
            format!("{}\n", user_row("s2", &cwd, "u-2", "fast-seat")),
        )
        .unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &p1.display().to_string()),
        );
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &p2.display().to_string()),
        );
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        assert_eq!(hist.page(&b1, StreamOwner(1), "r-1", None), Paged::Pending);
        let p2_ready = hist.page(&b2, StreamOwner(2), "r-2", None);
        assert!(
            matches!(p2_ready, Paged::Ready(_)),
            "seat 2 must progress before seat 1 finishes"
        );
    }

    #[test]
    fn proof_bounded_work_bursts_scaling_hidden_tail_and_fairness() {
        let r2 = measure_scaling_run(2_048, 0);
        let r4 = measure_scaling_run(4_096, 0);
        let r8 = measure_scaling_run(8_192, 1_000);
        let (s2k, s4k, s8k) = (
            r2.open.proj_state_bytes,
            r4.open.proj_state_bytes,
            r8.open.proj_state_bytes,
        );
        let (w2k, w4k, w8k) = (
            r2.open.worst_pump_bytes,
            r4.open.worst_pump_bytes,
            r8.open.worst_pump_bytes,
        );
        let tail_state = r8.tail.proj_state_bytes;

        assert!(s2k > 0 && s4k > s2k && s8k > s4k);
        assert!(
            s4k <= s2k.saturating_mul(23) / 10,
            "4k state {s4k} vs 2k {s2k}"
        );
        assert!(
            s8k <= s4k.saturating_mul(23) / 10,
            "8k state {s8k} vs 4k {s4k}"
        );
        assert!(
            s8k < 25_000_000,
            "8k state {s8k} must stay well below 161,205,125"
        );
        assert!(
            tail_state < 1_000_000,
            "1k tail state {tail_state} must be O(tail), was 40,728,372"
        );
        assert!(
            r8.tail.key_visits <= 3_000,
            "hidden tail visits only its own keys: {}",
            r8.tail.key_visits
        );
        assert!(w8k <= w2k.saturating_mul(2) && w4k <= w2k.saturating_mul(2));
        assert!(r8.retained_detached < r8.retained_open);
        assert_eq!(
            r8.resume.proj_calls, 0,
            "unchanged resume must re-hash without reprojecting"
        );
        assert_eq!(
            r8.resume.hash_bytes,
            r8.input_bytes.saturating_add(r8.tail_input)
        );
        verify_two_seat_fairness();
    }

    fn verify_lazy_paging_4k(hist: &mut NativeHistory, b1: &Binding) {
        let page1 = drain_open_page(hist, b1, StreamOwner(1), "r-1", None);
        assert!(!page1.complete);
        let (after_p1, _) = hist.metrics_snapshot();
        assert!(
            after_p1.page_encode_bytes <= 524_288,
            "page 1 must build lazily without encoding all pages: {}",
            after_p1.page_encode_bytes
        );
        let Paged::Ready(mut cur_page) = hist.next(b1, StreamOwner(1), &page1.cursor) else {
            panic!("expected page 2");
        };
        let (after_p2, _) = hist.metrics_snapshot();
        assert!(after_p2.page_encode_bytes > after_p1.page_encode_bytes);
        while !cur_page.complete {
            let Paged::Ready(next_p) = hist.next(b1, StreamOwner(1), &cur_page.cursor) else {
                panic!("expected next page");
            };
            cur_page = next_p;
        }
    }

    fn poll_seat2_once(hist: &mut NativeHistory, b2: &Binding, p2: &Path, cwd: &str) -> bool {
        append_str(
            p2,
            &format!("{}\n", user_row("s2", cwd, "u-s2-live", "s2-during-verify")),
        );
        for _ in 0..8 {
            let got = hist.changes(b2, StreamOwner(2)).unwrap();
            if !got.is_empty() {
                assert_eq!(got[0].1["text"], json!("s2-during-verify"));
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
        for _ in 0..16 {
            out.extend(hist.changes(b, owner).unwrap());
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    #[test]
    fn proof_bounded_work_bursts_chunked_verify_lazy_paging_and_second_seat() {
        let root = scratch("prf-chunk-ver").unwrap();
        let (routes, cwd, path, _in_bytes) = write_scaling_fixture(&root, 8_192);
        let p2 = root.join("tr/s2.jsonl");
        fs::write(&p2, format!("{}\n", user_row("s2", &cwd, "u-s2", "seat-2"))).unwrap();
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &p2.display().to_string()),
        );
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        verify_lazy_paging_4k(&mut hist, &b1);
        assert!(matches!(
            hist.page(&b2, StreamOwner(2), "r-2", None),
            Paged::Ready(_)
        ));
        append_str(
            &path,
            &format!("{}\n", user_row("s1", &cwd, "u-app", "after-4096")),
        );
        let mut seat2_progressed = false;
        let mut delivered = Vec::new();
        for _ in 0..32 {
            let (before, _) = hist.metrics_snapshot();
            let batch = hist.changes(&b1, StreamOwner(1)).unwrap();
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
        assert_eq!(delivered[0].1["text"], json!("after-4096"));
    }

    #[test]
    fn proof_observation_free_and_catchup_incomplete_tail_idles_until_lf() {
        let root = scratch("prf-idle-tail").unwrap();
        let routes = install_acp_routes(&root);
        let tdir = root.join("tr");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.canonicalize().unwrap().display().to_string();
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
        let mut hist = NativeHistory::new(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        let page = drain_open_page(&mut hist, &b, StreamOwner(1), "r-1", None);
        assert_eq!(page.items.len(), 3);
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        let (before, _) = hist.metrics_snapshot();
        for _ in 0..100 {
            assert_eq!(hist.changes(&b, StreamOwner(1)).unwrap(), Vec::new());
            assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        }
        let (after, _) = hist.metrics_snapshot();
        assert!(after.read_bytes.saturating_sub(before.read_bytes) < 2_500);
        let full = user_row("s1", &cwd, "u-4", "completed-after-lf");
        append_str(&path, &format!("{}\n", full.trim_start_matches('{')));
        let delivered = drain_one_upsert(&mut hist, &b, StreamOwner(1));
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].1["text"], json!("completed-after-lf"));
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        assert_eq!(hist.changes(&b, StreamOwner(1)).unwrap(), Vec::new());
    }
}
