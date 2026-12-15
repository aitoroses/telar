#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::{
        Anchor, Creation, Enrollment, FilesPower, Reservations, RetireError,
    };
    use telar_scratch::{Scratch, scratch};

    type Listing = Vec<(String, u64, u32, Vec<u8>)>;

    fn power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut out, byte| {
            write!(out, "{byte:02x}").unwrap();
            out
        })
    }

    fn listing(state: &Path) -> Option<Listing> {
        let dir = state.join("reserve");
        if !dir.exists() {
            return None;
        }
        let mut rows: Listing = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let meta = fs::symlink_metadata(entry.path()).unwrap();
                let bytes = fs::read(entry.path()).unwrap_or_default();
                let name = entry.file_name().into_string().unwrap();
                (name, meta.ino(), meta.mode(), bytes)
            })
            .collect();
        rows.sort();
        Some(rows)
    }

    fn enroll_sample(tag: &str, inst: &str) -> (Scratch, String, Reservations, Creation, Anchor) {
        let state = scratch(tag).unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, inst).unwrap();
        let creation = fresh.creation().clone();
        let fresh_dbg = format!("{fresh:?}");
        let (owner, anchor) =
            Reservations::enroll(&p, inst, Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
        (state, fresh_dbg, owner, creation, anchor)
    }

    #[test]
    fn bind_foreign_instance_is_rejected_on_start() {
        let state = scratch("enroll-bind-inst-start").unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst-a").unwrap();
        let wrong =
            Reservations::enroll(&p, "inst-b", Enrollment::start(fresh, |b| Ok(b.to_vec())));
        assert!(matches!(wrong, Err(RetireError::Conflict(_))));
        assert!(listing(&state).is_none());
        let ok_fresh = Reservations::prepare(&p, "inst-a").unwrap();
        assert!(
            Reservations::enroll(
                &p,
                "inst-a",
                Enrollment::start(ok_fresh, |b| Ok(b.to_vec()))
            )
            .is_ok()
        );
    }

    #[test]
    fn bind_foreign_instance_is_rejected_on_resume() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-inst-resume", "inst-a");
        let p = power(&state);
        let before = listing(&state);
        assert!(matches!(
            Reservations::enroll(&p, "inst-b", Enrollment::resume(&creation)),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state), before);
        let (_, recovered) =
            Reservations::enroll(&p, "inst-a", Enrollment::resume(&creation)).unwrap();
        assert_eq!(recovered.to_bytes(), anchor.to_bytes());
    }

    #[test]
    fn bind_foreign_instance_is_rejected_on_reopen() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-inst-reopen", "inst-a");
        let p = power(&state);
        let before = listing(&state);
        assert!(matches!(
            Reservations::reopen(&p, "inst-b", &creation, &anchor),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&p, "inst-a", &creation, &anchor).is_ok());
    }

    #[test]
    fn bind_competing_creation_is_rejected_on_reopen() {
        let state = scratch("enroll-bind-compete-reopen").unwrap();
        let p = power(&state);
        let competing = Reservations::prepare(&p, "inst-a")
            .unwrap()
            .creation()
            .clone();
        let winner = Reservations::prepare(&p, "inst-a").unwrap();
        let creation = winner.creation().clone();
        let (_, anchor) =
            Reservations::enroll(&p, "inst-a", Enrollment::start(winner, |b| Ok(b.to_vec())))
                .unwrap();
        let before = listing(&state);
        assert!(matches!(
            Reservations::reopen(&p, "inst-a", &competing, &anchor),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&p, "inst-a", &creation, &anchor).is_ok());
    }

    struct RenamedRootFixture {
        _holder: Scratch,
        root_a: PathBuf,
        root_b: PathBuf,
        creation_a: Creation,
        anchor_a: Anchor,
        before: Option<Listing>,
    }

    fn setup_renamed_root(tag: &str) -> RenamedRootFixture {
        let holder = scratch(tag).unwrap();
        let root_a = holder.join("root-a");
        let root_b = holder.join("root-b");
        fs::create_dir(&root_a).unwrap();
        let orig_ino = fs::metadata(&root_a).unwrap().ino();
        let fresh_a = Reservations::prepare(&power(&root_a), "inst-a").unwrap();
        let creation_a = fresh_a.creation().clone();
        let (_, anchor_a) = Reservations::enroll(
            &power(&root_a),
            "inst-a",
            Enrollment::start(fresh_a, |b| Ok(b.to_vec())),
        )
        .unwrap();
        let before = listing(&root_a);
        fs::rename(&root_a, &root_b).unwrap();
        assert_eq!(fs::metadata(&root_b).unwrap().ino(), orig_ino);
        RenamedRootFixture {
            _holder: holder,
            root_a,
            root_b,
            creation_a,
            anchor_a,
            before,
        }
    }

    fn read_le_usize(bytes: &[u8], offset: usize) -> usize {
        let end = offset.checked_add(8).unwrap();
        usize::try_from(u64::from_le_bytes(bytes[offset..end].try_into().unwrap())).unwrap()
    }

    fn rewrite_creation_root(creation: &Creation, new_root: &str) -> Creation {
        let raw = creation.to_bytes();
        let body = &raw[..raw.len().checked_sub(64).unwrap()];
        let magic_len = read_le_usize(body, 0);
        let inst_off = 8_usize.checked_add(magic_len).unwrap();
        let inst_len = read_le_usize(body, inst_off);
        let root_off = inst_off
            .checked_add(8)
            .unwrap()
            .checked_add(inst_len)
            .unwrap();
        let old_root_len = read_le_usize(body, root_off);
        let tail_off = root_off
            .checked_add(8)
            .unwrap()
            .checked_add(old_root_len)
            .unwrap();
        let mut out = body[..root_off].to_vec();
        push_text(&mut out, new_root);
        out.extend_from_slice(&body[tail_off..]);
        Creation::from_bytes(&seal_record(&out)).unwrap()
    }

    #[test]
    fn bind_renamed_same_physical_root_rejects_creation_spelling_on_resume() {
        let fx = setup_renamed_root("enroll-bind-rename-resume");
        assert!(matches!(
            Reservations::enroll(&power(&fx.root_b), "inst-a", Enrollment::resume(&fx.creation_a)),
            Err(RetireError::Conflict(msg)) if msg.contains("state grant is not the creation's")
        ));
        assert_eq!(listing(&fx.root_b), fx.before);
        fs::rename(&fx.root_b, &fx.root_a).unwrap();
        let (_, recovered) = Reservations::enroll(
            &power(&fx.root_a),
            "inst-a",
            Enrollment::resume(&fx.creation_a),
        )
        .unwrap();
        assert_eq!(recovered.to_bytes(), fx.anchor_a.to_bytes());
    }

    #[test]
    fn bind_renamed_same_physical_root_rejects_creation_spelling_on_reopen() {
        let fx = setup_renamed_root("enroll-bind-rename-reopen-c");
        assert!(matches!(
            Reservations::reopen(&power(&fx.root_b), "inst-a", &fx.creation_a, &fx.anchor_a),
            Err(RetireError::Conflict(msg)) if msg.contains("state grant is not the creation's")
        ));
        assert_eq!(listing(&fx.root_b), fx.before);
        fs::rename(&fx.root_b, &fx.root_a).unwrap();
        assert!(
            Reservations::reopen(&power(&fx.root_a), "inst-a", &fx.creation_a, &fx.anchor_a)
                .is_ok()
        );
    }

    #[test]
    fn bind_renamed_same_physical_root_rejects_anchor_spelling_on_reopen() {
        let fx = setup_renamed_root("enroll-bind-rename-reopen-a");
        let creation_b = rewrite_creation_root(&fx.creation_a, fx.root_b.to_str().unwrap());
        assert!(matches!(
            Reservations::reopen(&power(&fx.root_b), "inst-a", &creation_b, &fx.anchor_a),
            Err(RetireError::Conflict(msg)) if msg.contains("state grant is not the anchor's")
        ));
        assert_eq!(listing(&fx.root_b), fx.before);
        fs::rename(&fx.root_b, &fx.root_a).unwrap();
        assert!(
            Reservations::reopen(&power(&fx.root_a), "inst-a", &fx.creation_a, &fx.anchor_a)
                .is_ok()
        );
    }

    #[test]
    fn bind_non_canonical_trailing_slash_grant_is_invalid_on_prepare() {
        let state = scratch("enroll-bind-slash-prep").unwrap();
        let trailing = format!("{}/", state.to_str().unwrap());
        assert!(matches!(
            Reservations::prepare(&power(Path::new(&trailing)), "inst-a"),
            Err(RetireError::Invalid(_))
        ));
        assert!(listing(&state).is_none());
        assert!(Reservations::prepare(&power(&state), "inst-a").is_ok());
    }

    #[test]
    fn bind_non_canonical_trailing_slash_grant_is_invalid_on_resume() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-slash-res", "inst-a");
        let before = listing(&state);
        let trailing = format!("{}/", state.to_str().unwrap());
        assert!(matches!(
            Reservations::enroll(
                &power(Path::new(&trailing)),
                "inst-a",
                Enrollment::resume(&creation)
            ),
            Err(RetireError::Invalid(_))
        ));
        assert_eq!(listing(&state), before);
        let (_, recovered) =
            Reservations::enroll(&power(&state), "inst-a", Enrollment::resume(&creation)).unwrap();
        assert_eq!(recovered.to_bytes(), anchor.to_bytes());
    }

    #[test]
    fn bind_non_canonical_trailing_slash_grant_is_invalid_on_reopen() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-slash-reopen", "inst-a");
        let before = listing(&state);
        let trailing = format!("{}/", state.to_str().unwrap());
        assert!(matches!(
            Reservations::reopen(&power(Path::new(&trailing)), "inst-a", &creation, &anchor),
            Err(RetireError::Invalid(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&power(&state), "inst-a", &creation, &anchor).is_ok());
    }

    #[test]
    fn bind_missing_granted_root_is_deferred_on_prepare() {
        let holder = scratch("enroll-bind-miss-prep").unwrap();
        let missing = holder.join("absent-root");
        assert!(matches!(
            Reservations::prepare(&power(&missing), "inst-a"),
            Err(RetireError::Deferred(_))
        ));
        assert!(!missing.exists());
        fs::create_dir(&missing).unwrap();
        assert!(Reservations::prepare(&power(&missing), "inst-a").is_ok());
    }

    #[test]
    fn bind_missing_granted_root_is_deferred_on_resume() {
        let holder = scratch("enroll-bind-miss-res").unwrap();
        let state = holder.join("state");
        let moved = holder.join("state-moved");
        fs::create_dir(&state).unwrap();
        let fresh = Reservations::prepare(&power(&state), "inst-a").unwrap();
        let creation = fresh.creation().clone();
        let (_, anchor) = Reservations::enroll(
            &power(&state),
            "inst-a",
            Enrollment::start(fresh, |b| Ok(b.to_vec())),
        )
        .unwrap();
        let before = listing(&state);
        fs::rename(&state, &moved).unwrap();
        assert!(matches!(
            Reservations::enroll(&power(&state), "inst-a", Enrollment::resume(&creation)),
            Err(RetireError::Deferred(_))
        ));
        assert!(!state.exists());
        assert_eq!(listing(&moved), before);
        fs::rename(&moved, &state).unwrap();
        let (_, recovered) =
            Reservations::enroll(&power(&state), "inst-a", Enrollment::resume(&creation)).unwrap();
        assert_eq!(recovered.to_bytes(), anchor.to_bytes());
    }

    #[test]
    fn bind_missing_granted_root_is_deferred_on_reopen() {
        let holder = scratch("enroll-bind-miss-reopen").unwrap();
        let state = holder.join("state");
        let moved = holder.join("state-moved");
        fs::create_dir(&state).unwrap();
        let fresh = Reservations::prepare(&power(&state), "inst-a").unwrap();
        let creation = fresh.creation().clone();
        let (_, anchor) = Reservations::enroll(
            &power(&state),
            "inst-a",
            Enrollment::start(fresh, |b| Ok(b.to_vec())),
        )
        .unwrap();
        let before = listing(&state);
        fs::rename(&state, &moved).unwrap();
        assert!(matches!(
            Reservations::reopen(&power(&state), "inst-a", &creation, &anchor),
            Err(RetireError::Deferred(_))
        ));
        assert!(!state.exists());
        assert_eq!(listing(&moved), before);
        fs::rename(&moved, &state).unwrap();
        assert!(Reservations::reopen(&power(&state), "inst-a", &creation, &anchor).is_ok());
    }

    #[test]
    fn bind_other_directory_conflicts_and_symlink_root_is_rejected() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-other-sym", "inst-a");
        let alias_dir = scratch("enroll-bind-other-sym-alias").unwrap();
        let other = scratch("enroll-bind-other-sym-other").unwrap();
        let before = listing(&state);
        assert!(matches!(
            Reservations::enroll(&power(&other), "inst-a", Enrollment::resume(&creation)),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::reopen(&power(&other), "inst-a", &creation, &anchor),
            Err(RetireError::Conflict(_))
        ));
        let link = alias_dir.join("link");
        symlink(&state, &link).unwrap();
        assert!(matches!(
            Reservations::reopen(&power(&link), "inst-a", &creation, &anchor),
            Err(RetireError::Rejected(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&power(&state), "inst-a", &creation, &anchor).is_ok());
    }

    struct ReplacedParentFixture {
        _holder: Scratch,
        state: PathBuf,
        saved: PathBuf,
        owner: Reservations,
        creation: Creation,
        anchor: Anchor,
        before: Option<Listing>,
    }

    fn setup_replaced_parent(tag: &str) -> ReplacedParentFixture {
        let holder = scratch(tag).unwrap();
        let state = holder.join("state");
        let saved = holder.join("state-orig");
        fs::create_dir(&state).unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let creation = fresh.creation().clone();
        let (owner, anchor) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
        let before = listing(&state);
        fs::rename(&state, &saved).unwrap();
        fs::create_dir(&state).unwrap();
        fs::rename(saved.join("reserve"), state.join("reserve")).unwrap();
        ReplacedParentFixture {
            _holder: holder,
            state,
            saved,
            owner,
            creation,
            anchor,
            before,
        }
    }

    fn restore_parent(state: &Path, saved: &Path) {
        fs::rename(state.join("reserve"), saved.join("reserve")).unwrap();
        fs::remove_dir(state).unwrap();
        fs::rename(saved, state).unwrap();
    }

    #[test]
    fn bind_replaced_parent_fails_on_resume() {
        let fx = setup_replaced_parent("enroll-bind-parent-resume");
        assert!(matches!(
            Reservations::enroll(&power(&fx.state), "inst", Enrollment::resume(&fx.creation)),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&fx.state), fx.before);
        restore_parent(&fx.state, &fx.saved);
        assert!(
            Reservations::enroll(&power(&fx.state), "inst", Enrollment::resume(&fx.creation))
                .is_ok()
        );
    }

    #[test]
    fn bind_replaced_parent_fails_on_reopen() {
        let fx = setup_replaced_parent("enroll-bind-parent-reopen");
        assert!(matches!(
            Reservations::reopen(&power(&fx.state), "inst", &fx.creation, &fx.anchor),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&fx.state), fx.before);
        restore_parent(&fx.state, &fx.saved);
        assert!(Reservations::reopen(&power(&fx.state), "inst", &fx.creation, &fx.anchor).is_ok());
    }

    #[test]
    fn bind_replaced_parent_fails_on_existing_handle_begin() {
        let fx = setup_replaced_parent("enroll-bind-parent-begin");
        assert!(matches!(fx.owner.observe(), Err(RetireError::Conflict(_))));
        assert_eq!(listing(&fx.state), fx.before);
        restore_parent(&fx.state, &fx.saved);
        assert_eq!(fx.owner.observe().unwrap().revision(), 1);
    }

    fn copy_reserve_dir(from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
        fs::set_permissions(to, Permissions::from_mode(0o700)).unwrap();
        for name in ["control", "slot-0", "slot-1"] {
            let dst = to.join(name);
            fs::write(&dst, fs::read(from.join(name)).unwrap()).unwrap();
            fs::set_permissions(&dst, Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn bind_copied_store_fails_closed_on_resume_and_reopen() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-copy", "inst");
        let p = power(&state);
        let orig = state.join("reserve");
        let backup = state.join("reserve-orig");
        let copied = state.join("reserve-copy");
        copy_reserve_dir(&orig, &copied);
        fs::rename(&orig, &backup).unwrap();
        fs::rename(&copied, &orig).unwrap();
        let copied_snap = listing(&state);
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)),
            Err(RetireError::Rejected(_))
        ));
        assert!(matches!(
            Reservations::reopen(&p, "inst", &creation, &anchor),
            Err(RetireError::Rejected(_))
        ));
        assert_eq!(listing(&state), copied_snap);
        fs::remove_dir_all(&orig).unwrap();
        fs::rename(&backup, &orig).unwrap();
        assert!(Reservations::reopen(&p, "inst", &creation, &anchor).is_ok());
    }

    #[test]
    fn bind_absent_reserve_dir_defers_resume_without_creating() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-absent-res", "inst");
        let p = power(&state);
        let orig = state.join("reserve");
        let backup = state.join("reserve-orig");
        fs::rename(&orig, &backup).unwrap();
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)),
            Err(RetireError::Deferred(_))
        ));
        assert!(!orig.exists());
        fs::rename(&backup, &orig).unwrap();
        let (_, recovered) =
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(recovered.to_bytes(), anchor.to_bytes());
    }

    #[test]
    fn bind_absent_reserve_dir_rejects_reopen_without_creating() {
        let (state, _, _, creation, anchor) = enroll_sample("enroll-bind-absent-reopen", "inst");
        let p = power(&state);
        let orig = state.join("reserve");
        let backup = state.join("reserve-orig");
        fs::rename(&orig, &backup).unwrap();
        assert!(matches!(
            Reservations::reopen(&p, "inst", &creation, &anchor),
            Err(RetireError::Rejected(_))
        ));
        assert!(!orig.exists());
        fs::rename(&backup, &orig).unwrap();
        assert!(Reservations::reopen(&p, "inst", &creation, &anchor).is_ok());
    }

    fn seal_record(body: &[u8]) -> Vec<u8> {
        let mut out = body.to_vec();
        out.extend_from_slice(sha256_bytes_hex(body).as_bytes());
        out
    }

    fn push_text(buf: &mut Vec<u8>, text: &str) {
        buf.extend_from_slice(&u64::try_from(text.len()).unwrap().to_le_bytes());
        buf.extend_from_slice(text.as_bytes());
    }

    fn swap_magic(raw: &[u8], old_magic: &str, new_magic: &str) -> Vec<u8> {
        let body = &raw[..raw.len().checked_sub(64).unwrap()];
        let old_prefix_len = 8_usize.checked_add(old_magic.len()).unwrap();
        let mut out = Vec::new();
        push_text(&mut out, new_magic);
        out.extend_from_slice(&body[old_prefix_len..]);
        seal_record(&out)
    }

    fn append_trailing_u64(raw: &[u8]) -> Vec<u8> {
        let body_len = raw.len().checked_sub(64).unwrap();
        let mut body = raw[..body_len].to_vec();
        body.extend_from_slice(&42_u64.to_le_bytes());
        seal_record(&body)
    }

    fn oversized_instance_record(raw: &[u8], magic: &str) -> Vec<u8> {
        let body = &raw[..raw.len().checked_sub(64).unwrap()];
        let after_magic = 8_usize.checked_add(magic.len()).unwrap();
        let inst_len = usize::try_from(u64::from_le_bytes(
            body[after_magic..after_magic.checked_add(8).unwrap()]
                .try_into()
                .unwrap(),
        ))
        .unwrap();
        let rest_at = after_magic
            .checked_add(8)
            .unwrap()
            .checked_add(inst_len)
            .unwrap();
        let mut out = Vec::new();
        push_text(&mut out, magic);
        push_text(&mut out, &"x".repeat(300));
        out.extend_from_slice(&body[rest_at..]);
        seal_record(&out)
    }

    #[test]
    fn bind_codec_creation_rejects_unknown_version() {
        let (_s, _, _, creation, _) = enroll_sample("enroll-codec-c-ver", "inst");
        let bad = swap_magic(
            &creation.to_bytes(),
            "telar.reserve.creation/1",
            "telar.reserve.creation/9",
        );
        assert!(matches!(
            Creation::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_anchor_rejects_unknown_version() {
        let (_s, _, _, _, anchor) = enroll_sample("enroll-codec-a-ver", "inst");
        let bad = swap_magic(
            &anchor.to_bytes(),
            "telar.reserve.anchor/2",
            "telar.reserve.anchor/9",
        );
        assert!(matches!(
            Anchor::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_creation_rejects_bad_seal() {
        let (_s, _, _, creation, _) = enroll_sample("enroll-codec-c-seal", "inst");
        let mut bad = creation.to_bytes();
        let last = bad.len().checked_sub(1).unwrap();
        bad[last] ^= 1;
        assert!(matches!(
            Creation::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_anchor_rejects_bad_seal() {
        let (_s, _, _, _, anchor) = enroll_sample("enroll-codec-a-seal", "inst");
        let mut bad = anchor.to_bytes();
        let last = bad.len().checked_sub(1).unwrap();
        bad[last] ^= 1;
        assert!(matches!(
            Anchor::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_creation_rejects_trailing_bytes() {
        let (_s, _, _, creation, _) = enroll_sample("enroll-codec-c-trail", "inst");
        let bad = append_trailing_u64(&creation.to_bytes());
        assert!(matches!(
            Creation::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_anchor_rejects_trailing_bytes() {
        let (_s, _, _, _, anchor) = enroll_sample("enroll-codec-a-trail", "inst");
        let bad = append_trailing_u64(&anchor.to_bytes());
        assert!(matches!(
            Anchor::from_bytes(&bad),
            Err(RetireError::Rejected(_))
        ));
    }

    #[test]
    fn bind_codec_creation_rejects_oversized_and_redacts() {
        let (_s, fresh_dbg, _, creation, _) = enroll_sample("enroll-codec-c-size", "inst");
        assert!(matches!(
            Creation::from_bytes(&vec![0_u8; 9000]),
            Err(RetireError::Rejected(_))
        ));
        let bytes = creation.to_bytes();
        let oversized = oversized_instance_record(&bytes, "telar.reserve.creation/1");
        assert!(matches!(
            Creation::from_bytes(&oversized),
            Err(RetireError::Rejected(_))
        ));
        let body_len = bytes.len().checked_sub(64).unwrap();
        let seed_start = bytes.len().checked_sub(96).unwrap();
        let seed_hex = hex(&bytes[seed_start..body_len]);
        let resume_mode = Enrollment::resume(&creation);
        let dbg = format!("{fresh_dbg} {creation:?} {resume_mode:?}");
        assert!(!dbg.contains(&seed_hex), "leaked creation seed: {dbg}");
    }

    #[test]
    fn bind_codec_anchor_rejects_oversized_and_redacts() {
        let (_s, _, owner, _, anchor) = enroll_sample("enroll-codec-a-size", "inst");
        assert!(matches!(
            Anchor::from_bytes(&vec![0_u8; 9000]),
            Err(RetireError::Rejected(_))
        ));
        let bytes = anchor.to_bytes();
        let oversized = oversized_instance_record(&bytes, "telar.reserve.anchor/2");
        assert!(matches!(
            Anchor::from_bytes(&oversized),
            Err(RetireError::Rejected(_))
        ));
        let body_len = bytes.len().checked_sub(64).unwrap();
        let anchor_tail = hex(&bytes[body_len..]);
        let observed = owner.observe().unwrap();
        let dbg = format!("{anchor:?} {owner:?} {observed:?}");
        assert!(!dbg.contains(&anchor_tail), "leaked anchor seal: {dbg}");
    }
}
