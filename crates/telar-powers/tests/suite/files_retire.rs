#[cfg(test)]
mod tests {
    use std::env;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::slice;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::{
        FilesPower, Reclaimed, RetireError, RetireScope, RetireSelection, RetireTarget,
    };
    use telar_powers::process::ProcessPower;
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";
    const TAG_BYTES: u64 = 43 + 200;
    const CACHE_BYTES: u64 = TAG_BYTES + 100 + 100 + 30 + 7;

    type Snapshot = Vec<(PathBuf, u64, u32, u64, Vec<u8>)>;
    type Change<'a> = (&'a dyn Fn(), &'a dyn Fn());
    type Special = (&'static str, fn(&Path));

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

    fn target(relative: &str) -> RetireTarget {
        RetireTarget {
            instance: "inst".to_owned(),
            key: "disposable-cache/1:7:builder:5:share:10:ended-seat:13:target/{seat}".to_owned(),
            relative: relative.to_owned(),
            operation: "op1".to_owned(),
        }
    }

    fn tag_text() -> String {
        format!("{SIGNATURE}\n# {}\n", "c".repeat(196))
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
            RetireScope::new(&power(&self.output), &power(&self.state), target(relative)).unwrap()
        }

        fn select(&self, relative: &str) -> Result<RetireSelection, RetireError> {
            self.scope(relative).select()
        }

        fn cache(&self, relative: &str) -> PathBuf {
            let dir = self.output.join(relative);
            fs::create_dir_all(dir.join("deps/inner")).unwrap();
            fs::create_dir_all(dir.join("empty")).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), tag_text()).unwrap();
            fs::write(dir.join("a.bin"), vec![1_u8; 100]).unwrap();
            fs::write(dir.join("deps/b.bin"), vec![2_u8; 30]).unwrap();
            fs::write(dir.join("deps/inner/c.bin"), vec![3_u8; 7]).unwrap();
            fs::write(dir.join("deps/inner/zero.bin"), b"").unwrap();
            fs::hard_link(dir.join("a.bin"), dir.join("deps/a-alias.bin")).unwrap();
            fs::write(self.outside.join("sentinel.txt"), "keep").unwrap();
            dir
        }

        fn slot(&self) -> PathBuf {
            self.output.join(".telar-retire-op1")
        }

        fn receipts(&self) -> Vec<String> {
            let Ok(entries) = fs::read_dir(self.state.join("retire")) else {
                return Vec::new();
            };
            let mut names: Vec<String> = entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn scope_for(&self, target: RetireTarget) -> RetireScope {
            RetireScope::new(&power(&self.output), &power(&self.state), target).unwrap()
        }

        fn snapshot(&self) -> Snapshot {
            [&self.output, &self.state, &self.outside]
                .into_iter()
                .flat_map(|root| snapshot(root))
                .collect()
        }
    }

    fn snapshot(path: &Path) -> Snapshot {
        let meta = fs::symlink_metadata(path).unwrap();
        let bytes = if meta.file_type().is_symlink() {
            fs::read_link(path)
                .unwrap()
                .into_os_string()
                .into_encoded_bytes()
        } else if meta.is_file() && meta.mode() & 0o400 != 0 {
            fs::read(path).unwrap()
        } else {
            Vec::new()
        };
        let mut rows = vec![(
            path.to_owned(),
            meta.ino(),
            meta.mode(),
            meta.nlink(),
            bytes,
        )];
        if let Some(Ok(entries)) = meta.is_dir().then(|| fs::read_dir(path)) {
            let mut children: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
            children.sort();
            rows.extend(children.iter().flat_map(|child| snapshot(child)));
        }
        rows
    }

    fn mkfifo(path: &Path) {
        let args = vec![path.to_str().unwrap().to_owned()];
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new("mkfifo", args.clone()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let made = ProcessPower::from_grant(grant)
            .unwrap()
            .spawn_stdio("mkfifo", &args)
            .unwrap();
        assert_eq!(made.close_stdin_and_wait().unwrap().exit_code(), 0);
    }

    fn socket(path: &Path) {
        let short = socket_dir("retire").unwrap();
        symlink(path.parent().unwrap(), short.join("d")).unwrap();
        let name = path.file_name().unwrap();
        drop(UnixListener::bind(short.join("d").join(name)).unwrap());
    }

    fn is_invalid(result: &Result<RetireScope, RetireError>) -> bool {
        matches!(result, Err(RetireError::Invalid(_)))
    }

    fn assert_refused_unchanged(fx: &Fixture, relative: &str, expected: fn(&RetireError) -> bool) {
        let before = fx.snapshot();
        let err = fx.select(relative).unwrap_err();
        assert!(expected(&err), "{err:?}");
        assert_eq!(fx.snapshot(), before);
    }

    fn rejected(err: &RetireError) -> bool {
        matches!(err, RetireError::Rejected(_))
    }

    fn deferred(err: &RetireError) -> bool {
        matches!(err, RetireError::Deferred(_))
    }

    fn conflict(err: &RetireError) -> bool {
        matches!(err, RetireError::Conflict(_))
    }

    #[test]
    fn retire_select_counts_logical_bytes_like_dir_size_and_changes_nothing() {
        let fx = Fixture::new("retire-select");
        fx.cache("target/s-000001");
        fs::create_dir_all(fx.output.join("target/s-0000011")).unwrap();
        let before = fx.snapshot();
        let selection = fx.select("target/s-000001").unwrap();
        assert_eq!(selection.logical_bytes(), CACHE_BYTES);
        let measured = power(&fx.output).dir_size_bytes("target/s-000001").unwrap();
        assert_eq!(selection.logical_bytes(), measured);
        assert_eq!(selection.recheck(), Ok(()));
        assert_eq!(selection.recheck(), Ok(()));
        assert_eq!(fx.snapshot(), before);
        assert!(!fx.state.join("retire").exists());
        drop(selection);
        assert_eq!(fx.snapshot(), before);
    }

    #[test]
    fn retire_scope_refuses_noncanonical_unbounded_or_overlapping_targets() {
        let fx = Fixture::new("retire-scope");
        let (out, state) = (power(&fx.output), power(&fx.state));
        let long_key = format!("disposable-cache/1:4096:{}", "k".repeat(4072));
        let mut bad: Vec<RetireTarget> = [
            "",
            "/abs",
            "a//b",
            "a/./b",
            "a/../b",
            "a/",
            ".telar-retire-op1",
            "a/*",
            "a/{seat}",
            "~",
            ".hidden",
            "a b",
        ]
        .map(target)
        .to_vec();
        bad.extend([
            RetireTarget {
                operation: "op/1".to_owned(),
                ..target("a")
            },
            RetireTarget {
                operation: String::new(),
                ..target("a")
            },
            RetireTarget {
                instance: "in\nst".to_owned(),
                ..target("a")
            },
            RetireTarget {
                key: format!("{long_key}x"),
                ..target("a")
            },
            RetireTarget {
                relative: "c".repeat(256),
                ..target("a")
            },
        ]);
        for wrong in bad {
            assert!(
                is_invalid(&RetireScope::new(&out, &state, wrong.clone())),
                "{wrong:?}"
            );
        }
        let long = RetireTarget {
            key: long_key,
            ..target("a")
        };
        assert_eq!(long.key.len(), 4096);
        assert!(RetireScope::new(&out, &state, long).is_ok());
        let nested = power(&fx.output.join("cache/deps"));
        assert!(is_invalid(&RetireScope::new(
            &out,
            &nested,
            target("cache")
        )));
        assert!(is_invalid(&RetireScope::new(
            &out,
            &power(&fx.output.join("cache")),
            target("cache")
        )));
        assert!(is_invalid(&RetireScope::new(
            &state,
            &state,
            target("retire/x")
        )));
        let in_private = power(&fx.state.join("retire/out"));
        assert!(is_invalid(&RetireScope::new(
            &in_private,
            &state,
            target("x")
        )));
    }

    #[test]
    fn retire_select_accepts_output_below_state_and_prefix_siblings_of_the_private_state() {
        let fx = Fixture::new("retire-nested");
        let state = power(&fx.state);
        fs::create_dir(fx.state.join("retire")).unwrap();
        fs::set_permissions(fx.state.join("retire"), Permissions::from_mode(0o700)).unwrap();
        for relative in ["retire-old", "retired/cache"] {
            let dir = fx.state.join(relative);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), tag_text()).unwrap();
            let before = fx.snapshot();
            let scope = RetireScope::new(&state, &state, target(relative)).unwrap();
            assert_eq!(scope.select().unwrap().logical_bytes(), TAG_BYTES);
            assert_eq!(fx.snapshot(), before);
        }
    }

    fn refuse(
        fx: &Fixture,
        make: impl FnOnce(),
        undo: impl FnOnce(),
        expected: fn(&RetireError) -> bool,
    ) {
        make();
        assert_refused_unchanged(fx, "cache", expected);
        undo();
    }

    #[test]
    fn retire_select_refuses_a_cache_in_private_state_under_either_grant_spelling() {
        let fx = Fixture::new("retire-spelling");
        let private = fx.state.join("retire");
        for dir in [private.join("out/cache"), fx.state.join("retired/cache")] {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), tag_text()).unwrap();
        }
        fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
        let state = power(&fx.state);
        let absolute = RetireScope::new(&power(&private.join("out")), &state, target("cache"));
        assert!(is_invalid(&absolute));
        let before = fx.snapshot();
        let home = env::current_dir().unwrap();
        env::set_current_dir(&*fx.state).unwrap();
        let select =
            |out: &str| RetireScope::new(&power(Path::new(out)), &state, target("cache"))?.select();
        let (hidden, sibling) = (select("retire/out"), select("retired"));
        env::set_current_dir(home).unwrap();
        assert!(rejected(&hidden.unwrap_err()));
        assert_eq!(sibling.unwrap().logical_bytes(), TAG_BYTES);
        assert_eq!(fx.snapshot(), before);
    }

    #[test]
    fn retire_select_rejects_ineligible_trees_and_leaves_them_untouched() {
        let fx = Fixture::new("retire-reject");
        let cache = fx.cache("cache");
        let keep = fx.outside.join("sentinel.txt");
        let rm = |name: &str| fs::remove_file(cache.join(name)).unwrap();
        refuse(
            &fx,
            || symlink(&keep, cache.join("deps/l")).unwrap(),
            || rm("deps/l"),
            rejected,
        );
        refuse(
            &fx,
            || symlink(&*fx.outside, cache.join("deps/d")).unwrap(),
            || rm("deps/d"),
            rejected,
        );
        let special: [Special; 2] = [("deps/p", mkfifo), ("deps/s", socket)];
        for (name, make) in special {
            refuse(&fx, || make(&cache.join(name)), || rm(name), rejected);
        }
        refuse(
            &fx,
            || fs::write(cache.join("deps/.git"), "gitdir: x").unwrap(),
            || rm("deps/.git"),
            rejected,
        );
        let git = cache.join(".git");
        refuse(
            &fx,
            || fs::create_dir(&git).unwrap(),
            || fs::remove_dir(&git).unwrap(),
            rejected,
        );
        refuse(
            &fx,
            || fs::hard_link(&keep, cache.join("deps/h")).unwrap(),
            || rm("deps/h"),
            deferred,
        );
        let locked = cache.join("deps/inner");
        let mode = |bits| fs::set_permissions(&locked, Permissions::from_mode(bits)).unwrap();
        refuse(&fx, || mode(0o000), || mode(0o700), rejected);
        let unreadable = cache.join("deps/b.bin");
        let file_mode =
            |bits| fs::set_permissions(&unreadable, Permissions::from_mode(bits)).unwrap();
        refuse(&fx, || file_mode(0o000), || file_mode(0o600), rejected);
        assert_eq!(fs::read(&unreadable).unwrap(), [2_u8; 30]);
        assert_eq!(fx.select("cache").unwrap().logical_bytes(), CACHE_BYTES);
        assert_eq!(fs::read_to_string(keep).unwrap(), "keep");
    }

    #[test]
    fn retire_select_requires_a_private_standard_tag_and_a_linkless_path() {
        let fx = Fixture::new("retire-tag");
        let cache = fx.cache("real/cache");
        let tag = cache.join("CACHEDIR.TAG");
        let forged = format!(
            "Signature: 8a477f597d28d172789f06886806bc56\n{}",
            "c".repeat(199)
        );
        for text in [
            &forged,
            &"Signature: 8a477f597d28d172789f06886806bc5".to_owned(),
            &String::new(),
        ] {
            fs::write(&tag, text).unwrap();
            assert_refused_unchanged(&fx, "real/cache", rejected);
        }
        fs::write(&tag, tag_text()).unwrap();
        fs::hard_link(&tag, cache.join("deps/tag-alias")).unwrap();
        assert_refused_unchanged(&fx, "real/cache", rejected);
        fs::remove_file(cache.join("deps/tag-alias")).unwrap();
        fs::rename(&tag, fx.outside.join("tag")).unwrap();
        assert_refused_unchanged(&fx, "real/cache", rejected);
        symlink(fx.outside.join("tag"), &tag).unwrap();
        assert_refused_unchanged(&fx, "real/cache", rejected);
        fs::remove_file(&tag).unwrap();
        fs::rename(fx.outside.join("tag"), &tag).unwrap();
        symlink(fx.output.join("real"), fx.output.join("via")).unwrap();
        assert_refused_unchanged(&fx, "via/cache", rejected);
        assert_refused_unchanged(&fx, "real/missing", rejected);
        fs::create_dir(fx.state.join("retire")).unwrap();
        fs::set_permissions(fx.state.join("retire"), Permissions::from_mode(0o755)).unwrap();
        assert_refused_unchanged(&fx, "real/cache", rejected);
        fs::set_permissions(fx.state.join("retire"), Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            fx.select("real/cache").unwrap().logical_bytes(),
            CACHE_BYTES
        );
    }

    fn assert_stale(fx: &Fixture, selection: &RetireSelection, kept: &[PathBuf]) {
        let before = fx.snapshot();
        let err = selection.recheck().unwrap_err();
        assert!(conflict(&err), "{err:?}");
        assert_eq!(fx.snapshot(), before);
        assert!(kept.iter().all(|path| path.exists()), "{kept:?}");
        assert_eq!(
            fs::read_to_string(fx.outside.join("sentinel.txt")).unwrap(),
            "keep"
        );
    }

    fn swap_dir(path: &Path, rebuild: impl FnOnce()) -> PathBuf {
        let aside = path.with_extension("aside");
        fs::rename(path, &aside).unwrap();
        rebuild();
        aside
    }

    #[test]
    fn retire_recheck_refuses_a_swapped_root_parent_leaf_or_state() {
        let fx = Fixture::new("retire-swap-dirs");
        fx.cache("a/cache");
        let rebuild = || drop(fx.cache("a/cache"));
        for swapped in ["a/cache", "a"] {
            let selection = fx.select("a/cache").unwrap();
            let aside = swap_dir(&fx.output.join(swapped), rebuild);
            assert_stale(
                &fx,
                &selection,
                &[aside.clone(), fx.output.join("a/cache/a.bin")],
            );
            fs::remove_dir_all(aside).unwrap();
        }
        let selection = fx.select("a/cache").unwrap();
        let aside = swap_dir(&fx.output, || {
            fs::create_dir(&*fx.output).unwrap();
            rebuild();
        });
        assert_stale(&fx, &selection, &[aside.join("a/cache/a.bin")]);
        fs::remove_dir_all(aside).unwrap();
        let selection = fx.select("a/cache").unwrap();
        let aside = swap_dir(&fx.state, || fs::create_dir(&*fx.state).unwrap());
        assert_stale(&fx, &selection, slice::from_ref(&aside));
        fs::remove_dir_all(aside).unwrap();
    }

    #[test]
    fn retire_recheck_refuses_new_or_swapped_private_state() {
        let fx = Fixture::new("retire-swap-private");
        fx.cache("cache");
        let private = fx.state.join("retire");
        let make_private = || {
            fs::create_dir(&private).unwrap();
            fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
        };
        let selection = fx.select("cache").unwrap();
        make_private();
        assert_stale(&fx, &selection, slice::from_ref(&private));
        let selection = fx.select("cache").unwrap();
        assert_eq!(selection.recheck(), Ok(()));
        let aside = swap_dir(&private, make_private);
        assert_stale(&fx, &selection, &[aside]);
    }

    #[test]
    fn retire_recheck_refuses_changed_tag_child_or_links_with_equal_sizes() {
        let fx = Fixture::new("retire-swap-files");
        let cache = fx.cache("cache");
        let tag = cache.join("CACHEDIR.TAG");
        let child = cache.join("deps/b.bin");
        let (old_tag, old_child) = (fx.outside.join("tag"), fx.outside.join("b.bin"));
        let changes: [Change<'_>; 5] = [
            (
                &|| {
                    fs::rename(&tag, &old_tag).unwrap();
                    fs::write(&tag, tag_text()).unwrap();
                },
                &|| fs::rename(&old_tag, &tag).unwrap(),
            ),
            (
                &|| {
                    fs::rename(&child, &old_child).unwrap();
                    fs::write(&child, [9_u8; 30]).unwrap();
                },
                &|| fs::rename(&old_child, &child).unwrap(),
            ),
            (
                &|| fs::write(&tag, tag_text().replacen("8a477", "8a478", 1)).unwrap(),
                &|| {
                    fs::write(&tag, tag_text()).unwrap();
                },
            ),
            (
                &|| fs::hard_link(&child, cache.join("deps/b-alias.bin")).unwrap(),
                &|| {
                    fs::remove_file(cache.join("deps/b-alias.bin")).unwrap();
                },
            ),
            (
                &|| symlink(fx.outside.join("sentinel.txt"), cache.join("late")).unwrap(),
                &|| {
                    fs::remove_file(cache.join("late")).unwrap();
                },
            ),
        ];
        for (change, undo) in changes {
            let selection = fx.select("cache").unwrap();
            change();
            assert_stale(&fx, &selection, &[tag.clone(), child.clone()]);
            undo();
            assert_eq!(fx.select("cache").unwrap().recheck(), Ok(()));
        }
    }

    fn complete(removed_bytes: u64) -> Reclaimed {
        Reclaimed::Complete { removed_bytes }
    }

    fn sentinel_kept(fx: &Fixture) -> bool {
        fs::read_to_string(fx.outside.join("sentinel.txt")).unwrap() == "keep"
    }

    #[test]
    fn retire_happy_detach_then_drain_counts_logical_bytes_and_clears_the_intent_last() {
        let fx = Fixture::new("retire-happy");
        let cache = fx.cache("target/cache");
        fs::create_dir_all(fx.output.join("target/cache-2")).unwrap();
        fs::write(fx.output.join("target/cache-2/keep.txt"), "sibling").unwrap();
        let retired = fx.select("target/cache").unwrap().detach().unwrap();
        assert!(!cache.exists());
        assert!(fx.slot().join("tree/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent"]);
        assert_eq!(retired.drain(), complete(CACHE_BYTES));
        assert!(!fx.slot().exists());
        assert_eq!(fx.receipts(), Vec::<String>::new());
        let sibling = fs::read_to_string(fx.output.join("target/cache-2/keep.txt")).unwrap();
        assert_eq!(sibling, "sibling");
        assert!(sentinel_kept(&fx));
        assert_eq!(fx.scope("target/cache").recover(), Ok(Reclaimed::Absent));
    }

    #[test]
    fn retire_detach_frees_the_name_for_immediate_recreation_that_drain_never_touches() {
        let fx = Fixture::new("retire-recreate");
        let cache = fx.cache("cache");
        let retired = fx.select("cache").unwrap().detach().unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(cache.join("fresh.txt"), "new build").unwrap();
        assert_eq!(retired.drain(), complete(CACHE_BYTES));
        assert_eq!(
            fs::read_to_string(cache.join("fresh.txt")).unwrap(),
            "new build"
        );
    }

    #[test]
    fn retire_detach_after_a_leaf_parent_root_or_link_swap_moves_nothing() {
        let fx = Fixture::new("retire-detach-swap");
        let cache = fx.cache("a/cache");
        let selection = fx.select("a/cache").unwrap();
        fs::rename(&cache, fx.output.join("a/moved-away")).unwrap();
        fx.cache("a/cache");
        fs::write(cache.join("replacement.txt"), "mine").unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        assert!(fx.output.join("a/moved-away/a.bin").exists());
        assert!(cache.join("replacement.txt").exists());
        assert!(!fx.slot().exists() && fx.receipts().is_empty());
        let selection = fx.select("a/cache").unwrap();
        fs::rename(fx.output.join("a"), fx.output.join("a-old")).unwrap();
        fx.cache("a/cache");
        assert!(conflict(&selection.detach().unwrap_err()));
        assert!(fx.output.join("a-old/cache/a.bin").exists() && cache.join("a.bin").exists());
        let selection = fx.select("a/cache").unwrap();
        fs::rename(&cache, fx.output.join("a/cache-old")).unwrap();
        symlink(&*fx.outside, &cache).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        assert!(sentinel_kept(&fx));
        fs::remove_file(&cache).unwrap();
        fs::rename(fx.output.join("a/cache-old"), &cache).unwrap();
        let selection = fx.select("a/cache").unwrap();
        let held = fx.output.with_extension("held");
        fs::rename(&*fx.output, &held).unwrap();
        fs::create_dir(&*fx.output).unwrap();
        fs::create_dir(fx.output.join("a")).unwrap();
        fs::rename(held.join("a/cache"), &cache).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        assert!(cache.join("a.bin").exists() && !fx.slot().exists());
        fs::remove_dir_all(held).unwrap();
    }

    #[test]
    fn retire_detach_after_a_late_link_child_tag_or_state_swap_moves_nothing() {
        let fx = Fixture::new("retire-detach-late");
        let cache = fx.cache("cache");
        let selection = fx.select("cache").unwrap();
        symlink(fx.outside.join("sentinel.txt"), cache.join("deps/late")).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        assert!(cache.join("a.bin").exists() && cache.join("deps/late").exists());
        fs::remove_file(cache.join("deps/late")).unwrap();
        let selection = fx.select("cache").unwrap();
        fs::rename(cache.join("deps/b.bin"), fx.outside.join("b.bin")).unwrap();
        fs::write(cache.join("deps/b.bin"), [9_u8; 30]).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        let selection = fx.select("cache").unwrap();
        fs::rename(cache.join("CACHEDIR.TAG"), fx.outside.join("tag")).unwrap();
        fs::write(cache.join("CACHEDIR.TAG"), tag_text()).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        let private = fx.state.join("retire");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
        let selection = fx.select("cache").unwrap();
        fs::rename(&private, fx.state.join("previous")).unwrap();
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
        assert!(conflict(&selection.detach().unwrap_err()));
        assert_eq!(fs::read_dir(fx.state.join("previous")).unwrap().count(), 0);
        assert!(cache.join("a.bin").exists() && !fx.slot().exists() && fx.receipts().is_empty());
    }

    #[test]
    fn retire_detach_defers_on_a_failed_move_or_an_existing_slot_and_leaves_the_source() {
        let fx = Fixture::new("retire-detach-defer");
        let cache = fx.cache("parent/cache");
        let parent = fx.output.join("parent");
        fs::set_permissions(&parent, Permissions::from_mode(0o500)).unwrap();
        let failed = fx.select("parent/cache").unwrap().detach();
        fs::set_permissions(&parent, Permissions::from_mode(0o700)).unwrap();
        assert!(deferred(&failed.unwrap_err()));
        assert!(cache.join("a.bin").exists());
        assert!(!fx.slot().exists() && fx.receipts().is_empty());
        fs::create_dir(fx.slot()).unwrap();
        let before = fx.snapshot();
        let occupied = fx.select("parent/cache").unwrap().detach();
        assert!(deferred(&occupied.unwrap_err()));
        assert_eq!(fx.snapshot(), before);
    }

    #[test]
    fn retire_drain_or_recover_of_a_substituted_tree_records_a_conflict_and_deletes_nothing() {
        let fx = Fixture::new("retire-tree-swap");
        fx.cache("cache");
        let retired = fx.select("cache").unwrap().detach().unwrap();
        fs::rename(fx.slot().join("tree"), fx.output.join("evidence")).unwrap();
        fx.cache("other");
        fs::write(fx.output.join("other/mine.txt"), "keep").unwrap();
        fs::rename(fx.output.join("other"), fx.slot().join("tree")).unwrap();
        let Reclaimed::Partial {
            removed_bytes: 0,
            error,
        } = retired.drain()
        else {
            panic!("drain must stop at the substituted tree");
        };
        assert!(conflict(&error));
        assert!(conflict(&fx.scope("cache").recover().unwrap_err()));
        fs::rename(fx.slot().join("tree"), fx.output.join("other")).unwrap();
        fs::rename(fx.output.join("evidence"), fx.slot().join("tree")).unwrap();
        assert!(conflict(&fx.scope("cache").recover().unwrap_err()));
        assert!(fx.slot().join("tree/a.bin").exists());
        assert_eq!(
            fs::read_to_string(fx.output.join("other/mine.txt")).unwrap(),
            "keep"
        );
        assert_eq!(fx.receipts(), ["op1.intent"]);
    }

    #[test]
    fn retire_recover_of_a_tree_swapped_before_restart_records_a_conflict() {
        let fx = Fixture::new("retire-restart-swap");
        fx.cache("cache");
        drop(fx.select("cache").unwrap().detach().unwrap());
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
        assert!(conflict(&error));
        assert!(fx.slot().join("tree/a.bin").exists());
        assert!(fx.output.join("evidence/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent"]);
    }

    #[test]
    fn retire_drain_after_the_output_grant_changed_removes_nothing() {
        let fx = Fixture::new("retire-drain-regrant");
        fx.cache("cache");
        let retired = fx.select("cache").unwrap().detach().unwrap();
        let previous = fx.output.with_extension("previous");
        fs::rename(&*fx.output, &previous).unwrap();
        fs::create_dir(&*fx.output).unwrap();
        let Reclaimed::Partial {
            removed_bytes: 0,
            error,
        } = retired.drain()
        else {
            panic!("drain must refuse a changed grant");
        };
        assert!(deferred(&error));
        assert!(previous.join(".telar-retire-op1/tree/a.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent"]);
        fs::remove_dir_all(previous).unwrap();
    }

    #[test]
    fn retire_recover_after_restart_finishes_with_fresh_grants_and_a_repeat_is_absent() {
        let fx = Fixture::new("retire-recover-restart");
        fx.cache("cache");
        drop(fx.select("cache").unwrap().detach().unwrap());
        assert_eq!(fx.scope("cache").recover(), Ok(complete(CACHE_BYTES)));
        assert_eq!(fx.scope("cache").recover(), Ok(Reclaimed::Absent));
        assert!(!fx.slot().exists() && fx.receipts().is_empty());
        assert!(sentinel_kept(&fx));
    }

    #[test]
    fn retire_recover_with_a_wrong_scope_revoked_grant_or_copied_intent_deletes_nothing() {
        let fx = Fixture::new("retire-recover-wrong");
        fx.cache("cache");
        drop(fx.select("cache").unwrap().detach().unwrap());
        let before = fx.snapshot();
        let wrong = [
            RetireTarget {
                key: "disposable-cache/1:other".to_owned(),
                ..target("cache")
            },
            RetireTarget {
                instance: "other".to_owned(),
                ..target("cache")
            },
            target("elsewhere"),
        ];
        for wrong in wrong {
            assert!(deferred(&fx.scope_for(wrong).recover().unwrap_err()));
        }
        let op2 = RetireTarget {
            operation: "op2".to_owned(),
            ..target("cache")
        };
        assert_eq!(fx.scope_for(op2).recover(), Ok(Reclaimed::Absent));
        let elsewhere = scratch("retire-recover-revoked").unwrap();
        let revoked = RetireScope::new(&power(&elsewhere), &power(&fx.state), target("cache"));
        assert!(deferred(&revoked.unwrap().recover().unwrap_err()));
        let other = scratch("retire-recover-copied").unwrap();
        fs::create_dir(other.join("retire")).unwrap();
        fs::set_permissions(other.join("retire"), Permissions::from_mode(0o700)).unwrap();
        let copy = other.join("retire/op1.intent");
        fs::copy(fx.state.join("retire/op1.intent"), &copy).unwrap();
        let copied = RetireScope::new(&power(&fx.output), &power(&other), target("cache"));
        assert!(deferred(&copied.unwrap().recover().unwrap_err()));
        assert!(copy.exists());
        assert_eq!(fx.snapshot(), before);
        assert_eq!(fx.scope("cache").recover(), Ok(complete(CACHE_BYTES)));
    }

    #[test]
    fn retire_recover_defers_while_the_live_operation_holds_its_intent() {
        let fx = Fixture::new("retire-recover-busy");
        fx.cache("cache");
        let retired = fx.select("cache").unwrap().detach().unwrap();
        let before = fx.snapshot();
        assert!(deferred(&fx.scope("cache").recover().unwrap_err()));
        assert_eq!(fx.snapshot(), before);
        assert_eq!(retired.drain(), complete(CACHE_BYTES));
    }

    #[test]
    fn retire_interrupted_drain_keeps_the_intent_and_a_retry_counts_only_remaining_unlinks() {
        let fx = Fixture::new("retire-interrupt-drain");
        let cache = fx.cache("cache");
        fs::create_dir(cache.join("zz-locked")).unwrap();
        fs::write(cache.join("zz-locked/d.bin"), [4_u8; 11]).unwrap();
        let retired = fx.select("cache").unwrap().detach().unwrap();
        let locked = fx.slot().join("tree/zz-locked");
        fs::set_permissions(&locked, Permissions::from_mode(0o500)).unwrap();
        let Reclaimed::Partial {
            removed_bytes,
            error,
        } = retired.drain()
        else {
            panic!("drain must stop at the locked directory");
        };
        assert!(rejected(&error), "{error:?}");
        assert_eq!(removed_bytes, CACHE_BYTES - TAG_BYTES);
        assert!(fx.slot().join("tree/CACHEDIR.TAG").exists());
        assert!(locked.join("d.bin").exists());
        assert_eq!(fx.receipts(), ["op1.intent"]);
        fs::set_permissions(&locked, Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fx.scope("cache").recover(), Ok(complete(11 + TAG_BYTES)));
        assert_eq!(fx.scope("cache").recover(), Ok(Reclaimed::Absent));
    }
}
