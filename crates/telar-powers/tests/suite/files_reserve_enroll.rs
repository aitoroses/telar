#[cfg(test)]
mod tests {
    use std::env;
    use std::fmt::Write as _;
    use std::fs::{self, File, OpenOptions, Permissions};
    use std::io::{self, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::str;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::{
        Anchor, Attempt, Creation, Enrollment, FilesPower, Observed, Outcome, Reservations,
        Reserve, RetireError,
    };
    use telar_powers::process::{GrantedStdioProcess, ProcessPower};
    use telar_scratch::{Scratch, scratch};

    const CHILD: &str = "files_reserve_enroll::tests::enroll_child";

    type Listing = Vec<(String, u64, u32, Vec<u8>)>;

    fn power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn reserve_in(out: &Path, relative: &str) -> Reserve {
        Reserve {
            out: power(out),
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

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut out, byte| {
            write!(out, "{byte:02x}").unwrap();
            out
        })
    }

    fn unhex(text: &str) -> Vec<u8> {
        let pair = |p: &[u8]| u8::from_str_radix(str::from_utf8(p).unwrap(), 16).unwrap();
        text.as_bytes().chunks(2).map(pair).collect()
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

    fn persist_intent_excl(intent_path: &Path, bytes: &[u8]) -> Result<Vec<u8>, RetireError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(intent_path)
            .map_err(|err| {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    RetireError::Conflict("competing protected intent already exists")
                } else {
                    RetireError::Io(err.to_string())
                }
            })?;
        file.write_all(bytes)?;
        file.sync_all()?;
        let readback = fs::read(intent_path)?;
        Ok(readback)
    }

    fn spawn_child(request: &str) -> (GrantedStdioProcess, String) {
        let exe = env::current_exe().unwrap().to_str().unwrap().to_owned();
        let args: Vec<String> = [CHILD, "--exact", "--ignored", "--nocapture"]
            .map(str::to_owned)
            .to_vec();
        let allowed = AllowedCommand::new(exe.clone(), args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let mut proc = ProcessPower::from_grant(grant)
            .unwrap()
            .spawn_stdio(&exe, &args)
            .unwrap();
        proc.write_line(request).unwrap();
        let report = loop {
            let line = proc.read_line().unwrap().unwrap();
            if let Some(body) = line.strip_prefix("enroll-child: ") {
                break body.to_owned();
            }
        };
        (proc, report)
    }

    fn finish_child(proc: GrantedStdioProcess) {
        assert_eq!(proc.close_stdin_and_wait().unwrap().exit_code(), 0);
    }

    fn run_child_op(
        op: &str,
        state: &Path,
        instance: &str,
        creation_hex: &str,
        anchor_hex: &str,
    ) -> (String, Option<File>) {
        match op {
            "resume" => {
                let creation = Creation::from_bytes(&unhex(creation_hex)).unwrap();
                match Reservations::enroll(&power(state), instance, Enrollment::resume(&creation)) {
                    Ok((owner, anchor)) => {
                        let rev = owner.observe().unwrap().revision();
                        (format!("ok:{rev}:{}", hex(&anchor.to_bytes())), None)
                    }
                    Err(RetireError::Deferred(_)) => ("deferred".to_owned(), None),
                    Err(RetireError::Conflict(_)) => ("conflict".to_owned(), None),
                    Err(RetireError::Rejected(_)) => ("rejected".to_owned(), None),
                    Err(err) => (format!("err:{err:?}"), None),
                }
            }
            "reopen" => {
                let creation = Creation::from_bytes(&unhex(creation_hex)).unwrap();
                let anchor = Anchor::from_bytes(&unhex(anchor_hex)).unwrap();
                match Reservations::reopen(&power(state), instance, &creation, &anchor) {
                    Ok(owner) => {
                        let seen = owner.observe().unwrap();
                        (
                            format!(
                                "ok:{}:{}:{}",
                                seen.revision(),
                                seen.uses().len(),
                                seen.pending().len()
                            ),
                            None,
                        )
                    }
                    Err(RetireError::Deferred(_)) => ("deferred".to_owned(), None),
                    Err(RetireError::Conflict(_)) => ("conflict".to_owned(), None),
                    Err(RetireError::Rejected(_)) => ("rejected".to_owned(), None),
                    Err(err) => (format!("err:{err:?}"), None),
                }
            }
            "lock-control" => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(state.join("reserve/control"))
                    .unwrap();
                file.try_lock().unwrap();
                ("locked".to_owned(), Some(file))
            }
            other => panic!("unknown child op: {other}"),
        }
    }

