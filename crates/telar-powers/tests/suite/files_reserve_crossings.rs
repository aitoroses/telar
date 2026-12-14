#[cfg(test)]
mod tests {
    use std::fs::{self, File, TryLockError};
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::{
        Anchor, Attempt, Binding, FilesPower, Outcome, Pending, Reservations, Reserve, RetireError,
    };
    use telar_scratch::scratch;

    type FileSnap = (String, u64, Vec<u8>);

    #[derive(Debug, PartialEq, Eq)]
    struct Snap {
        revision: u64,
        uses: Vec<Binding>,
        pending: Vec<Pending>,
        files: Vec<FileSnap>,
        payload: Vec<u8>,
    }

    fn power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn reserve(root: &Path, relative: &str) -> Reserve {
        Reserve {
            out: power(root),
            key: "k1".to_owned(),
            relative: relative.to_owned(),
        }
    }

    fn attempt(id: &str) -> Attempt {
        Attempt {
            seat: "s-000001".to_owned(),
            purpose: "launch".to_owned(),
            id: id.to_owned(),
        }
    }

    fn deferred<T>(result: &Result<T, RetireError>) -> bool {
        matches!(result, Err(RetireError::Deferred(_)))
    }

    fn lock_file(state: &Path, root: &Path, relative: &str) -> File {
        let base = root.to_str().unwrap().to_ascii_lowercase();
        let key = format!("{base}\0{}", relative.to_ascii_lowercase());
        let name = format!("path-{}", sha256_bytes_hex(key.as_bytes()));
        File::open(state.join("reserve").join(name)).unwrap()
    }

