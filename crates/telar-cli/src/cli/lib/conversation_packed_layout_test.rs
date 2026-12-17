#[cfg(test)]
mod tests {
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_history_avl::{ItemLookupKey, PackedIndex};
    use super::super::conversation_history_index::{CommitCursor, HistoryIndex, HistoryMetrics};
    use super::super::conversation_history_packed::{
        ITEM_NONE, InPlaceMergeState, PACKED_PAGE_BYTES, PackedItem,
    };
    use super::super::conversation_range_delta::PendingRevision;
    use super::super::conversation_source_view::{EMPTY_SOURCE_POS, SourceErr, SourceView};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn append_json_string(buf: &mut Vec<u8>, s: &str) -> u32 {
        let pos = u32::try_from(buf.len()).unwrap();
        let raw = serde_json::to_string(s).unwrap();
        buf.extend_from_slice(raw.as_bytes());
        buf.push(b'\n');
        pos
    }

    fn make_item(slot: u64, anchor_pos: u32, raw_start: u32, raw_len: u32) -> PackedItem {
        PackedItem {
            digest: [0xAB; 16],
            slot,
            left: ITEM_NONE,
            right: ITEM_NONE,
            balance: 0,
            revision: 0,
            role: 1,
            anchor_prefix: 1,
            raw_start,
            raw_len_minus_1: raw_len.saturating_sub(1),
            owner_absent: 1,
            sort_hint: 0,
            anchor_pos,
            owner_pos: 0,
        }
    }

    #[test]
    fn packed_layout_exact_sizes_and_500_block_shared_anchor_budget() {
        assert_eq!(PACKED_PAGE_BYTES, 4_096);
        assert_eq!(size_of::<PendingRevision>(), 24);
        let mut src = Vec::new();
        let anchor = "字".repeat(1_000);
        let anchor_pos = append_json_string(&mut src, &anchor);
        let body_pos = append_json_string(&mut src, &"x".repeat(2_020));
        let mut idx = PackedIndex::default();
        let mut tb = TurnBudget::fresh();
        let mut m = HistoryMetrics::default();
        let mut view = SourceView::slice(&src, &mut tb, &mut m);
        idx.insert_seen([1_u8; 16]).unwrap();
        idx.insert_intern(
            &mut view,
            &anchor,
            anchor_pos,
            &mut InPlaceMergeState::default(),
        )
        .unwrap();
        idx.insert_alias(
            &mut view,
            (&format!("u:{anchor}"), &format!("m:{anchor}")),
            (anchor_pos, anchor_pos),
            &mut InPlaceMergeState::default(),
        )
        .unwrap();
        for slot in 0..500_u64 {
            let item = make_item(slot, anchor_pos, body_pos, 2_022);
            idx.upsert_item(&mut view, &anchor, item).unwrap();
        }
        assert_eq!(idx.items.len(), 500);
        let bytes = idx.allocated_bytes();
        assert!(
            bytes <= 60_416,
            "500-block shared-anchor packed index {bytes} > 60416"
        );
        for slot in [0_u64, 1, 249, 499, 500] {
            let found = idx
                .lookup_item(
                    &mut view,
                    ItemLookupKey {
                        role: 1,
                        anchor_prefix: 1,
                        anchor: &anchor,
                        slot,
                    },
                )
                .unwrap();
            assert_eq!(found.is_some(), slot < 500);
        }
    }

    #[test]
    fn packed_layout_420_distinct_4k_keys_and_8192_users_bounds() {
        let mut src420 = Vec::new();
        let mut idx420 = PackedIndex::default();
        let mut keys = Vec::with_capacity(420);
        for i in 0..420_usize {
            let k = format!("k{i:04}-{}", "a".repeat(4_080));
            let pos = append_json_string(&mut src420, &k);
            keys.push((k, pos));
        }
        let mut tb = TurnBudget::fresh();
        let mut m = HistoryMetrics::default();
        let mut view = SourceView::slice(&src420, &mut tb, &mut m);
        for (k, pos) in &keys {
            idx420
                .insert_intern(&mut view, k, *pos, &mut InPlaceMergeState::default())
                .unwrap();
            idx420
                .insert_alias(
                    &mut view,
                    (&format!("u:{k}"), &format!("m:{k}")),
                    (*pos, *pos),
                    &mut InPlaceMergeState::default(),
                )
                .unwrap();
            let item = make_item(0, *pos, *pos, 4_088);
            idx420.upsert_item(&mut view, k, item).unwrap();
        }
        let bytes420 = idx420.allocated_bytes();
        assert!(bytes420 <= 68_608, "420-ID 4KiB index {bytes420} > 68608");

        let mut src8k = Vec::new();
        let mut idx8k = PackedIndex::default();
        let mut users = Vec::with_capacity(8_192);
        for i in 0..8_192_usize {
            let u = format!("user-uuid-{i:06}");
            let pos = append_json_string(&mut src8k, &u);
            users.push((u, pos));
        }
        let mut view8k = SourceView::slice(&src8k, &mut tb, &mut m);
        for (i, (u, pos)) in users.iter().enumerate() {
            let mut d = [0_u8; 16];
            d[..8].copy_from_slice(&u64::try_from(i).unwrap().to_le_bytes());
            idx8k.insert_seen(d).unwrap();
            idx8k
                .insert_intern(&mut view8k, u, *pos, &mut InPlaceMergeState::default())
                .unwrap();
            let item = make_item(0, *pos, *pos, 20);
            idx8k.upsert_item(&mut view8k, u, item).unwrap();
        }
        let bytes8k = idx8k.allocated_bytes();
        assert!(bytes8k <= 602_112, "8192-user index {bytes8k} > 602112");
    }