    #[test]
    #[ignore = "an independent process spawned by enrollment tests"]
    fn enroll_child() {
        let mut line = String::new();
        if io::stdin().read_line(&mut line).unwrap() == 0 {
            return;
        }
        let parts: Vec<&str> = line.trim_end_matches(['\r', '\n']).split('\t').collect();
        let [op, state, instance, creation_hex, anchor_hex] = parts[..] else {
            panic!("bad request: {line}");
        };
        let (report, held) = run_child_op(op, Path::new(state), instance, creation_hex, anchor_hex);
        let mut stdout = io::stdout();
        stdout
            .write_all(format!("enroll-child: {report}\n").as_bytes())
            .unwrap();
        stdout.flush().unwrap();
        let mut rest = String::new();
        io::stdin().read_line(&mut rest).unwrap();
        drop(held);
    }

    #[test]
    fn fresh_authority_has_no_constructor_clone_or_decode() {
        trybuild::TestCases::new().compile_fail("tests/fresh/*.rs");
    }

    fn check_failed_confirm_cases(state: &Path, p: &FilesPower) -> Vec<u8> {
        let f1 = Reservations::prepare(p, "inst").unwrap();
        let err = Reservations::enroll(
            p,
            "inst",
            Enrollment::start(f1, |_| Err(RetireError::Io("disk full".to_owned()))),
        )
        .unwrap_err();
        assert_eq!(err, RetireError::Io("disk full".to_owned()));
        assert!(listing(state).is_none());
        let f2 = Reservations::prepare(p, "inst").unwrap();
        let err = Reservations::enroll(
            p,
            "inst",
            Enrollment::start(f2, |_| Err(RetireError::Deferred("uncertain sync"))),
        )
        .unwrap_err();
        assert!(matches!(err, RetireError::Deferred(_)), "{err:?}");
        assert!(listing(state).is_none());
        let f3 = Reservations::prepare(p, "inst").unwrap();
        let err =
            Reservations::enroll(p, "inst", Enrollment::start(f3, |_| Ok(Vec::new()))).unwrap_err();
        assert!(matches!(err, RetireError::Conflict(_)), "{err:?}");
        assert!(listing(state).is_none());
        let f4 = Reservations::prepare(p, "inst").unwrap();
        let ticket4 = f4.creation().to_bytes();
        let err = Reservations::enroll(
            p,
            "inst",
            Enrollment::start(f4, |bytes| {
                let mut wrong = bytes.to_vec();
                wrong[10] ^= 1;
                Ok(wrong)
            }),
        )
        .unwrap_err();
        assert!(matches!(err, RetireError::Conflict(_)), "{err:?}");
        assert!(listing(state).is_none());
        ticket4
    }

    #[test]
    fn fresh_persistence_confirm_failure_mismatch_and_competing_intent_leave_store_unmutated() {
        let state = scratch("enroll-fresh-confirm").unwrap();
        let intent_dir = scratch("enroll-fresh-intent").unwrap();
        let intent_file = intent_dir.join("intent.bin");
        let p = power(&state);
        let ticket4 = check_failed_confirm_cases(&state, &p);
        let absent_creation = Creation::from_bytes(&ticket4).unwrap();
        let err =
            Reservations::enroll(&p, "inst", Enrollment::resume(&absent_creation)).unwrap_err();
        assert!(matches!(err, RetireError::Deferred(_)), "{err:?}");
        assert!(listing(&state).is_none());
        let winner = Reservations::prepare(&p, "inst").unwrap();
        let winner_bytes =
            persist_intent_excl(&intent_file, &winner.creation().to_bytes()).unwrap();
        let rival = Reservations::prepare(&p, "inst").unwrap();
        let rival_err = Reservations::enroll(
            &p,
            "inst",
            Enrollment::start(rival, |bytes| persist_intent_excl(&intent_file, bytes)),
        )
        .unwrap_err();
        assert!(
            matches!(rival_err, RetireError::Conflict(_)),
            "{rival_err:?}"
        );
        assert_eq!(fs::read(&intent_file).unwrap(), winner_bytes);
        assert!(listing(&state).is_none());
        let (owner, anchor) = Reservations::enroll(
            &p,
            "inst",
            Enrollment::start(winner, |_| Ok(fs::read(&intent_file).unwrap())),
        )
        .unwrap();
        assert_eq!(owner.observe().unwrap().revision(), 1);
        let loaded = Creation::from_bytes(&fs::read(&intent_file).unwrap()).unwrap();
        assert!(Reservations::reopen(&p, "inst", &loaded, &anchor).is_ok());
    }

