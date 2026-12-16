#[cfg(test)]
mod tests {
    use super::super::attach_transcript::Transcript;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{Page, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_index::{
        HistoryIndex, HistoryMetrics, MAX_RECORD_BYTES,
    };
    use super::super::conversation_history_stage::StageTracker;
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
    use super::super::conversation_source_view::{SourceCache, SourceView};
    use super::super::conversation_stream_reader::StreamFileCursor;
    use super::super::runner_impl::{ExchangeReply, InstallationWorld};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;
    use telar_powers::files::FileStamp;
    use telar_scratch::scratch;

    #[derive(Clone, Copy)]
    enum SeedBlocks {
        Empty,
        Three,
    }

    const CHAT: &str = "acme/surface/chat/1";
    const SESS: &str = "s-lf";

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

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn drain_open(hist: &mut NativeHistory, b: &Binding, owner: StreamOwner, req: &str) -> Page {
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            match hist.page(b, owner, (req, None), &mut tb) {
                Paged::Ready(p) => return p,
                Paged::Pending => {}
                Paged::Unavailable => panic!("unexpected CAPABILITY_UNAVAILABLE on open"),
            }
        }
        panic!("open did not complete");
    }

    fn collect_snapshot(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> Vec<Value> {
        let first = drain_open(hist, b, owner, req);
        let mut items = first.decoded_items();
        let mut cur = first.cursor;
        let mut complete = first.complete;
        while !complete {
            let mut tb = TurnBudget::fresh();
            if let Paged::Ready(p) = hist.next(b, owner, &cur, &mut tb) {
                items.extend(p.decoded_items());
                cur = p.cursor;
                complete = p.complete;
            }
        }
        items
    }

    fn drain_live(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        want: usize,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let batch = hist
                .changes(b, owner, &mut tb)
                .expect("unexpected tail failure");
            out.extend(batch.into_iter().map(|(_, item)| item.to_value_for_test()));
            if out.len() >= want {
                break;
            }
        }
        out
    }