    fn check_entry(idx: &PackedIndex, view: &mut SourceView<'_>, k: &str, v: &str) {
        assert!(idx.contains_intern(view, k).unwrap());
        let alias = idx.lookup_alias(view, &format!("u:{k}")).unwrap().unwrap();
        assert_eq!(alias.resolve_value(view, 4_096).unwrap(), format!("m:{v}"));
        let found = idx
            .lookup_item(
                view,
                ItemLookupKey {
                    role: 1,
                    anchor_prefix: 1,
                    anchor: k,
                    slot: 0,
                },
            )
            .unwrap();
        assert!(found.is_some());
    }
    #[test]
    fn packed_layout_hint_collisions_page_straddle_and_alias_merge() {
        let mut src = Vec::new();
        let shared_prefix = "same-prefix-collision-0123456789";
        let mut entries = Vec::new();
        for i in 0..120_usize {
            let k = format!("{shared_prefix}-suffix-{i:04}");
            let v = format!("val-{i:04}");
            let kpos = append_json_string(&mut src, &k);
            let vpos = append_json_string(&mut src, &v);
            entries.push((k, v, kpos, vpos));
        }
        let mut idx = PackedIndex::default();
        let mut tb = TurnBudget::fresh();
        let mut m = HistoryMetrics::default();
        let mut view = SourceView::slice(&src, &mut tb, &mut m);
        for (k, v, kpos, vpos) in &entries {
            assert!(
                idx.insert_intern(&mut view, k, *kpos, &mut InPlaceMergeState::default())
                    .unwrap()
            );
            assert!(
                !idx.insert_intern(&mut view, k, *kpos, &mut InPlaceMergeState::default())
                    .unwrap()
            );
            assert!(
                idx.insert_alias(
                    &mut view,
                    (&format!("u:{k}"), &format!("m:{v}")),
                    (*kpos, *vpos),
                    &mut InPlaceMergeState::default()
                )
                .unwrap()
            );
            let item = make_item(0, *kpos, *vpos, 10);
            idx.upsert_item(&mut view, k, item).unwrap();
        }
        assert_eq!(idx.items.len(), 120);
        for (k, v, _, _) in &entries {
            check_entry(&idx, &mut view, k, v);
        }

        assert!(
            !idx.contains_intern(&mut view, &format!("{shared_prefix}-missing"))
                .unwrap()
        );
    }