    fn is_free(state: &Path, root: &Path, relative: &str) -> bool {
        match lock_file(state, root, relative).try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(err)) => panic!("{err}"),
        }
    }

    fn is_shareable(state: &Path, root: &Path, relative: &str) -> bool {
        lock_file(state, root, relative).try_lock_shared().is_ok()
    }

    fn snapshot(owner: &Reservations, state: &Path, payload: &Path) -> Snap {
        let seen = owner.observe().unwrap();
        let mut files: Vec<FileSnap> = fs::read_dir(state.join("reserve"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                let ino = entry.metadata().unwrap().ino();
                (name, ino, fs::read(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        Snap {
            revision: seen.revision(),
            uses: seen.uses().to_vec(),
            pending: seen.pending().to_vec(),
            files,
            payload: fs::read(payload).unwrap(),
        }
    }

    fn rename_and_pin(from: &Path, to: &Path) -> File {
        let dir_fd = File::open(from).unwrap();
        let meta = dir_fd.metadata().unwrap();
        let ident = (meta.dev(), meta.ino());
        fs::rename(from, to).unwrap();
        let moved = fs::metadata(to).unwrap();
        let pinned = dir_fd.metadata().unwrap();
        assert_eq!((moved.dev(), moved.ino()), ident);
        assert_eq!((pinned.dev(), pinned.ino()), ident);
        dir_fd
    }

    fn verify_recreated_source(name: &str, mode: &str) {
        let out = scratch(&format!("{name}-out")).unwrap();
        let state = scratch(&format!("{name}-state")).unwrap();
        let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
        owner
            .extend(&[reserve(&out, "a"), reserve(&out, "a0"), reserve(&out, "b")])
            .unwrap();
        let use_a = owner
            .try_use(&[reserve(&out, "a")], &attempt("t1"))
            .unwrap();
        fs::create_dir(out.join("a")).unwrap();
        fs::write(out.join("a/payload.txt"), mode.as_bytes()).unwrap();
        let dir_fd = rename_and_pin(&out.join("a"), &out.join("b"));
        fs::create_dir(out.join("a")).unwrap();
        if mode == "extend" {
            owner.extend(&[reserve(&out, "a")]).unwrap();
        }
        let payload = out.join("b/payload.txt");
        let before = snapshot(&owner, &state, &payload);
        let reopened = Reservations::reopen(&power(&state), &anchor).unwrap();
        let ho = reopened.try_handoff(&[reserve(&out, "b")], "op1");
        assert!(
            deferred(&ho),
            "try_handoff(b) should defer ({mode}): {ho:?}"
        );
        let batch = reopened.try_handoff(&[reserve(&out, "a0"), reserve(&out, "b")], "op2");
        assert!(deferred(&batch), "batch should defer ({mode}): {batch:?}");
        assert_eq!(snapshot(&owner, &state, &payload), before);
        assert_eq!(
            (
                is_free(&state, &out, "a"),
                is_shareable(&state, &out, "a"),
                is_free(&state, &out, "a0"),
                is_free(&state, &out, "b"),
            ),
            (false, true, true, true)
        );
        fs::remove_dir(out.join("a")).unwrap();
        fs::rename(out.join("b"), out.join("a")).unwrap();
        assert!(deferred(&owner.try_handoff(&[reserve(&out, "a")], "op1")));
        use_a.finish(&owner.observe().unwrap()).unwrap();
        let h = owner.try_handoff(&[reserve(&out, "a")], "op1").unwrap();
        h.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    #[test]
    fn recreated_unbound_live_source_refuses_handoff_with_and_without_extend() {
        verify_recreated_source("reserve-recreate-imm", "immediate");
        verify_recreated_source("reserve-recreate-ext", "extend");
    }

    fn setup_two_grants(
        name: &str,
    ) -> (
        telar_scratch::Scratch,
        telar_scratch::Scratch,
        Reservations,
        Anchor,
    ) {
        let base = scratch(&format!("{name}-base")).unwrap();
        let state = scratch(&format!("{name}-state")).unwrap();
        for rel in ["left/a", "p/right/b", "p/right/b0", "other/sib"] {
            fs::create_dir_all(base.join(rel)).unwrap();
        }
        fs::write(base.join("left/a/payload.txt"), name.as_bytes()).unwrap();
        let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
        owner
            .extend(&[
                reserve(&base.join("left"), "a"),
                reserve(&base.join("p/right"), "b"),
                reserve(&base.join("p/right"), "b0"),
                reserve(&base.join("other"), "sib"),
            ])
            .unwrap();
        (base, state, owner, anchor)
    }

    fn move_a_above_right(base: &Path) -> File {
        fs::rename(base.join("p"), base.join("old")).unwrap();
        let dir_fd = rename_and_pin(&base.join("left/a"), &base.join("p"));
        fs::rename(base.join("old/right"), base.join("p/right")).unwrap();
        dir_fd
    }

    fn restore_a_from_above(base: &Path) {
        fs::rename(base.join("p/right"), base.join("old/right")).unwrap();
        fs::rename(base.join("p"), base.join("left/a")).unwrap();
        fs::rename(base.join("old"), base.join("p")).unwrap();
    }

    fn progress_other(owner: &Reservations, base: &Path, id: &str) {
        let sib = [reserve(&base.join("other"), "sib")];
        let u = owner.try_use(&sib, &attempt(id)).unwrap();
        u.finish(&owner.observe().unwrap()).unwrap();
        let h = owner.try_handoff(&sib, id).unwrap();
        h.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
    }

    fn verify_above_root_use() {
        let (base, state, owner, anchor) = setup_two_grants("reserve-above-use");
        let (left, right) = (base.join("left"), base.join("p/right"));
        let use_a = owner
            .try_use(&[reserve(&left, "a")], &attempt("t1"))
            .unwrap();
        let dir_fd = move_a_above_right(&base);
        let payload = base.join("p/payload.txt");
        let before = snapshot(&owner, &state, &payload);
        let reopened = Reservations::reopen(&power(&state), &anchor).unwrap();
        let ho = reopened.try_handoff(&[reserve(&right, "b")], "op1");
        assert!(deferred(&ho), "try_handoff(b) should defer: {ho:?}");
        let batch = reopened.try_handoff(&[reserve(&right, "b0"), reserve(&right, "b")], "op2");
        assert!(deferred(&batch), "batch should defer: {batch:?}");
        assert_eq!(snapshot(&owner, &state, &payload), before);
        assert_eq!(
            (
                is_free(&state, &left, "a"),
                is_shareable(&state, &left, "a"),
                is_free(&state, &right, "b0"),
                is_free(&state, &right, "b"),
            ),
            (false, true, true, true)
        );
        progress_other(&owner, &base, "sib-u");
        restore_a_from_above(&base);
        assert!(deferred(&owner.try_handoff(&[reserve(&left, "a")], "op1")));
        use_a.finish(&owner.observe().unwrap()).unwrap();
        let ha = owner.try_handoff(&[reserve(&left, "a")], "op1").unwrap();
        let hb = owner.try_handoff(&[reserve(&right, "b")], "op2").unwrap();
        ha.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        hb.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    fn verify_above_root_handoff() {
        let (base, state, owner, anchor) = setup_two_grants("reserve-above-ho");
        let (left, right) = (base.join("left"), base.join("p/right"));
        let ho_a = owner.try_handoff(&[reserve(&left, "a")], "op1").unwrap();
        let dir_fd = move_a_above_right(&base);
        let payload = base.join("p/payload.txt");
        let before = snapshot(&owner, &state, &payload);
        let reopened = Reservations::reopen(&power(&state), &anchor).unwrap();
        let u = reopened.try_use(&[reserve(&right, "b")], &attempt("t1"));
        assert!(deferred(&u), "try_use(b) should defer: {u:?}");
        let batch = reopened.try_use(
            &[reserve(&right, "b0"), reserve(&right, "b")],
            &attempt("t2"),
        );
        assert!(deferred(&batch), "batch should defer: {batch:?}");
        assert_eq!(snapshot(&owner, &state, &payload), before);
        assert_eq!(
            (
                is_free(&state, &left, "a"),
                is_shareable(&state, &left, "a"),
                is_free(&state, &right, "b0"),
                is_free(&state, &right, "b"),
            ),
            (false, false, true, true)
        );
        progress_other(&owner, &base, "sib-h");
        restore_a_from_above(&base);
        assert!(deferred(
            &owner.try_use(&[reserve(&left, "a")], &attempt("t1"))
        ));
        ho_a.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        for (root, rel, id) in [(&left, "a", "t1"), (&right, "b", "t2")] {
            let u = owner.try_use(&[reserve(root, rel)], &attempt(id)).unwrap();
            u.finish(&owner.observe().unwrap()).unwrap();
        }
        drop(dir_fd);
    }

    #[test]
    fn live_directory_moved_above_disjoint_grant_root_refuses_conflicting_guard() {
        verify_above_root_use();
        verify_above_root_handoff();
    }

    fn assert_deferred_handoff(
        owner: &Reservations,
        state: &Path,
        anchor: &Anchor,
        out: &Path,
        mode: &str,
    ) {
        let payload = out.join("b/payload.txt");
        let before = snapshot(owner, state, &payload);
        let reopened = Reservations::reopen(&power(state), anchor).unwrap();
        let ho = reopened.try_handoff(&[reserve(out, "b")], "op1");
        assert!(
            deferred(&ho),
            "try_handoff(b) should defer ({mode}): {ho:?}"
        );
        let batch = reopened.try_handoff(&[reserve(out, "a0"), reserve(out, "b")], "op2");
        assert!(deferred(&batch), "batch should defer ({mode}): {batch:?}");
        assert_eq!(snapshot(owner, state, &payload), before);
        assert_eq!(
            (
                is_free(state, out, "a"),
                is_shareable(state, out, "a"),
                is_free(state, out, "a0"),
                is_free(state, out, "b"),
            ),
            (false, true, true, true)
        );
    }

    fn verify_intervening_live_use(name: &str, mode: &str) {
        let out = scratch(&format!("{name}-out")).unwrap();
        let state = scratch(&format!("{name}-state")).unwrap();
        let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
        owner
            .extend(&[reserve(&out, "a"), reserve(&out, "a0"), reserve(&out, "b")])
            .unwrap();
        let first = owner
            .try_use(&[reserve(&out, "a")], &attempt("t1"))
            .unwrap();
        let pre = (mode == "partial-finish").then(|| {
            owner
                .try_use(&[reserve(&out, "a")], &attempt("t2"))
                .unwrap()
        });
        fs::create_dir(out.join("a")).unwrap();
        fs::write(out.join("a/payload.txt"), mode.as_bytes()).unwrap();
        let dir_fd = rename_and_pin(&out.join("a"), &out.join("b"));
        fs::create_dir(out.join("a")).unwrap();
        match mode {
            "second-use" => drop(
                owner
                    .try_use(&[reserve(&out, "a")], &attempt("t2"))
                    .unwrap(),
            ),
            "associate" => first.associate("ev").unwrap(),
            _ => pre.unwrap().finish(&owner.observe().unwrap()).unwrap(),
        }
        assert_deferred_handoff(&owner, &state, &anchor, &out, mode);
        fs::remove_dir(out.join("a")).unwrap();
        fs::rename(out.join("b"), out.join("a")).unwrap();
        if mode == "second-use" {
            owner.clear(&owner.observe().unwrap(), "t2").unwrap();
        }
        assert!(deferred(&owner.try_handoff(&[reserve(&out, "a")], "op1")));
        first.finish(&owner.observe().unwrap()).unwrap();
        let h = owner.try_handoff(&[reserve(&out, "a")], "op1").unwrap();
        h.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    #[test]
    fn probe_second_use_never_establishes_recreated_source() {
        verify_intervening_live_use("reserve-probe-use2", "second-use");
    }

    #[test]
    fn probe_associate_never_establishes_recreated_source() {
        verify_intervening_live_use("reserve-probe-assoc", "associate");
    }

    #[test]
    fn probe_partial_finish_never_establishes_recreated_source() {
        verify_intervening_live_use("reserve-probe-pfin", "partial-finish");
    }

    fn setup_absent_grants(
        name: &str,
    ) -> (
        telar_scratch::Scratch,
        telar_scratch::Scratch,
        Reservations,
        Anchor,
    ) {
        let base = scratch(&format!("{name}-base")).unwrap();
        let state = scratch(&format!("{name}-state")).unwrap();
        for rel in ["left", "p/right", "other/sib"] {
            fs::create_dir_all(base.join(rel)).unwrap();
        }
        let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
        owner
            .extend(&[
                reserve(&base.join("left"), "a"),
                reserve(&base.join("p/right"), "b"),
                reserve(&base.join("p/right"), "b0"),
                reserve(&base.join("other"), "sib"),
            ])
            .unwrap();
        (base, state, owner, anchor)
    }

    fn verify_absent_cross_grant_use_to_handoff() {
        let (base, state, owner, anchor) = setup_absent_grants("reserve-abs-use");
        let (left, right) = (base.join("left"), base.join("p/right"));
        let use_a = owner
            .try_use(&[reserve(&left, "a")], &attempt("t1"))
            .unwrap();
        fs::create_dir(left.join("a")).unwrap();
        fs::write(left.join("a/payload.txt"), b"abs-use").unwrap();
        let dir_fd = move_a_above_right(&base);
        let payload = base.join("p/payload.txt");
        let before = snapshot(&owner, &state, &payload);
        let reopened = Reservations::reopen(&power(&state), &anchor).unwrap();
        let ho = reopened.try_handoff(&[reserve(&right, "b")], "op1");
        assert!(deferred(&ho), "try_handoff(b) should defer: {ho:?}");
        let batch = reopened.try_handoff(&[reserve(&right, "b0"), reserve(&right, "b")], "op2");
        assert!(deferred(&batch), "batch should defer: {batch:?}");
        assert_eq!(snapshot(&owner, &state, &payload), before);
        assert_eq!(
            (
                is_free(&state, &left, "a"),
                is_shareable(&state, &left, "a"),
                is_free(&state, &right, "b0"),
                is_free(&state, &right, "b"),
            ),
            (false, true, true, true)
        );
        let sib = [reserve(&base.join("other"), "sib")];
        owner
            .try_use(&sib, &attempt("sib-shared"))
            .unwrap()
            .finish(&owner.observe().unwrap())
            .unwrap();
        restore_a_from_above(&base);
        use_a.finish(&owner.observe().unwrap()).unwrap();
        let h = owner.try_handoff(&[reserve(&left, "a")], "op1").unwrap();
        h.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    fn verify_absent_cross_grant_handoff_to_use() {
        let (base, state, owner, anchor) = setup_absent_grants("reserve-abs-ho");
        let (left, right) = (base.join("left"), base.join("p/right"));
        let unest = owner.try_handoff(&[reserve(&left, "a")], "op0");
        assert!(
            deferred(&unest),
            "unestablished handoff should defer: {unest:?}"
        );
        assert!(is_free(&state, &left, "a"));
        fs::create_dir(left.join("a")).unwrap();
        fs::write(left.join("a/payload.txt"), b"abs-ho").unwrap();
        let ho_a = owner.try_handoff(&[reserve(&left, "a")], "op1").unwrap();
        let dir_fd = move_a_above_right(&base);
        let payload = base.join("p/payload.txt");
        let before = snapshot(&owner, &state, &payload);
        let reopened = Reservations::reopen(&power(&state), &anchor).unwrap();
        let u = reopened.try_use(&[reserve(&right, "b")], &attempt("t1"));
        assert!(deferred(&u), "try_use(b) should defer: {u:?}");
        let batch = reopened.try_use(
            &[reserve(&right, "b0"), reserve(&right, "b")],
            &attempt("t2"),
        );
        assert!(deferred(&batch), "batch should defer: {batch:?}");
        assert_eq!(snapshot(&owner, &state, &payload), before);
        assert_eq!(
            (
                is_free(&state, &left, "a"),
                is_shareable(&state, &left, "a"),
                is_free(&state, &right, "b0"),
                is_free(&state, &right, "b"),
            ),
            (false, false, true, true)
        );
        progress_other(&owner, &base, "sib-abs-ho");
        restore_a_from_above(&base);
        ho_a.resolve(&owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        owner
            .try_use(&[reserve(&left, "a")], &attempt("t1"))
            .unwrap()
            .finish(&owner.observe().unwrap())
            .unwrap();
        owner
            .try_use(&[reserve(&right, "b")], &attempt("t2"))
            .unwrap()
            .finish(&owner.observe().unwrap())
            .unwrap();
        drop(dir_fd);
    }

    #[test]
    fn probe_absent_cross_grant_use_defers_handoff() {
        verify_absent_cross_grant_use_to_handoff();
    }

    #[test]
    fn probe_absent_cross_grant_handoff_requires_established_and_blocks_use() {
        verify_absent_cross_grant_handoff_to_use();
    }
}