    fn seed_3000_anchor_row(cwd: &str, mode: SeedBlocks) -> String {
        let big_id = "m".repeat(3_000);
        let content = match mode {
            SeedBlocks::Empty => json!([]),
            SeedBlocks::Three => json!([
                { "type": "text", "text": "s0" },
                { "type": "text", "text": "s1" },
                { "type": "text", "text": "s2" },
            ]),
        };
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": "A",
                "sessionId": SESS,
                "cwd": cwd,
                "message": { "role": "assistant", "id": big_id, "content": content },
            })
        )
    }

    fn three_block_row_of_len(cwd: &str, uuid: &str, target: usize) -> String {
        let build = |lens: [usize; 3]| -> String {
            format!(
                "{}\n",
                json!({
                    "type": "assistant",
                    "uuid": uuid,
                    "sessionId": SESS,
                    "cwd": cwd,
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "text", "text": "a".repeat(lens[0]) },
                            { "type": "text", "text": "b".repeat(lens[1]) },
                            { "type": "text", "text": "c".repeat(lens[2]) },
                        ],
                    },
                })
            )
        };
        let base = build([0, 0, 0]).len();
        let rem = target.checked_sub(base).expect("target too small");
        let q = rem / 3;
        let r = rem % 3;
        let row = build([q.saturating_add(r), q, q]);
        assert_eq!(row.len(), target);
        row
    }

    fn two_id_string_row_of_len(cwd: &str, target: usize) -> String {
        let build = |n: usize| -> String {
            format!(
                "{}\n",
                json!({
                    "type": "assistant",
                    "uuid": "z",
                    "sessionId": SESS,
                    "cwd": cwd,
                    "message": { "role": "assistant", "id": "m", "content": "x".repeat(n) },
                })
            )
        };
        let base = build(0).len();
        let row = build(target.checked_sub(base).expect("target too small"));
        assert_eq!(row.len(), target);
        row
    }

    fn two_id_string_padded_row_of_len(cwd: &str, target: usize) -> String {
        let build = |pad_len: usize| -> String {
            format!(
                "{}\n",
                json!({
                    "type": "assistant",
                    "uuid": "z",
                    "sessionId": SESS,
                    "cwd": cwd,
                    "pad": "p".repeat(pad_len),
                    "message": { "role": "assistant", "id": "m", "content": "x".repeat(400_000) },
                })
            )
        };
        let base = build(0).len();
        let row = build(target.checked_sub(base).expect("target too small"));
        assert_eq!(row.len(), target);
        row
    }

    fn two_520k_blocks_row(cwd: &str) -> String {
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": "u-520",
                "sessionId": SESS,
                "cwd": cwd,
                "message": {
                    "role": "assistant",
                    "id": "m-520",
                    "content": [
                        { "type": "text", "text": "p".repeat(520_000) },
                        { "type": "text", "text": "q".repeat(520_000) },
                    ],
                },
            })
        )
    }

    fn render_item(
        mut enc: ItemFrameEncoder,
        (at, stamp): (&Transcript, FileStamp),
        cache: &mut SourceCache,
        metrics: &mut HistoryMetrics,
    ) -> Value {
        for _ in 0..512 {
            let mut tb4 = TurnBudget::fresh();
            let mut v2 = SourceView::file(at, stamp, cache, &mut tb4, metrics);
            match enc.step_from_source(&mut v2) {
                ItemEncodeStep::Pending => {}
                ItemEncodeStep::Done(frame) => {
                    return serde_json::from_str(&frame.to_string_for_test()).unwrap();
                }
                other @ (ItemEncodeStep::Overflow
                | ItemEncodeStep::SoftLimit
                | ItemEncodeStep::StampChanged(_)) => panic!("lf encode failed: {other:?}"),
            }
        }
        panic!("encoder did not finish");
    }
    fn render_changes(
        index: &HistoryIndex,
        changes: Vec<super::super::conversation_range_delta::ChangeRef>,
        (at, stamp): (&Transcript, FileStamp),
        cache: &mut SourceCache,
        metrics: &mut HistoryMetrics,
    ) -> Vec<Value> {
        let mut out = Vec::with_capacity(changes.len());
        for ch in changes {
            let ord = usize::try_from(ch.order).unwrap();
            let mut tb3 = TurnBudget::fresh();
            let mut v = SourceView::file(at, stamp, cache, &mut tb3, metrics);
            let (mut meta, _, _) = index.item_descriptor(&mut v, ord).unwrap().unwrap();
            meta.revision = ch.revision;
            let enc = ItemFrameEncoder::new_from_range(
                &meta,
                (ch.raw_start, ch.raw_len),
                MAX_RECORD_BYTES,
                None,
            );
            out.push(render_item(enc, (at, stamp), cache, metrics));
        }

        out
    }
    fn run_reducer_pass(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        raw: &str,
        _stamp: FileStamp,
    ) -> Vec<Value> {
        let p = Path::new(cwd).join("lf-pass.jsonl");
        fs::write(&p, raw).unwrap();
        let at = Transcript::locate(cwd, &p.display().to_string()).unwrap();
        let stamp = at.stamp().unwrap();
        let mut index = HistoryIndex::default();
        let tracker = StageTracker::new();
        let cursor = StreamFileCursor::new(stamp.id(), stamp, (0, stamp.size()), &Sha256::new());
        let mut pass = RangeReducerPass::new(cursor, &index, (1, String::from("s-red")), tracker);
        let mut cache = SourceCache::new(4);
        let mut metrics = HistoryMetrics::default();
        let route_meta = (profile, SESS, cwd);
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            match pass.step(
                world,
                route_meta,
                (&at, &mut cache, &index),
                (&mut tb, &mut metrics),
            ) {
                RangeReduceStep::Pending => {}
                RangeReduceStep::Done(red) => {
                    let mut tb2 = TurnBudget::fresh();
                    let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb2, &mut metrics);
                    let (_, changes) = red.commit_index(&mut index, &mut view).unwrap();
                    return render_changes(&index, changes, (&at, stamp), &mut cache, &mut metrics);
                }
                RangeReduceStep::StampChanged(_)
                | RangeReduceStep::Incomplete { .. }
                | RangeReduceStep::CapacityExceeded
                | RangeReduceStep::Failed => {
                    panic!("reducer pass failed for len {}", raw.len())
                }
            }
        }
        panic!("reducer pass did not finish");
    }

    fn direct_project(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        raw: &str,
    ) -> Vec<Value> {
        let args = json!({
            "runtime": profile.get("runtime"),
            "profile": profile,
            "session": SESS,
            "context": { "cwd": cwd },
            "transcript": raw,
        });
        match world.exchange_frame("runtime:history", args, None).unwrap() {
            ExchangeReply::Answer(v) => v.as_array().unwrap().clone(),
            ExchangeReply::Error { .. } => panic!("direct project failed"),
        }
    }

    fn assert_seeded_3000_range(start: usize, end: usize) {
        let root = scratch(&format!("lf-boundary-{start}-{end}")).unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let seed_empty = seed_3000_anchor_row(&cwd, SeedBlocks::Empty);
        let expected_prefix = format!("assistant:m:{}:", "m".repeat(3_000));
        for (idx, target) in (start..=end).enumerate() {
            let row = three_block_row_of_len(&cwd, "A", target);
            let parsed_row: Value = serde_json::from_str(&row).unwrap();
            let want_blocks = parsed_row["message"]["content"].as_array().unwrap();
            let path = tdir.join(format!("s-{target}.jsonl"));
            fs::write(&path, format!("{seed_empty}{row}")).unwrap();
            let seat = format!("s-a-{idx}");
            let b = binding(&seat, "g1");
            route(&routes, (&seat, "g1"), (&cwd, &path));
            let items = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-1");
            assert_eq!(items.len(), 3, "seeded empty anchor failed at {target}");
            for (slot, item) in items.iter().enumerate() {
                assert_eq!(item["id"], json!(format!("{expected_prefix}{slot}")));
                assert_eq!(item["order"], json!(slot));
                assert_eq!(item["revision"], json!(1));
                assert_eq!(item["role"], json!("assistant"));
                assert_eq!(item["text"], want_blocks[slot]["text"]);
            }
            hist.release(&b, StreamOwner(1));
        }
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048545_to_1048548() {
        assert_seeded_3000_range(1_048_545, 1_048_548);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048549_to_1048552() {
        assert_seeded_3000_range(1_048_549, 1_048_552);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048553_to_1048556() {
        assert_seeded_3000_range(1_048_553, 1_048_556);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048557_to_1048560() {
        assert_seeded_3000_range(1_048_557, 1_048_560);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048561_to_1048564() {
        assert_seeded_3000_range(1_048_561, 1_048_564);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048565_to_1048568() {
        assert_seeded_3000_range(1_048_565, 1_048_568);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048569_to_1048572() {
        assert_seeded_3000_range(1_048_569, 1_048_572);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_1048573_to_1048576() {
        assert_seeded_3000_range(1_048_573, 1_048_576);
    }

    #[test]
    fn history_lf_boundary_seeded_3000_alias_controls_and_live_revision() {
        let root = scratch("lf-boundary-3000-ctrl").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let seed_empty = seed_3000_anchor_row(&cwd, SeedBlocks::Empty);
        let seed_three = seed_3000_anchor_row(&cwd, SeedBlocks::Three);
        let expected_prefix = format!("assistant:m:{}:", "m".repeat(3_000));

        let p_short = tdir.join("short-1044000.jsonl");
        fs::write(
            &p_short,
            format!(
                "{seed_empty}{}",
                three_block_row_of_len(&cwd, "A", 1_044_000)
            ),
        )
        .unwrap();
        let b_short = binding("s-short", "g1");
        route(&routes, ("s-short", "g1"), (&cwd, &p_short));
        let short_items = collect_snapshot(&mut hist, &b_short, StreamOwner(1), "r-short");
        assert_eq!(short_items.len(), 3);
        assert_eq!(short_items[0]["id"], json!(format!("{expected_prefix}0")));

        let p_rev = tdir.join("rev-1048576.jsonl");
        fs::write(&p_rev, &seed_three).unwrap();
        let b_rev = binding("s-rev", "g1");
        route(&routes, ("s-rev", "g1"), (&cwd, &p_rev));
        assert_eq!(
            collect_snapshot(&mut hist, &b_rev, StreamOwner(2), "r-rev").len(),
            3
        );
        append_str(&p_rev, &three_block_row_of_len(&cwd, "A", 1_048_576));
        hist.inject_dirty_for_test(&b_rev);
        let tail = drain_live(&mut hist, &b_rev, StreamOwner(2), 3);
        assert_eq!(tail.len(), 3);
        for (slot, item) in tail.iter().enumerate() {
            assert_eq!(item["id"], json!(format!("{expected_prefix}{slot}")));
            assert_eq!(item["order"], json!(slot));
            assert_eq!(item["revision"], json!(1));
        }

        let p_noseed = tdir.join("noseed-1048576.jsonl");
        fs::write(&p_noseed, three_block_row_of_len(&cwd, "A", 1_048_576)).unwrap();
        let b_ns = binding("s-ns", "g1");
        route(&routes, ("s-ns", "g1"), (&cwd, &p_noseed));
        let ns_items = collect_snapshot(&mut hist, &b_ns, StreamOwner(3), "r-ns");
        assert_eq!(ns_items.len(), 3);
        assert_eq!(ns_items[0]["id"], json!("assistant:u:A:0"));
    }

    #[test]
    fn history_lf_boundary_two_id_string_native_and_arrays_at_1_mib() {
        let root = scratch("lf-boundary-two-id").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));

        for (idx, target) in (1_048_573_usize..=1_048_576).enumerate() {
            let row = two_id_string_padded_row_of_len(&cwd, target);
            let path = tdir.join(format!("str-{target}.jsonl"));
            fs::write(&path, &row).unwrap();
            let seat = format!("s-str-{idx}");
            let b = binding(&seat, "g1");
            route(&routes, (&seat, "g1"), (&cwd, &path));
            let items = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-str");
            assert_eq!(items.len(), 1, "two-ID padded string failed at {target}");
            assert_eq!(items[0]["id"], json!("assistant:m:m:0"));
            assert_eq!(items[0]["text"].as_str().unwrap().len(), 400_000);
            hist.release(&b, StreamOwner(1));
        }

        let p_arr = tdir.join("two-520k.jsonl");
        let row_520 = two_520k_blocks_row(&cwd);
        assert!(row_520.len() <= 1_048_576);
        fs::write(&p_arr, &row_520).unwrap();
        let b_arr = binding("s-arr", "g1");
        route(&routes, ("s-arr", "g1"), (&cwd, &p_arr));
        let arr_items = collect_snapshot(&mut hist, &b_arr, StreamOwner(2), "r-arr");
        assert_eq!(arr_items.len(), 2);
        assert_eq!(arr_items[0]["id"], json!("assistant:m:m-520:0"));
        assert_eq!(arr_items[0]["text"].as_str().unwrap().len(), 520_000);
        assert_eq!(arr_items[1]["id"], json!("assistant:m:m-520:1"));
        assert_eq!(arr_items[1]["text"].as_str().unwrap().len(), 520_000);
    }

    fn send_stage_frag(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        req: &Value,
        transcript: &str,
    ) -> Value {
        let args = json!({
            "runtime": profile.get("runtime"),
            "profile": profile,
            "session": SESS,
            "context": { "cwd": cwd, "reducer": req },
            "transcript": transcript,
        });
        let ExchangeReply::Answer(ans) =
            world.exchange_frame("runtime:history", args, None).unwrap()
        else {
            panic!("stage call failed");
        };
        ans
    }

    fn assert_varied_fragments_and_empty_final(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        split_row: &str,
    ) {
        let stage_id = "frag-empty-final";
        let cuts = [
            160_000_usize,
            260_000,
            420_000,
            680_000,
            900_000,
            split_row.len(),
        ];
        let mut pos = 0_usize;
        for (i, &end) in cuts.iter().enumerate() {
            let req = json!({
                "phase": "stage", "stageId": stage_id, "line": 0,
                "reset": i == 0, "final": false, "hashCap": 262_144,
            });
            let ans = send_stage_frag(world, profile, cwd, &req, split_row.get(pos..end).unwrap());
            assert_eq!(ans["accepted"], json!(true));
            pos = end;
        }
        let fin_req = json!({
            "phase": "stage", "stageId": stage_id, "line": 0,
            "reset": false, "final": true, "hashCap": 262_144, "maxBytes": 65_536,
        });
        let fin = send_stage_frag(world, profile, cwd, &fin_req, "");
        assert_eq!(fin["accepted"], json!(true));
        assert_eq!(fin["keys"]["hasVisible"], json!(true));
        let items_req = json!({
            "phase": "items", "stageId": stage_id, "line": 0,
            "seen": [], "aliases": {}, "moreInputs": false, "maxBytes": 65_536,
        });
        let items_ans = send_stage_frag(world, profile, cwd, &items_req, "");
        assert_eq!(items_ans["done"], json!(true));
        let mut pool: Vec<String> = items_ans["itemPool"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let red_ans = drain_stage_reduce(world, profile, cwd, stage_id, &mut pool);
        let got = pull_stage_items(world, profile, cwd, (stage_id, &red_ans, &pool));
        assert_eq!(got, direct_project(world, profile, cwd, split_row));
    }

    fn drain_stage_reduce(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        stage_id: &str,
        pool: &mut Vec<String>,
    ) -> Value {
        for _ in 0..32 {
            let req = json!({
                "phase": "reduce",
                "stageId": stage_id,
                "line": 0,
                "nextOrder": 0,
                "seen": [],
                "aliases": {},
                "items": {},
                "moreInputs": false,
                "hashCap": 262_144,
                "maxBytes": 65_536,
            });
            let ans = send_stage_frag(world, profile, cwd, &req, "");
            if let Some(arr) = ans.get("deltaPool").and_then(Value::as_array) {
                pool.extend(arr.iter().filter_map(|v| v.as_str().map(str::to_owned)));
            }
            if ans.get("done").and_then(Value::as_bool) != Some(false) {
                return ans;
            }
        }
        panic!("varied fragment reduce did not finish");
    }

    fn assemble_pulled_item(meta: &Value, text: &str, pool: &[String]) -> Value {
        let raw_id = meta["id"].as_str().unwrap_or("");
        let id = if raw_id.is_empty() {
            let role = meta["role"].as_str().unwrap();
            let pref = meta["anchorPrefix"].as_str().unwrap();
            let aidx_u64: u64 = serde_json::from_value(meta["anchorIdx"].clone()).unwrap();
            let aidx = usize::try_from(aidx_u64).unwrap();
            let slot: u64 = serde_json::from_value(meta["slot"].clone()).unwrap();
            if pref.is_empty() {
                format!("{role}:{}:{slot}", pool[aidx])
            } else {
                format!("{role}:{pref}:{}:{slot}", pool[aidx])
            }
        } else {
            raw_id.to_owned()
        };
        json!({
            "id": id,
            "order": meta["order"],
            "revision": meta["revision"],
            "role": meta["role"],
            "text": text,
        })
    }

    fn pull_stage_items(
        world: &mut InstallationWorld,
        profile: &Value,
        cwd: &str,
        (stage_id, red_ans, pool): (&str, &Value, &[String]),
    ) -> Vec<Value> {
        let inline = red_ans["changes"].as_array().unwrap();
        let count_u64: u64 = serde_json::from_value(red_ans["changeCount"].clone()).unwrap();
        let count = usize::try_from(count_u64).unwrap();
        if inline.len() == count {
            return inline.clone();
        }
        let mut texts: Vec<String> = vec![String::new(); count];
        let mut meta: Vec<Option<Value>> = vec![None; count];
        for _ in 0..64 {
            let req = json!({
                "phase": "pull",
                "stageId": stage_id,
                "line": 0,
                "maxBytes": 200_000,
            });
            let ans = send_stage_frag(world, profile, cwd, &req, "");
            for ch in ans["chunks"].as_array().unwrap() {
                let idx_u64: u64 = serde_json::from_value(ch["index"].clone()).unwrap();
                let idx = usize::try_from(idx_u64).unwrap();
                texts[idx].push_str(ch["text"].as_str().unwrap());
                meta[idx] = Some(ch.clone());
            }
            if ans["done"] == json!(true) {
                return (0..count)
                    .map(|i| assemble_pulled_item(meta[i].as_ref().unwrap(), &texts[i], pool))
                    .collect();
            }
        }
        panic!("varied fragment pull did not finish");
    }

    fn run_two_id_parity_range(label: &str, lo: usize, hi: usize, empty_final_len: Option<usize>) {
        let root = scratch(label).unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let probe = tdir.join("probe.jsonl");
        fs::write(&probe, "").unwrap();
        let stamp = Transcript::locate(&cwd, &probe.display().to_string())
            .unwrap()
            .stamp()
            .unwrap();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let b_init = binding("s-init", "g1");
        route(&routes, ("s-init", "g1"), (&cwd, &probe));
        assert_eq!(
            collect_snapshot(&mut hist, &b_init, StreamOwner(1), "r-init"),
            Vec::<Value>::new()
        );
        let profile = json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": "acct-test",
            "cfg": { "executable": "/bin/echo", "args": [] },
        });
        let world = hist.world_for_test_mut().unwrap();
        for target in lo..=hi {
            let row = two_id_string_row_of_len(&cwd, target);
            let staged = run_reducer_pass(world, &profile, &cwd, &row, stamp);
            let direct = direct_project(world, &profile, &cwd, &row);
            assert_eq!(staged, direct, "parity mismatch at {target}");
        }
        if let Some(len) = empty_final_len {
            let split_row = two_id_string_row_of_len(&cwd, len);
            assert_varied_fragments_and_empty_final(world, &profile, &cwd, &split_row);
        }
    }

    #[test]
    fn history_lf_boundary_two_id_full_string_reducer_direct_parity_1048573_1048574() {
        run_two_id_parity_range("lf-boundary-direct-a", 1_048_573, 1_048_574, None);
    }

    #[test]
    fn history_lf_boundary_two_id_full_string_reducer_direct_parity_1048575_1048576_and_empty_final()
     {
        run_two_id_parity_range(
            "lf-boundary-direct-b",
            1_048_575,
            1_048_576,
            Some(1_048_576),
        );
    }
}