    #[test]
    fn lost_ack_and_lost_caller_metadata_recover_byte_identical_anchor_after_cold_restart() {
        let state = scratch("enroll-lost-ack").unwrap();
        let intent_dir = scratch("enroll-lost-ack-intent").unwrap();
        let intent_file = intent_dir.join("intent.bin");
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let (owner, original_anchor) = Reservations::enroll(
            &p,
            "inst",
            Enrollment::start(fresh, |bytes| persist_intent_excl(&intent_file, bytes)),
        )
        .unwrap();
        let original_bytes = original_anchor.to_bytes();
        drop((owner, original_anchor));
        let before = listing(&state);
        let ticket_bytes = fs::read(&intent_file).unwrap();
        let creation = Creation::from_bytes(&ticket_bytes).unwrap();
        let (recovered_owner, recovered_anchor) =
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(recovered_anchor.to_bytes(), original_bytes);
        assert_eq!(listing(&state), before);
        assert_eq!(recovered_owner.observe().unwrap().revision(), 1);
        let req = format!(
            "resume\t{}\tinst\t{}\t",
            state.to_str().unwrap(),
            hex(&ticket_bytes)
        );
        let (proc, report) = spawn_child(&req);
        finish_child(proc);
        assert_eq!(report, format!("ok:1:{}", hex(&original_bytes)));
        assert_eq!(listing(&state), before);
    }

    fn assert_preserved_controls(out: &Path, reopened: &Reservations, seen0: &Observed) {
        assert!(matches!(
            reopened.try_handoff(&[reserve_in(out, "a")], "op-block"),
            Err(RetireError::Deferred(_))
        ));
        assert!(matches!(
            reopened.try_use(&[reserve_in(out, "b")], &attempt("t-block")),
            Err(RetireError::Deferred(_))
        ));
        assert!(matches!(
            reopened.clear(seen0, "t-live"),
            Err(RetireError::Conflict(_))
        ));
    }

    fn seed_multi_revision_store(
        state: &Path,
        out: &Path,
    ) -> (Reservations, Creation, Anchor, Observed) {
        for rel in ["a", "b", "c"] {
            fs::create_dir(out.join(rel)).unwrap();
        }
        let p = power(state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let creation = fresh.creation().clone();
        let (owner, anchor) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
        owner
            .extend(&[
                reserve_in(out, "a"),
                reserve_in(out, "b"),
                reserve_in(out, "c"),
            ])
            .unwrap();
        let transfer = owner
            .try_handoff(&[reserve_in(out, "c")], "op-gen")
            .unwrap();
        let seen0 = owner.observe().unwrap();
        fs::rename(out.join("c"), out.join("c-old")).unwrap();
        transfer.resolve(&seen0, Outcome::Transferred).unwrap();
        fs::create_dir(out.join("c")).unwrap();
        (owner, creation, anchor, seen0)
    }

    #[test]
    fn preserve_existing_revisions_grants_generations_uses_pending_and_inactive_slot_on_resume() {
        let state = scratch("enroll-preserve-state").unwrap();
        let out = scratch("enroll-preserve-out").unwrap();
        let (owner, creation, anchor, seen0) = seed_multi_revision_store(&state, &out);
        let p = power(&state);
        let use_a = owner
            .try_use(&[reserve_in(&out, "a")], &attempt("t-live"))
            .unwrap();
        use_a.associate("ev-1").unwrap();
        let ho_b = owner
            .try_handoff(&[reserve_in(&out, "b")], "op-live")
            .unwrap();
        let seen_before = owner.observe().unwrap();
        let rev_before = seen_before.revision();
        assert!(rev_before >= 6);
        corrupt_inactive_slot(&state);
        let files_before = listing(&state);
        let (resumed_owner, resumed_anchor) =
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)).unwrap();
        assert_eq!(resumed_anchor.to_bytes(), anchor.to_bytes());
        assert_eq!(listing(&state), files_before);
        let reopened = Reservations::reopen(&p, "inst", &creation, &anchor).unwrap();
        let seen_after = reopened.observe().unwrap();
        assert_eq!(
            (
                seen_after.revision(),
                seen_after.uses(),
                seen_after.pending()
            ),
            (rev_before, seen_before.uses(), seen_before.pending())
        );
        assert_eq!(resumed_owner.observe().unwrap().revision(), rev_before);
        assert_preserved_controls(&out, &reopened, &seen0);
        let req = format!(
            "reopen\t{}\tinst\t{}\t{}",
            state.to_str().unwrap(),
            hex(&creation.to_bytes()),
            hex(&anchor.to_bytes())
        );
        let (proc, report) = spawn_child(&req);
        finish_child(proc);
        assert_eq!(report, format!("ok:{rev_before}:1:1"));
        ho_b.resolve(&reopened.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        use_a.finish(&reopened.observe().unwrap()).unwrap();
        let use_c = reopened
            .try_use(&[reserve_in(&out, "c")], &attempt("t-c"))
            .unwrap();
        assert_eq!(reopened.observe().unwrap().uses()[0].path.generation, 1);
        use_c.finish(&reopened.observe().unwrap()).unwrap();
    }

