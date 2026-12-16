#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding;
    use super::super::super::conversation_budget::TurnBudget;
    use super::super::super::conversation_endpoint::{Paged, SnapshotSource};
    use super::super::super::conversation_history::NativeHistory;
    use super::super::super::conversation_history_index::FORCE_COMMIT_YIELD;
    use super::super::super::conversation_history_index::json_u64;
    use super::super::super::conversation_history_test::tests::user_line;
    use super::super::super::conversation_lifecycle::StreamOwner;
    use super::super::rows::append_str;
    use super::super::tests::{binding_for, drain_open_page, scale_rows};
    use serde_json::Value;
    use std::fs;
    use telar_scratch::scratch;

    #[test]
    fn append_during_open_commit() {
        let root = scratch("open-commit").unwrap();
        let (routes, cwd, path, _) = scale_rows(&root, 3);
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for("s-000001", "gen-1");
        let owner = StreamOwner(1);
        FORCE_COMMIT_YIELD.set(Some(1));
        for _ in 0..64 {
            assert!(matches!(
                hist.page(&b, owner, ("open", None), &mut TurnBudget::fresh()),
                Paged::Pending
            ));
            if FORCE_COMMIT_YIELD.get().is_none() {
                break;
            }
        }
        assert!(FORCE_COMMIT_YIELD.get().is_none());
        append_str(
            &path,
            &format!("{}\n", user_line("s1", &cwd, "after", "later")),
        );
        let page = drain_open_page(&mut hist, &b, owner, "open", None);
        let items = page.decoded_items();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["text"], "msg-0");
        assert_eq!(items[2]["text"], "msg-2");
        hist.inject_dirty_for_test(&b);
        let mut updates = Vec::new();
        for _ in 0..24 {
            updates.extend(hist.changes(&b, owner, &mut TurnBudget::fresh()).unwrap());
        }
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].1.to_value_for_test()["text"], "later");
        assert_eq!(
            updates[0].0["offset"],
            json_u64(&page.cursor["offset"])
                .unwrap()
                .checked_add(1)
                .unwrap()
        );
    }

    #[test]
    fn live_and_reconnect_hide_partial_commits() {
        for reconnect in [false, true] {
            for rewrite in [false, true] {
                check_partial_commit((reconnect, rewrite));
            }
        }
    }

    fn check_partial_commit((reconnect, rewrite): (bool, bool)) {
        let root = scratch("suffix-commit").unwrap();
        let (routes, cwd, path, _) = scale_rows(&root, 3);
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for("s-000001", "gen-1");
        let seed = drain_open_page(&mut hist, &b, StreamOwner(1), "seed", None);
        let offset = json_u64(&seed.cursor["offset"]).unwrap();
        let owner = if reconnect {
            hist.release(&b, StreamOwner(1));
            StreamOwner(2)
        } else {
            StreamOwner(1)
        };
        let row = |id: &str, text: &str| format!("{}\n", user_line("s1", &cwd, id, text));
        let delta = format!("{}{}", row("u-3", "first"), row("u-4", "other"));
        append_str(&path, &delta);
        interrupt_suffix(&mut hist, &b, owner, reconnect.then_some(&seed.cursor));
        if rewrite {
            let data = fs::read_to_string(&path).unwrap().replace("first", "fresh");
            fs::write(&path, data).unwrap();
        }
        append_str(&path, &row("u-5", "later"));
        let mut delivered = Vec::new();
        if reconnect {
            let page = drain_open_page(&mut hist, &b, owner, "again", Some(&seed.cursor));
            assert_eq!(page.cursor["epoch"], seed.cursor["epoch"]);
            delivered.extend(page.decoded_items());
            assert_eq!(delivered.len(), 2);
            assert_eq!(page.cursor["offset"], offset.checked_add(2).unwrap());
        }
        hist.inject_dirty_for_test(&b);
        for _ in 0..32 {
            for (c, item) in hist.changes(&b, owner, &mut TurnBudget::fresh()).unwrap() {
                delivered.push(item.to_value_for_test());
                assert_eq!(
                    c["offset"],
                    offset
                        .checked_add(u64::try_from(delivered.len()).unwrap())
                        .unwrap()
                );
            }
        }
        let texts: Vec<_> = delivered
            .iter()
            .map(|v| v["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            texts,
            [if rewrite { "fresh" } else { "first" }, "other", "later"]
        );
    }

    fn interrupt_suffix(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        from: Option<&Value>,
    ) {
        if from.is_none() {
            hist.inject_dirty_for_test(b);
        }
        FORCE_COMMIT_YIELD.set(Some(4));
        for _ in 0..64 {
            if let Some(cursor) = from {
                assert!(matches!(
                    hist.page(b, owner, ("again", Some(cursor)), &mut TurnBudget::fresh()),
                    Paged::Pending
                ));
            } else {
                assert!(
                    hist.changes(b, owner, &mut TurnBudget::fresh())
                        .unwrap()
                        .is_empty()
                );
            }
            if FORCE_COMMIT_YIELD.get().is_none() {
                return;
            }
        }
        panic!("did not interrupt suffix application");
    }
}