    fn fill_alias_pool(src: &mut Vec<u8>, pool: &mut Vec<Arc<str>>, pool_pos: &mut Vec<u32>) {
        for i in 0..2_200_usize {
            let kb = format!("{i:04}-{}", "z".repeat(4_089));
            let vb = format!("{i:04}-{}", "w".repeat(4_089));
            let kpos = append_json_string(src, &kb);
            let vpos = append_json_string(src, &vb);
            pool.push(Arc::from(kb));
            pool_pos.push(kpos);
            pool.push(Arc::from(vb));
            pool_pos.push(vpos);
        }
    }
    use super::super::conversation_history_index::PackedAliasEntry;
    fn alias_chunk(start: usize, end: usize) -> Vec<PackedAliasEntry> {
        (start..end)
            .map(|i| PackedAliasEntry {
                key_prefix: String::from("u"),
                key_handle: i32::try_from(i.saturating_mul(2)).unwrap(),
                val_prefix: String::from("m"),
                val_handle: i32::try_from(i.saturating_mul(2).saturating_add(1)).unwrap(),
            })
            .collect()
    }
    #[test]
    fn packed_layout_metadata_limit_refuses_overflow_above_16mib() {
        use super::super::conversation_history_batch::PinnedPool;
        use super::super::conversation_history_index::PackedDeltaApply;

        let mut idx = HistoryIndex::default();
        let mut src = Vec::new();
        let mut pool: Vec<Arc<str>> = Vec::new();
        let mut pool_pos: Vec<u32> = Vec::new();
        let pinned = PinnedPool::default();
        fill_alias_pool(&mut src, &mut pool, &mut pool_pos);
        let mut tb = TurnBudget::fresh();
        let mut m = HistoryMetrics::default();
        let mut view = SourceView::slice(&src, &mut tb, &mut m);
        let mut ok_count = 0_usize;
        let mut overflowed = false;
        let mut start = 0_usize;
        while start < 2_200 {
            let end = start.saturating_add(64).min(2_200);
            let chunk = alias_chunk(start, end);
            let count = chunk.len();
            let res = idx.apply_packed_validated(
                &mut view,
                (1, 0),
                (&pool, &pool_pos, &pinned),
                (
                    &PackedDeltaApply {
                        seen_delta: Vec::new(),
                        alias_delta: chunk,
                        compact: Vec::new(),
                        body_ranges: BTreeMap::new(),
                    },
                    &mut CommitCursor::default(),
                ),
            );
            match res {
                Ok(()) => ok_count = ok_count.saturating_add(count),
                Err(SourceErr::Invalid) => {
                    overflowed = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
            start = end;
        }
        assert!(
            ok_count >= 2_000,
            "admitted only {ok_count} 4KiB alias pairs"
        );
        assert!(overflowed, "metadata over 16 MiB must be refused");
        assert_ne!(pool_pos[0], EMPTY_SOURCE_POS);
        assert_eq!(ok_count, 2_048);
    }

    type AliasFixture = (HistoryIndex, Vec<String>, Vec<u8>);
    fn alias_fixture() -> AliasFixture {
        use super::super::conversation_source_view::SOURCE_PAGE_BYTES;
        let mut src = Vec::new();
        let mut keys = Vec::new();
        let mut index = HistoryIndex::default();
        let mut metrics = HistoryMetrics::default();
        for n in 0..16_usize {
            src.resize(n.checked_mul(SOURCE_PAGE_BYTES).unwrap(), b' ');
            let key = format!("k-{n}");
            let value = format!("v-{n}-{}", "x".repeat(512));
            let pos = (
                append_json_string(&mut src, &key),
                append_json_string(&mut src, &value),
            );
            let mut tb = TurnBudget::fresh();
            let mut view = SourceView::slice(&src, &mut tb, &mut metrics);
            let tagged = format!("u:{key}");
            assert!(
                index
                    .packed
                    .insert_alias(
                        &mut view,
                        (&tagged, &format!("m:{value}")),
                        pos,
                        &mut InPlaceMergeState::default()
                    )
                    .unwrap()
            );
            keys.push(tagged);
        }
        (index, keys, src)
    }
    #[test]
    fn cold_alias_handles_resume_past_the_first_read_budget() {
        use super::super::attach_transcript::Transcript;
        use super::super::conversation_history_batch::{
            AliasCursor, PinnedPool, build_alias_handles,
        };
        use super::super::conversation_source_view::SourceCache;
        use std::fs;
        use telar_scratch::scratch;
        let root = scratch("alias-resume").unwrap();
        let file = root.join("keys.jsonl");
        let (index, keys, src) = alias_fixture();
        let mut metrics = HistoryMetrics::default();
        fs::write(&file, src).unwrap();
        let at = Transcript::locate(root.to_str().unwrap(), file.to_str().unwrap()).unwrap();
        let stamp = at.stamp().unwrap();
        let mut pinned = PinnedPool::default();
        let mut cache = SourceCache::new(4);
        let mut cursor = AliasCursor::default();
        for turn in 0..8 {
            let mut tb = TurnBudget::fresh();
            let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut metrics);
            match build_alias_handles(&index, &mut view, &keys, &mut pinned, &mut cursor) {
                Ok((handles, links)) => {
                    assert!(turn > 0);
                    assert_eq!(links.len(), 0);
                    assert_eq!(handles.len(), keys.len());
                    assert!(handles.iter().enumerate().all(|(n, h)| h[0] == n));
                    return;
                }
                Err(SourceErr::Budget) => {}
                Err(SourceErr::StampChanged(_) | SourceErr::Invalid) => panic!("invalid source"),
            }
        }
        panic!(
            "no progress after eight turns with {} handles and {} bytes read",
            pinned.len(),
            metrics.read_bytes
        );
    }
    #[test]
    fn dense_probes_share_a_page_only_when_the_turn_can_afford_it() {
        use super::super::attach_transcript::Transcript;
        use super::super::conversation_source_view::{SOURCE_PAGE_BYTES, SourceCache};
        use std::fs;
        use telar_scratch::scratch;
        let root = scratch("dense-source").unwrap();
        let file = root.join("source.jsonl");
        let mut data = vec![b'x'; SOURCE_PAGE_BYTES];
        data[512] = b'y';
        data[800] = b'z';
        fs::write(&file, data).unwrap();
        let at = Transcript::locate(root.to_str().unwrap(), file.to_str().unwrap()).unwrap();
        let stamp = at.stamp().unwrap();
        for cap in [1_024, SOURCE_PAGE_BYTES + 512] {
            let mut cache = SourceCache::new(1);
            let mut metrics = HistoryMetrics::default();
            let mut tb = TurnBudget::with_caps(cap, 0, 0);
            let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut metrics);
            assert_eq!(view.read_byte(128), Ok(b'x'));
            assert_eq!(view.read_byte(0), Ok(b'x'));
            assert_eq!(view.metrics.read_bytes, 512);
            assert_eq!(view.read_byte(512), Ok(b'y'));
            assert_eq!(view.read_byte(800), Ok(b'z'));
            assert_eq!(view.metrics.read_bytes, cap);
            assert_eq!(view.budget.read_rem(), 0);
            let last = view.read_byte(8_192);
            if cap < SOURCE_PAGE_BYTES {
                assert_eq!(last, Err(SourceErr::Budget));
            } else {
                assert_eq!(last, Ok(b'x'));
            }
        }
        let mut cache = SourceCache::new(1);
        let mut metrics = HistoryMetrics::default();
        let mut tb = TurnBudget::fresh();
        let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut metrics);
        for offset in [0, 256, 8_192, 8_448] {
            assert_eq!(view.read_byte(offset), Ok(b'x'));
        }
        assert_eq!(view.metrics.read_bytes, 1_024);
        fs::write(&file, vec![b'x'; SOURCE_PAGE_BYTES + 1]).unwrap();
        assert_eq!(
            view.read_byte(8_704),
            Err(SourceErr::StampChanged(at.stamp().unwrap()))
        );
        assert_eq!(view.metrics.read_bytes, 1_024 + SOURCE_PAGE_BYTES);
    }

    #[test]
    fn cold_escape_resumes_on_every_read_boundary() {
        use super::super::attach_transcript::Transcript;
        use super::super::conversation_source_view::{
            JsonTokenCursor, SOURCE_PAGE_BYTES, SourceCache,
        };
        use std::{fs, iter};
        use telar_scratch::scratch;
        let root = scratch("escape-resume").unwrap();
        let file = root.join("tokens.jsonl");
        for (escaped, expected) in [(r"\n", "\n"), (r"\u0061", "a"), (r"\ud834\udd1e", "𝄞")] {
            for split in 1..escaped.len() {
                let start = SOURCE_PAGE_BYTES
                    .checked_sub(split)
                    .unwrap()
                    .checked_sub(1)
                    .unwrap();
                fs::write(&file, format!("{}\"{escaped}!\"\n", " ".repeat(start))).unwrap();
                let at =
                    Transcript::locate(root.to_str().unwrap(), file.to_str().unwrap()).unwrap();
                let stamp = at.stamp().unwrap();
                let mut metrics = HistoryMetrics::default();
                let mut cache = SourceCache::new(1);
                let mut tb = TurnBudget::with_caps(SOURCE_PAGE_BYTES, 0, 0);
                let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut metrics);
                let _ = view.read_chunk(0).unwrap();
                let mut token =
                    JsonTokenCursor::open(&mut view, u32::try_from(start).unwrap()).unwrap();
                assert!(matches!(token.next_byte(&mut view), Err(SourceErr::Budget)));
                let mut tb = TurnBudget::fresh();
                let mut view = SourceView::file(&at, stamp, &mut cache, &mut tb, &mut metrics);
                let out: Vec<_> = iter::from_fn(|| token.next_byte(&mut view).unwrap()).collect();
                assert_eq!(
                    out,
                    format!("{expected}!").as_bytes(),
                    "{escaped} at {split}"
                );
            }
        }
    }
}