    fn corrupt_inactive_slot(state: &Path) {
        let dir = state.join("reserve");
        let ctrl = fs::read(dir.join("control")).unwrap();
        let seal_at = ctrl.len().checked_sub(64).unwrap();
        let inactive = ["slot-0", "slot-1"]
            .into_iter()
            .map(|name| dir.join(name))
            .find(|path| {
                let d = sha256_bytes_hex(&fs::read(path).unwrap());
                !ctrl[..seal_at].windows(64).any(|w| w == d.as_bytes())
            })
            .unwrap();
        fs::write(inactive, b"interrupted-later-transaction-bytes").unwrap();
    }

    fn verify_reverse_competing_order() {
        let state_rev = scratch("enroll-race-rev").unwrap();
        let pr = power(&state_rev);
        let fa = Reservations::prepare(&pr, "inst").unwrap();
        let fb = Reservations::prepare(&pr, "inst").unwrap();
        let ca = fa.creation().clone();
        let cb = fb.creation().clone();
        let (_, anchor_b) =
            Reservations::enroll(&pr, "inst", Enrollment::start(fb, |b| Ok(b.to_vec()))).unwrap();
        let before_rev = listing(&state_rev);
        assert!(matches!(
            Reservations::enroll(&pr, "inst", Enrollment::start(fa, |b| Ok(b.to_vec()))),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::enroll(&pr, "inst", Enrollment::resume(&ca)),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state_rev), before_rev);
        let (_, rec_b) = Reservations::enroll(&pr, "inst", Enrollment::resume(&cb)).unwrap();
        assert_eq!(rec_b.to_bytes(), anchor_b.to_bytes());
    }

