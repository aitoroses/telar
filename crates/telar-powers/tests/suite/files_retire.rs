#[cfg(test)]
mod tests {
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::{FilesPower, Reclaimed, RetireError, RetireScope, RetireTarget};
    use telar_scratch::{Scratch, scratch};

    const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# a cache\n";
    const TAG_BYTES: u64 = 54;

    struct Fixture {
        output: Scratch,
        state: Scratch,
        outside: Scratch,
    }

    fn power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn target(relative: &str, operation: &str) -> RetireTarget {
        RetireTarget {
            instance: "inst".to_owned(),
            key: "cache:cargo".to_owned(),
            relative: relative.to_owned(),
            operation: operation.to_owned(),
        }
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            Self {
                output: scratch(&format!("{name}-out")).unwrap(),
                state: scratch(&format!("{name}-state")).unwrap(),
                outside: scratch(&format!("{name}-outside")).unwrap(),
            }
        }

        fn scope(&self, relative: &str) -> RetireScope {
            self.scope_for(target(relative, "op1"))
        }

        fn scope_for(&self, target: RetireTarget) -> RetireScope {
            RetireScope::new(&power(&self.output), &power(&self.state), target).unwrap()
        }

        fn cache(&self, relative: &str) -> PathBuf {
            let dir = self.output.join(relative);
            fs::create_dir_all(dir.join("deps/inner")).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), TAG).unwrap();
            fs::write(dir.join("a.bin"), vec![1_u8; 100]).unwrap();
            fs::write(dir.join("deps/b.bin"), vec![2_u8; 30]).unwrap();
            fs::write(dir.join("deps/inner/c.bin"), vec![3_u8; 7]).unwrap();
            fs::hard_link(dir.join("a.bin"), dir.join("deps/a-alias.bin")).unwrap();
            dir
        }

        fn slot(&self) -> PathBuf {
            self.output.join(".telar-retire-op1")
        }

        fn receipts(&self) -> Vec<String> {
            names(&self.state.join("retire"))
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    const CACHE_BYTES: u64 = 100 + 30 + 7 + 100 + TAG_BYTES;

    fn sentinel(fixture: &Fixture) -> PathBuf {
        let path = fixture.outside.join("sentinel.txt");
        fs::write(&path, "keep").unwrap();
        path
    }

    fn is_rejected(err: &RetireError) -> bool {
        matches!(err, RetireError::Rejected(_))
    }

    fn is_conflict(err: &RetireError) -> bool {
        matches!(err, RetireError::Conflict(_))
    }

    #[test]
    fn retire_happy_detach_then_drain_counts_logical_bytes_and_clears_receipt_last() {
        let fx = Fixture::new("retire-happy");
        let cache = fx.cache("target/cache");
        fs::create_dir_all(fx.output.join("target/cache-2")).unwrap();
        fs::write(fx.output.join("target/cache-2/keep.txt"), "sibling").unwrap();
        let retired = fx.scope("target/cache").select().unwrap().detach().unwrap();
        assert!(!cache.exists());
        assert!(fx.slot().join("tree/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent", "op1.lock"]);
        assert_eq!(
            retired.drain(),
            Reclaimed::Complete {
                removed_bytes: CACHE_BYTES
            }
        );
        assert!(!fx.slot().exists());
        assert_eq!(fx.receipts(), Vec::<String>::new());
        assert_eq!(
            fs::read_to_string(fx.output.join("target/cache-2/keep.txt")).unwrap(),
            "sibling"
        );
        assert_eq!(fx.scope("target/cache").recover(), Ok(Reclaimed::Absent));
    }

    #[test]
    fn retire_detach_frees_the_name_for_immediate_recreation_that_drain_never_touches() {
        let fx = Fixture::new("retire-recreate");
        let cache = fx.cache("cache");
        let retired = fx.scope("cache").select().unwrap().detach().unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("fresh.txt"), "new build").unwrap();
        assert_eq!(
            retired.drain(),
            Reclaimed::Complete {
                removed_bytes: CACHE_BYTES
            }
        );
        assert_eq!(
            fs::read_to_string(cache.join("fresh.txt")).unwrap(),
            "new build"
        );
    }

    #[test]
    fn retire_swap_of_the_leaf_after_selection_preserves_both_trees() {
        let fx = Fixture::new("retire-swap-leaf");
        let cache = fx.cache("cache");
        let selection = fx.scope("cache").select().unwrap();
        fs::rename(&cache, fx.output.join("moved-away")).unwrap();
        fx.cache("cache");
        fs::write(cache.join("replacement.txt"), "mine").unwrap();
        assert!(is_conflict(&selection.detach().unwrap_err()));
        assert!(fx.output.join("moved-away/a.bin").exists());
        assert!(cache.join("replacement.txt").exists());
        assert!(!fx.slot().exists());
        assert_eq!(fx.receipts(), Vec::<String>::new());
    }

    #[test]
    fn retire_swap_of_parent_root_or_link_after_selection_moves_nothing() {
        let fx = Fixture::new("retire-swap-parent");
        let cache = fx.cache("a/cache");
        let selection = fx.scope("a/cache").select().unwrap();
        fs::rename(fx.output.join("a"), fx.output.join("a-old")).unwrap();
        fx.cache("a/cache");
        assert!(is_conflict(&selection.detach().unwrap_err()));
        assert!(fx.output.join("a-old/cache/a.bin").exists() && cache.join("a.bin").exists());

        let keep = sentinel(&fx);
        let selection = fx.scope("a/cache").select().unwrap();
        fs::rename(&cache, fx.output.join("a/cache-old")).unwrap();
        symlink(&fx.outside, &cache).unwrap();
        assert!(is_conflict(&selection.detach().unwrap_err()));
        assert_eq!(fs::read_to_string(keep).unwrap(), "keep");

        let fx = Fixture::new("retire-swap-root");
        fx.cache("cache");
        let selection = fx.scope("cache").select().unwrap();
        let held = fx.output.with_extension("held");
        fs::rename(&*fx.output, &held).unwrap();
        fs::create_dir(&*fx.output).unwrap();
        fs::rename(held.join("cache"), fx.output.join("cache")).unwrap();
        assert!(is_conflict(&selection.detach().unwrap_err()));
        assert!(fx.output.join("cache/a.bin").exists());
        fs::remove_dir_all(held).unwrap();
    }

    #[test]
    fn retire_swap_of_the_retired_tree_before_restart_preserves_it_and_the_receipt() {
        let fx = Fixture::new("retire-swap-restart");
        fx.cache("cache");
        drop(fx.scope("cache").select().unwrap().detach().unwrap());
        fs::rename(fx.slot().join("tree"), fx.output.join("evidence")).unwrap();
        fx.cache("other");
        fs::rename(fx.output.join("other"), fx.slot().join("tree")).unwrap();
        let Ok(Reclaimed::Partial {
            removed_bytes: 0,
            error,
        }) = fx.scope("cache").recover()
        else {
            panic!("recovery must stop before removing a substituted tree");
        };
        assert!(is_conflict(&error));
        assert!(fx.slot().join("tree/a.bin").exists());
        assert!(fx.output.join("evidence/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent", "op1.lock"]);
    }

    #[test]
    fn retire_recover_after_a_drain_conflict_keeps_the_recorded_conflict_and_deletes_nothing() {
        let fx = Fixture::new("retire-recover-conflict");
        fx.cache("cache");
        let retired = fx.scope("cache").select().unwrap().detach().unwrap();
        fs::rename(fx.slot().join("tree"), fx.output.join("evidence")).unwrap();
        fx.cache("other");
        fs::write(fx.output.join("other/sentinel"), "keep").unwrap();
        fs::rename(fx.output.join("other"), fx.slot().join("tree")).unwrap();
        let Reclaimed::Partial {
            removed_bytes,
            error,
        } = retired.drain()
        else {
            panic!("drain must stop at the substituted tree");
        };
        assert!(removed_bytes == 0 && is_conflict(&error));
        assert!(is_conflict(&fx.scope("cache").recover().unwrap_err()));
        assert_eq!(
            fs::read_to_string(fx.slot().join("tree/sentinel")).unwrap(),
            "keep"
        );
        fs::rename(fx.slot().join("tree"), fx.output.join("other")).unwrap();
        fs::rename(fx.output.join("evidence"), fx.slot().join("tree")).unwrap();
        assert!(is_conflict(&fx.scope("cache").recover().unwrap_err()));
        assert!(fx.slot().join("tree/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent", "op1.lock"]);
    }

    #[test]
    fn retire_recover_without_an_intent_creates_and_removes_nothing() {
        let fx = Fixture::new("retire-recover-absent");
        let cache = fx.cache("cache");
        let deps = cache.join("deps");
        let state_in_cache = |op: &str| {
            RetireScope::new(&power(&fx.output), &power(&deps), target("cache", op)).unwrap()
        };
        assert_eq!(state_in_cache("op1").recover(), Ok(Reclaimed::Absent));
        assert!(!deps.join("retire").exists());
        fs::create_dir(deps.join("retire")).unwrap();
        fs::write(deps.join("retire/op1.lock"), "keep").unwrap();
        assert_eq!(state_in_cache("op1").recover(), Ok(Reclaimed::Absent));
        assert_eq!(
            fs::read_to_string(deps.join("retire/op1.lock")).unwrap(),
            "keep"
        );
        assert_eq!(fs::read_dir(deps.join("retire")).unwrap().count(), 1);
        assert!(cache.join("a.bin").exists());
    }

    #[test]
    fn retire_drain_after_the_output_grant_changed_removes_nothing() {
        let fx = Fixture::new("retire-drain-regrant");
        fx.cache("cache");
        let retired = fx.scope("cache").select().unwrap().detach().unwrap();
        let previous = fx.output.with_extension("previous");
        fs::rename(&*fx.output, &previous).unwrap();
        fs::create_dir(&*fx.output).unwrap();
        let Reclaimed::Partial {
            removed_bytes,
            error,
        } = retired.drain()
        else {
            panic!("drain must refuse a changed grant");
        };
        assert!(removed_bytes == 0 && matches!(error, RetireError::Deferred(_)));
        assert!(previous.join(".telar-retire-op1/tree/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent", "op1.lock"]);
        fs::remove_dir_all(previous).unwrap();
    }

    #[test]
    fn retire_rejects_missing_forged_linked_and_shared_tags() {
        let fx = Fixture::new("retire-reject-tag");
        let cache = fx.cache("cache");
        let tag = cache.join("CACHEDIR.TAG");
        fs::remove_file(&tag).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::write(&tag, "Signature: not-the-standard-one").unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_file(&tag).unwrap();
        fs::write(fx.outside.join("tag"), TAG).unwrap();
        symlink(fx.outside.join("tag"), &tag).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_file(&tag).unwrap();
        fs::hard_link(fx.outside.join("tag"), &tag).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        assert!(cache.join("a.bin").exists());
    }

    #[test]
    fn retire_rejects_links_specials_and_mixed_trees_without_touching_them() {
        let fx = Fixture::new("retire-reject-mixed");
        let keep = sentinel(&fx);
        let cache = fx.cache("cache");
        symlink(&keep, cache.join("deps/escape")).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_file(cache.join("deps/escape")).unwrap();
        symlink(&fx.outside, cache.join("deps/escape-dir")).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_file(cache.join("deps/escape-dir")).unwrap();
        mknodat(
            CWD,
            cache.join("deps/pipe"),
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_file(cache.join("deps/pipe")).unwrap();
        fs::create_dir(cache.join(".git")).unwrap();
        assert!(is_rejected(&fx.scope("cache").select().unwrap_err()));
        fs::remove_dir(cache.join(".git")).unwrap();
        fs::hard_link(&keep, cache.join("deps/alias")).unwrap();
        assert!(matches!(
            fx.scope("cache").select().unwrap_err(),
            RetireError::Deferred(_)
        ));
        assert!(cache.join("deps/alias").exists() && keep.exists());
        fs::remove_file(cache.join("deps/alias")).unwrap();
        assert!(fx.scope("cache").select().is_ok());
    }

    #[test]
    fn retire_rejects_a_link_on_the_path_and_overlap_with_the_state() {
        let fx = Fixture::new("retire-reject-link-path");
        fx.cache("real/cache");
        symlink(fx.output.join("real"), fx.output.join("via")).unwrap();
        assert!(is_rejected(&fx.scope("via/cache").select().unwrap_err()));
        let inside = fx.output.join("real/cache/deps");
        let state = power(&inside);
        let scope = RetireScope::new(&power(&fx.output), &state, target("real/cache", "op1"));
        assert!(is_rejected(&scope.unwrap().select().unwrap_err()));
        assert!(fx.output.join("real/cache/a.bin").exists());
        assert!(!inside.join("retire").exists());
    }

    #[test]
    fn retire_detach_rejects_a_subtree_made_ineligible_after_selection() {
        let fx = Fixture::new("retire-reject-late");
        let keep = sentinel(&fx);
        let cache = fx.cache("cache");
        let selection = fx.scope("cache").select().unwrap();
        symlink(&keep, cache.join("deps/late-link")).unwrap();
        assert!(is_rejected(&selection.detach().unwrap_err()));
        assert!(cache.join("a.bin").exists() && cache.join("deps/late-link").exists());
        assert!(!fx.slot().exists());
        assert_eq!(fx.receipts(), Vec::<String>::new());
    }

    #[test]
    fn retire_swap_of_the_state_directory_after_selection_moves_nothing() {
        let fx = Fixture::new("retire-swap-state");
        let cache = fx.cache("cache");
        let selection = fx.scope("cache").select().unwrap();
        fs::rename(fx.state.join("retire"), fx.state.join("previous")).unwrap();
        fs::create_dir(fx.state.join("retire")).unwrap();
        assert!(is_conflict(&selection.detach().unwrap_err()));
        assert!(cache.join("a.bin").exists() && !fx.slot().exists());
        assert_eq!(fs::read_dir(fx.state.join("previous")).unwrap().count(), 0);
    }

    #[test]
    fn retire_recover_with_an_intent_copied_to_another_state_deletes_nothing() {
        let fx = Fixture::new("retire-recover-copied");
        fx.cache("cache");
        drop(fx.scope("cache").select().unwrap().detach().unwrap());
        let other = scratch("retire-recover-copied-state").unwrap();
        fs::create_dir(other.join("retire")).unwrap();
        let intent = fx.state.join("retire/op1.intent");
        fs::copy(&intent, other.join("retire/op1.intent")).unwrap();
        let copied = RetireScope::new(&power(&fx.output), &power(&other), target("cache", "op1"));
        let copied = copied.unwrap();
        let entries = || names(&other.join("retire"));
        let deferred = copied.recover().unwrap_err();
        assert!(matches!(deferred, RetireError::Deferred(_)), "{deferred:?}");
        assert_eq!(entries(), ["op1.intent"]);
        fs::copy(
            fx.state.join("retire/op1.lock"),
            other.join("retire/op1.lock"),
        )
        .unwrap();
        assert!(is_conflict(&copied.recover().unwrap_err()));
        assert_eq!(entries(), ["op1.intent", "op1.lock"]);
        assert!(fx.slot().join("tree/a.bin").exists() && intent.exists());
        let pending = fx.scope("cache").recover();
        let removed_bytes = CACHE_BYTES;
        assert_eq!(pending, Ok(Reclaimed::Complete { removed_bytes }));
    }

    #[test]
    fn retire_rejects_scopes_that_are_not_canonical_or_bounded() {
        let fx = Fixture::new("retire-reject-scope");
        let long = "k".repeat(257);
        let bad = [
            target("", "op1"),
            target("/abs", "op1"),
            target("a//b", "op1"),
            target("a/./b", "op1"),
            target("a/../b", "op1"),
            target("a/", "op1"),
            target(".telar-retire-x", "op1"),
            target("a", "op/1"),
            target("a", ""),
            RetireTarget {
                key: long,
                ..target("a", "op1")
            },
        ];
        for target in bad {
            let built = RetireScope::new(&power(&fx.output), &power(&fx.state), target);
            assert!(matches!(built.unwrap_err(), RetireError::Invalid(_)));
        }
    }

    #[test]
    fn retire_recover_after_restart_finishes_with_reopened_grants_and_duplicate_is_zero() {
        let fx = Fixture::new("retire-recover-restart");
        fx.cache("cache");
        drop(fx.scope("cache").select().unwrap().detach().unwrap());
        assert_eq!(
            fx.scope("cache").recover(),
            Ok(Reclaimed::Complete {
                removed_bytes: CACHE_BYTES
            })
        );
        assert_eq!(fx.scope("cache").recover(), Ok(Reclaimed::Absent));
        assert!(!fx.slot().exists() && fx.receipts().is_empty());
    }

    #[test]
    fn retire_recover_with_wrong_scope_revoked_grant_or_corrupt_receipt_deletes_nothing() {
        let fx = Fixture::new("retire-recover-wrong");
        fx.cache("cache");
        drop(fx.scope("cache").select().unwrap().detach().unwrap());
        let wrong_key = RetireTarget {
            key: "cache:other".to_owned(),
            ..target("cache", "op1")
        };
        let wrong_instance = RetireTarget {
            instance: "other".to_owned(),
            ..target("cache", "op1")
        };
        assert!(is_conflict(&fx.scope_for(wrong_key).recover().unwrap_err()));
        assert!(is_conflict(
            &fx.scope_for(wrong_instance).recover().unwrap_err()
        ));
        assert_eq!(
            fx.scope_for(target("cache", "op2")).recover(),
            Ok(Reclaimed::Absent)
        );
        let elsewhere = scratch("retire-recover-revoked").unwrap();
        let revoked = RetireScope::new(
            &power(&elsewhere),
            &power(&fx.state),
            target("cache", "op1"),
        );
        assert!(matches!(
            revoked.unwrap().recover().unwrap_err(),
            RetireError::Deferred(_)
        ));
        let receipt = fx.state.join("retire/op1.intent");
        let good = fs::read(&receipt).unwrap();
        for corrupt in [
            &good[..good.len() - 1],
            &[good.as_slice(), b"x"].concat()[..],
        ] {
            fs::write(&receipt, corrupt).unwrap();
            assert!(is_conflict(&fx.scope("cache").recover().unwrap_err()));
        }
        assert!(fx.slot().join("tree/a.bin").exists());
        fs::write(&receipt, good).unwrap();
        assert_eq!(
            fx.scope("cache").recover(),
            Ok(Reclaimed::Complete {
                removed_bytes: CACHE_BYTES
            })
        );
    }

    #[test]
    fn retire_recover_defers_while_another_handle_holds_the_intent() {
        let fx = Fixture::new("retire-recover-busy");
        fx.cache("cache");
        let retired = fx.scope("cache").select().unwrap().detach().unwrap();
        assert!(matches!(
            fx.scope("cache").recover().unwrap_err(),
            RetireError::Deferred(_)
        ));
        assert!(matches!(retired.drain(), Reclaimed::Complete { .. }));
    }

    #[test]
    fn retire_interrupted_drain_keeps_the_receipt_and_retry_counts_only_remaining_unlinks() {
        let fx = Fixture::new("retire-interrupt-drain");
        let cache = fx.cache("cache");
        fs::create_dir(cache.join("zz-locked")).unwrap();
        fs::write(cache.join("zz-locked/d.bin"), vec![4_u8; 11]).unwrap();
        let retired = fx.scope("cache").select().unwrap().detach().unwrap();
        let locked = fx.slot().join("tree/zz-locked");
        fs::set_permissions(&locked, Permissions::from_mode(0o500)).unwrap();
        let Reclaimed::Partial {
            removed_bytes,
            error,
        } = retired.drain()
        else {
            panic!("drain must stop at the locked directory");
        };
        assert!(matches!(error, RetireError::Io(_)));
        assert_eq!(removed_bytes, CACHE_BYTES - TAG_BYTES);
        assert!(fx.slot().join("tree/CACHEDIR.TAG").exists());
        assert_eq!(fx.receipts(), ["op1.intent", "op1.lock"]);
        fs::set_permissions(&locked, Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            fx.scope("cache").recover(),
            Ok(Reclaimed::Complete {
                removed_bytes: 11 + TAG_BYTES
            })
        );
        assert_eq!(fx.scope("cache").recover(), Ok(Reclaimed::Absent));
    }

    #[test]
    fn retire_detach_defers_on_a_failed_move_or_existing_slot_and_leaves_the_source() {
        let fx = Fixture::new("retire-detach-defer");
        let cache = fx.cache("parent/cache");
        let parent = fx.output.join("parent");
        fs::set_permissions(&parent, Permissions::from_mode(0o500)).unwrap();
        let failed = fx.scope("parent/cache").select().unwrap().detach();
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(failed.unwrap_err(), RetireError::Deferred(_)));
        assert!(cache.join("a.bin").exists());
        assert!(!fx.slot().exists() && fx.receipts().is_empty());
        fs::create_dir(fx.slot()).unwrap();
        let occupied = fx.scope("parent/cache").select().unwrap().detach();
        assert!(matches!(occupied.unwrap_err(), RetireError::Deferred(_)));
        assert!(cache.join("a.bin").exists());
    }
}