    #[test]
    fn concurrent_enroll_and_resume_with_competing_identities_and_held_lock() {
        let state = scratch("enroll-race").unwrap();
        let p = power(&state);
        let fresh_a = Reservations::prepare(&p, "inst").unwrap();
        let fresh_b = Reservations::prepare(&p, "inst").unwrap();
        let creation_a = fresh_a.creation().clone();
        let creation_b = fresh_b.creation().clone();
        let (_, anchor_a) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh_a, |b| Ok(b.to_vec())))
                .unwrap();
        let before = listing(&state);
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::start(fresh_b, |b| Ok(b.to_vec()))),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation_b)),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state), before);
        let lock_req = format!("lock-control\t{}\tinst\t\t", state.to_str().unwrap());
        let (locker, locked_msg) = spawn_child(&lock_req);
        assert_eq!(locked_msg, "locked");
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation_a)),
            Err(RetireError::Deferred(_))
        ));
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation_b)),
            Err(RetireError::Deferred(_))
        ));
        assert!(matches!(
            Reservations::reopen(&p, "inst", &creation_a, &anchor_a),
            Err(RetireError::Deferred(_))
        ));
        assert_eq!(listing(&state), before);
        finish_child(locker);
        let (_, recovered) =
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation_a)).unwrap();
        assert_eq!(recovered.to_bytes(), anchor_a.to_bytes());
        assert_eq!(listing(&state), before);
        verify_reverse_competing_order();
    }

    fn check_object_tamper_cases() {
        check_single_tamper("dir-perms", |d| {
            fs::set_permissions(d, Permissions::from_mode(0o755)).unwrap();
        });
        check_single_tamper("control-perms", |d| {
            fs::set_permissions(d.join("control"), Permissions::from_mode(0o644)).unwrap();
        });
        check_single_tamper("slot0-perms", |d| {
            fs::set_permissions(d.join("slot-0"), Permissions::from_mode(0o644)).unwrap();
        });
        check_single_tamper("slot1-perms", |d| {
            fs::set_permissions(d.join("slot-1"), Permissions::from_mode(0o644)).unwrap();
        });
        check_single_tamper("hard-link", |d| {
            fs::hard_link(d.join("slot-0"), d.join("alias")).unwrap();
        });
        check_single_tamper("symlink-slot", |d| {
            fs::rename(d.join("slot-1"), d.join("real-slot-1")).unwrap();
            symlink(d.join("real-slot-1"), d.join("slot-1")).unwrap();
        });
    }

    #[test]
    fn tampered_objects_permissions_links_symlinks_selector_nonce_and_digest_fail_closed() {
        check_object_tamper_cases();
        check_single_tamper("substituted-slot0", |d| {
            let old = fs::metadata(d.join("slot-0")).unwrap().ino();
            fs::write(d.join("copy"), fs::read(d.join("slot-0")).unwrap()).unwrap();
            fs::set_permissions(d.join("copy"), Permissions::from_mode(0o600)).unwrap();
            fs::rename(d.join("copy"), d.join("slot-0")).unwrap();
            assert_ne!(fs::metadata(d.join("slot-0")).unwrap().ino(), old);
        });
        check_single_tamper("substituted-control", |d| {
            let old = fs::metadata(d.join("control")).unwrap().ino();
            fs::write(d.join("copy"), fs::read(d.join("control")).unwrap()).unwrap();
            fs::set_permissions(d.join("copy"), Permissions::from_mode(0o600)).unwrap();
            fs::rename(d.join("copy"), d.join("control")).unwrap();
            assert_ne!(fs::metadata(d.join("control")).unwrap().ino(), old);
        });
        check_single_tamper("torn-slot0-digest", |d| {
            let mut bytes = fs::read(d.join("slot-0")).unwrap();
            bytes[10] ^= 1;
            fs::write(d.join("slot-0"), bytes).unwrap();
        });
        check_single_tamper("flipped-selector", |d| {
            let mut ctrl = fs::read(d.join("control")).unwrap();
            let seal_at = ctrl.len().checked_sub(64).unwrap();
            let active_at = 8_usize
                .saturating_add(33)
                .saturating_add(8)
                .saturating_add(64);
            ctrl[active_at] = 1;
            let (body, tail) = ctrl.split_at_mut(seal_at);
            tail.copy_from_slice(sha256_bytes_hex(body).as_bytes());
            fs::write(d.join("control"), ctrl).unwrap();
        });
        check_single_tamper("mutated-nonce", |d| {
            let mut ctrl = fs::read(d.join("control")).unwrap();
            let seal_at = ctrl.len().checked_sub(64).unwrap();
            let nonce_at = 8_usize.saturating_add(33).saturating_add(8);
            ctrl[nonce_at] = if ctrl[nonce_at] == b'0' { b'1' } else { b'0' };
            let (body, tail) = ctrl.split_at_mut(seal_at);
            tail.copy_from_slice(sha256_bytes_hex(body).as_bytes());
            fs::write(d.join("control"), ctrl).unwrap();
        });
    }

    fn check_single_tamper(name: &str, mutate: impl FnOnce(&Path)) {
        let state = scratch(&format!("enroll-tamper-{name}")).unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let creation = fresh.creation().clone();
        let (_, anchor) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
        assert!(Reservations::reopen(&p, "inst", &creation, &anchor).is_ok());
        mutate(&state.join("reserve"));
        let before = listing(&state);
        let resumed = Reservations::enroll(&p, "inst", Enrollment::resume(&creation));
        assert!(
            matches!(
                resumed,
                Err(RetireError::Rejected(_) | RetireError::Conflict(_))
            ),
            "{name} resume: {resumed:?}"
        );
        let reopened = Reservations::reopen(&p, "inst", &creation, &anchor);
        assert!(
            matches!(
                reopened,
                Err(RetireError::Rejected(_) | RetireError::Conflict(_))
            ),
            "{name} reopen: {reopened:?}"
        );
        assert_eq!(listing(&state), before, "{name} mutated state");
    }

    #[test]
    fn bind_foreign_instance_is_rejected_on_start_resume_and_reopen() {
        let state = scratch("enroll-bind-inst").unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst-a").unwrap();
        let creation = fresh.creation().clone();
        let wrong_start =
            Reservations::enroll(&p, "inst-b", Enrollment::start(fresh, |b| Ok(b.to_vec())));
        assert!(matches!(wrong_start, Err(RetireError::Conflict(_))));
        assert!(listing(&state).is_none());
        let fresh2 = Reservations::prepare(&p, "inst-a").unwrap();
        let creation2 = fresh2.creation().clone();
        let (_, anchor) =
            Reservations::enroll(&p, "inst-a", Enrollment::start(fresh2, |b| Ok(b.to_vec())))
                .unwrap();
        let before = listing(&state);
        assert!(matches!(
            Reservations::enroll(&p, "inst-b", Enrollment::resume(&creation2)),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::reopen(&p, "inst-b", &creation2, &anchor),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::reopen(&p, "inst-a", &creation, &anchor),
            Err(RetireError::Conflict(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&p, "inst-a", &creation2, &anchor).is_ok());
    }

    #[test]
    fn bind_different_grant_spelling_canonical_and_missing_root_are_checked() {
        let state = scratch("enroll-bind-grant").unwrap();
        let alias_dir = scratch("enroll-bind-alias").unwrap();
        let other = scratch("enroll-bind-other").unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst-a").unwrap();
        let creation = fresh.creation().clone();
        let (_, anchor) =
            Reservations::enroll(&p, "inst-a", Enrollment::start(fresh, |b| Ok(b.to_vec())))
                .unwrap();
        let before = listing(&state);
        assert!(matches!(
            Reservations::enroll(&power(&other), "inst-a", Enrollment::resume(&creation)),
            Err(RetireError::Conflict(_))
        ));
        assert!(matches!(
            Reservations::reopen(&power(&other), "inst-a", &creation, &anchor),
            Err(RetireError::Conflict(_))
        ));
        let trailing = format!("{}/", state.to_str().unwrap());
        let trailing_power = power(Path::new(&trailing));
        assert!(matches!(
            Reservations::enroll(&trailing_power, "inst-a", Enrollment::resume(&creation)),
            Err(RetireError::Invalid(_))
        ));
        assert!(matches!(
            Reservations::reopen(&trailing_power, "inst-a", &creation, &anchor),
            Err(RetireError::Invalid(_))
        ));
        let missing = alias_dir.join("absent-root");
        assert!(matches!(
            Reservations::prepare(&power(&missing), "inst-a"),
            Err(RetireError::Deferred(_))
        ));
        assert!(matches!(
            Reservations::reopen(&power(&missing), "inst-a", &creation, &anchor),
            Err(RetireError::Deferred(_))
        ));
        let link = alias_dir.join("link");
        symlink(&state, &link).unwrap();
        assert!(matches!(
            Reservations::reopen(&power(&link), "inst-a", &creation, &anchor),
            Err(RetireError::Rejected(_))
        ));
        assert_eq!(listing(&state), before);
        assert!(Reservations::reopen(&p, "inst-a", &creation, &anchor).is_ok());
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
    fn bind_copied_store_and_absent_established_store_fail_closed() {
        let state = scratch("enroll-bind-copy").unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let creation = fresh.creation().clone();
        let (_, anchor) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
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
        assert!(matches!(
            Reservations::enroll(&p, "inst", Enrollment::resume(&creation)),
            Err(RetireError::Deferred(_))
        ));
        assert!(!orig.exists());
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

    fn assert_rejected_codec(creation_raw: &[u8], anchor_raw: &[u8]) {
        assert!(matches!(
            Creation::from_bytes(creation_raw),
            Err(RetireError::Rejected(_))
        ));
        assert!(matches!(
            Anchor::from_bytes(anchor_raw),
            Err(RetireError::Rejected(_))
        ));
    }

    fn enroll_codec_sample(tag: &str) -> (Scratch, String, Reservations, Creation, Anchor) {
        let state = scratch(tag).unwrap();
        let p = power(&state);
        let fresh = Reservations::prepare(&p, "inst").unwrap();
        let creation = fresh.creation().clone();
        let fresh_dbg = format!("{fresh:?}");
        let (owner, anchor) =
            Reservations::enroll(&p, "inst", Enrollment::start(fresh, |b| Ok(b.to_vec()))).unwrap();
        (state, fresh_dbg, owner, creation, anchor)
    }

    fn swap_magic(raw: &[u8], old_magic: &str, new_magic: &str) -> Vec<u8> {
        let body = &raw[..raw.len().checked_sub(64).unwrap()];
        let old_prefix_len = 8_usize.checked_add(old_magic.len()).unwrap();
        let mut out = Vec::new();
        push_text(&mut out, new_magic);
        out.extend_from_slice(&body[old_prefix_len..]);
        seal_record(&out)
    }

    #[test]
    fn bind_codec_rejects_unknown_version() {
        let (_s, _dbg, _o, creation, anchor) = enroll_codec_sample("enroll-bind-ver");
        let bad_c = swap_magic(
            &creation.to_bytes(),
            "telar.reserve.creation/1",
            "telar.reserve.creation/9",
        );
        let bad_a = swap_magic(
            &anchor.to_bytes(),
            "telar.reserve.anchor/2",
            "telar.reserve.anchor/9",
        );
        assert_rejected_codec(&bad_c, &bad_a);
    }

    #[test]
    fn bind_codec_rejects_bad_seal() {
        let (_s, _dbg, _o, creation, anchor) = enroll_codec_sample("enroll-bind-seal");
        let (mut bad_c, mut bad_a) = (creation.to_bytes(), anchor.to_bytes());
        let c_seal = bad_c.len().checked_sub(1).unwrap();
        let a_seal = bad_a.len().checked_sub(1).unwrap();
        bad_c[c_seal] ^= 1;
        bad_a[a_seal] ^= 1;
        assert_rejected_codec(&bad_c, &bad_a);
    }

    #[test]
    fn bind_codec_rejects_trailing_bytes() {
        let (_s, _dbg, _o, creation, anchor) = enroll_codec_sample("enroll-bind-trail");
        let (creation_bytes, anchor_bytes) = (creation.to_bytes(), anchor.to_bytes());
        let c_body = creation_bytes.len().checked_sub(64).unwrap();
        let a_body = anchor_bytes.len().checked_sub(64).unwrap();
        let mut trail_c = creation_bytes[..c_body].to_vec();
        let mut trail_a = anchor_bytes[..a_body].to_vec();
        trail_c.extend_from_slice(&42_u64.to_le_bytes());
        trail_a.extend_from_slice(&42_u64.to_le_bytes());
        assert_rejected_codec(&seal_record(&trail_c), &seal_record(&trail_a));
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
    fn bind_codec_rejects_oversized_records_and_redacts_opaque_bytes() {
        let (_s, fresh_dbg, owner, creation, anchor) = enroll_codec_sample("enroll-bind-size");
        assert_rejected_codec(&vec![0_u8; 9000], &vec![0_u8; 9000]);
        let creation_bytes = creation.to_bytes();
        let anchor_bytes = anchor.to_bytes();
        assert_rejected_codec(
            &oversized_instance_record(&creation_bytes, "telar.reserve.creation/1"),
            &oversized_instance_record(&anchor_bytes, "telar.reserve.anchor/2"),
        );
        let c_body = creation_bytes.len().checked_sub(64).unwrap();
        let a_body = anchor_bytes.len().checked_sub(64).unwrap();
        let observed = owner.observe().unwrap();
        let resume_mode = Enrollment::resume(&creation);
        let all_dbg =
            format!("{fresh_dbg} {creation:?} {anchor:?} {owner:?} {observed:?} {resume_mode:?}");
        let seed_start = creation_bytes.len().checked_sub(96).unwrap();
        let seed_hex = hex(&creation_bytes[seed_start..c_body]);
        let anchor_tail = hex(&anchor_bytes[a_body..]);
        assert!(
            !all_dbg.contains(&seed_hex),
            "leaked creation seed in debug: {all_dbg}"
        );
        assert!(
            !all_dbg.contains(&anchor_tail),
            "leaked anchor seal in debug: {all_dbg}"
        );
    }
}
