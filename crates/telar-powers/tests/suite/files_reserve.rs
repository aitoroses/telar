#[cfg(test)]
mod tests {
    use std::env;
    use std::fmt::{Debug, Write as _};
    use std::fs::{self, File, TryLockError};
    use std::io::{self, Write};
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::{Path, PathBuf};
    use std::{slice, str};
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::{
        Anchor, Attempt, Binding, Creation, Enrollment, FilesPower, Outcome, Pending, Reservations,
        Reserve, RetireError,
    };
    use telar_powers::process::{GrantedStdioProcess, ProcessPower};
    use telar_scratch::{Scratch, scratch};

    const CHILD: &str = "files_reserve::tests::reservation_child";

    struct Fixture {
        out: Scratch,
        state: Scratch,
        owner: Reservations,
        creation: Creation,
        anchor: Anchor,
    }

    struct Child {
        process: GrantedStdioProcess,
        report: String,
    }

    fn power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn reserve_in(out: &Path, relative: &str, key: &str) -> Reserve {
        Reserve {
            out: power(out),
            key: key.to_owned(),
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
        let pairs = text.as_bytes().chunks(2);
        let pair = |p: &[u8]| u8::from_str_radix(str::from_utf8(p).unwrap(), 16).unwrap();
        pairs.map(pair).collect()
    }

    fn boxed<T: Debug + 'static>(guard: T) -> Box<dyn Debug> {
        Box::new(guard)
    }

    fn deferred<T>(result: &Result<T, RetireError>) -> bool {
        matches!(result, Err(RetireError::Deferred(_)))
    }

    fn rejected<T>(result: &Result<T, RetireError>) -> bool {
        matches!(result, Err(RetireError::Rejected(_)))
    }

    impl Fixture {
        fn new(name: &str, paths: &[&str]) -> Self {
            fixture_with_dirs(name, &[], paths)
        }

        fn set(&self, paths: &[&str]) -> Vec<Reserve> {
            paths
                .iter()
                .map(|p| reserve_in(&self.out, p, "k1"))
                .collect()
        }

        fn reopened(&self) -> Reservations {
            Reservations::reopen(&power(&self.state), "inst", &self.creation, &self.anchor).unwrap()
        }

        fn locks(&self) -> Vec<(String, u64)> {
            let dir = fs::read_dir(self.state.join("reserve")).unwrap();
            let mut locks: Vec<_> = dir
                .map(|entry| entry.unwrap())
                .filter(|entry| entry.file_name().to_str().unwrap().starts_with("path-"))
                .map(|entry| {
                    let name = entry.file_name().into_string().unwrap();
                    (name, entry.metadata().unwrap().ino())
                })
                .collect();
            locks.sort();
            locks
        }

        fn lock(&self, relative: &str) -> File {
            let root = self.out.to_str().unwrap().to_ascii_lowercase();
            let key = format!("{root}\0{}", relative.to_ascii_lowercase());
            let name = format!("path-{}", sha256_bytes_hex(key.as_bytes()));
            File::open(self.state.join("reserve").join(name)).unwrap()
        }

        fn free(&self, relative: &str) -> bool {
            match self.lock(relative).try_lock() {
                Ok(()) => true,
                Err(TryLockError::WouldBlock) => false,
                Err(TryLockError::Error(err)) => panic!("{err}"),
            }
        }

        fn shareable(&self, relative: &str) -> bool {
            self.lock(relative).try_lock_shared().is_ok()
        }

        fn spawn(&self, op: &str, paths: &[&str], id: &str) -> Child {
            let exe = env::current_exe().unwrap().to_str().unwrap().to_owned();
            let args: Vec<String> = [CHILD, "--exact", "--ignored", "--nocapture"]
                .map(str::to_owned)
                .to_vec();
            let allowed = AllowedCommand::new(exe.clone(), args.clone()).unwrap();
            let kind = PowerKind::Process {
                allowed_execs: vec![allowed],
            };
            let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
            let mut process = ProcessPower::from_grant(grant)
                .unwrap()
                .spawn_stdio(&exe, &args)
                .unwrap();
            let fields = [
                self.state.to_str().unwrap(),
                &hex(&self.creation.to_bytes()),
                &hex(&self.anchor.to_bytes()),
                self.out.to_str().unwrap(),
                op,
                &paths.join(","),
                id,
            ];
            process.write_line(&fields.join("\t")).unwrap();
            let report = report(&mut process);
            Child { process, report }
        }

        fn snapshot(&self, payload_path: &Path) -> StateSnap {
            let seen = self.owner.observe().unwrap();
            let mut files: Vec<FileSnap> = fs::read_dir(self.state.join("reserve"))
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    let name = entry.file_name().into_string().unwrap();
                    let ino = entry.metadata().unwrap().ino();
                    let bytes = fs::read(entry.path()).unwrap();
                    (name, ino, bytes)
                })
                .collect();
            files.sort();
            StateSnap {
                revision: seen.revision(),
                uses: seen.uses().to_vec(),
                pending: seen.pending().to_vec(),
                files,
                payload: fs::read(payload_path).unwrap(),
            }
        }
    }

    fn report(process: &mut GrantedStdioProcess) -> String {
        loop {
            let line = process.read_line().unwrap().unwrap();
            if let Some(report) = line.strip_prefix("reservation: ") {
                return report.to_owned();
            }
        }
    }

    impl Child {
        fn exit(self) {
            assert_eq!(self.process.close_stdin_and_wait().unwrap().exit_code(), 0);
        }

        fn kill(mut self) {
            assert!(self.process.terminate_group());
        }
    }

    #[test]
    #[ignore = "an independent process that the reservation tests spawn"]
    fn reservation_child() {
        let mut line = String::new();
        if io::stdin().read_line(&mut line).unwrap() == 0 {
            return;
        }
        let fields: Vec<&str> = line.trim_end().split('\t').collect();
        let [state, creation, anchor, out, op, paths, id] = fields[..] else {
            panic!("bad child request: {line}");
        };
        let creation = Creation::from_bytes(&unhex(creation)).unwrap();
        let anchor = Anchor::from_bytes(&unhex(anchor)).unwrap();
        let owner =
            Reservations::reopen(&power(Path::new(state)), "inst", &creation, &anchor).unwrap();
        let set: Vec<Reserve> = paths
            .split(',')
            .map(|p| reserve_in(Path::new(out), p, "k1"))
            .collect();
        let held: Result<Box<dyn Debug>, RetireError> = match op {
            "use" => owner.try_use(&set, &attempt(id)).map(boxed),
            _ => owner.try_handoff(&set, id).map(boxed),
        };
        let report = match &held {
            Ok(_) => "held".to_owned(),
            Err(RetireError::Deferred(_)) => "deferred".to_owned(),
            Err(err) => format!("error {err:?}"),
        };
        let mut stdout = io::stdout();
        stdout
            .write_all(format!("reservation: {report}\n").as_bytes())
            .unwrap();
        stdout.flush().unwrap();
        let mut rest = String::new();
        io::stdin().read_line(&mut rest).unwrap();
        drop(held);
    }

    #[test]
    fn independent_users_share_a_path_and_a_handoff_waits_for_every_cleared_binding() {
        let fx = fixture_with_dirs("reserve-share", &["a"], &["a"]);
        let theirs = fx.spawn("use", &["a"], "t2");
        assert_eq!(theirs.report, "held");
        assert_eq!((fx.free("a"), fx.shareable("a")), (false, true));
        let mine = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        assert_eq!(fx.spawn("handoff", &["a"], "op1").report, "deferred");
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        theirs.kill();
        drop(mine);
        assert!(fx.free("a"));
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        let seen = fx.reopened().observe().unwrap();
        let attempts: Vec<_> = seen.uses().iter().map(|b| b.attempt.as_str()).collect();
        assert_eq!(attempts, ["t1", "t2"]);
        fx.owner.clear(&seen, "t1").unwrap();
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        fx.owner.clear(&fx.owner.observe().unwrap(), "t2").unwrap();
        let handoff = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        assert!(!fx.shareable("a"));
        assert_eq!(fx.spawn("use", &["a"], "t3").report, "deferred");
        handoff
            .resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        fx.spawn("use", &["a"], "t3").exit();
        let seen = fx.owner.observe().unwrap();
        assert_eq!(seen.uses()[0].path.generation, 0);
    }

    #[test]
    fn a_set_is_taken_all_or_none_in_canonical_order() {
        let fx = fixture_with_dirs("reserve-order", &["a", "b", "c"], &["a", "b", "c"]);
        let blocker = fx.spawn("handoff", &["c"], "op-c");
        assert_eq!(blocker.report, "held");
        let before = fx.owner.observe().unwrap();
        assert!(deferred(
            &fx.owner.try_use(&fx.set(&["c", "a"]), &attempt("t1"))
        ));
        assert!(deferred(
            &fx.owner.try_handoff(&fx.set(&["c", "b"]), "op-cb")
        ));
        let after = fx.owner.observe().unwrap();
        assert_eq!(
            (after.uses(), after.pending()),
            (before.uses(), before.pending())
        );
        let free = fx.spawn("handoff", &["b", "a"], "op-ab");
        assert_eq!(free.report, "held");
        free.exit();
        assert_eq!(fx.spawn("use", &["c"], "t2").report, "deferred");
        blocker.kill();
        assert!(deferred(&fx.owner.try_use(&fx.set(&["c"]), &attempt("t2"))));
        let seen = fx.owner.observe().unwrap();
        let names: Vec<_> = seen
            .pending()
            .iter()
            .map(|p| p.operation.as_str())
            .collect();
        assert_eq!(names, ["op-ab", "op-c"]);
        assert_eq!(seen.pending()[0].paths.len(), 2);
    }

    #[test]
    fn a_set_whose_last_lock_is_held_elsewhere_unwinds_every_earlier_lock() {
        let fx = fixture_with_dirs("reserve-unwind", &["a", "b", "c"], &["a", "b", "c"]);
        let outside = fx.lock("c");
        outside.try_lock().unwrap();
        let before = fx.owner.observe().unwrap();
        for (op, order) in [("use", ["c", "a"]), ("handoff", ["a", "c"])] {
            let child = fx.spawn(op, &order, "x1");
            assert_eq!(child.report, "deferred", "{op}");
            assert!(fx.free("a"), "{op} kept a lock while alive");
            child.exit();
            let mine = fx.owner.try_use(&fx.set(&order), &attempt("x2"));
            assert!(deferred(&mine), "{mine:?}");
            assert!(fx.free("a"));
        }
        let after = fx.owner.observe().unwrap();
        assert_eq!(
            (after.revision(), after.uses(), after.pending()),
            (before.revision(), before.uses(), before.pending())
        );
        drop(outside);
        let child = fx.spawn("handoff", &["a", "c"], "op1");
        assert_eq!(child.report, "held");
        assert_eq!((fx.shareable("a"), fx.shareable("c")), (false, false));
        child.exit();
    }

    #[test]
    fn a_changed_key_still_meets_the_older_obligation() {
        let fx = Fixture::new("reserve-key", &["a"]);
        drop(fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap());
        let renamed = [reserve_in(&fx.out, "a", "k2")];
        assert!(deferred(&fx.owner.try_handoff(&renamed, "op1")));
        let shared = fx.owner.try_use(&renamed, &attempt("t2")).unwrap();
        drop(shared);
        let seen = fx.owner.observe().unwrap();
        let keys: Vec<_> = seen.uses().iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, ["k1", "k2"]);
        assert_eq!(fx.locks().len(), 1);
    }

    #[test]
    fn only_an_exact_fresh_observation_releases_an_attempt() {
        let fx = Fixture::new("reserve-clear", &["a", "b"]);
        let first = fx
            .owner
            .try_use(&fx.set(&["a", "b"]), &attempt("t1"))
            .unwrap();
        let again = fx.owner.try_use(&fx.set(&["b"]), &attempt("t1"));
        assert!(matches!(again, Err(RetireError::Conflict(_))));
        first.associate("pid:1").unwrap();
        assert!(matches!(
            first.associate("pid:2"),
            Err(RetireError::Conflict(_))
        ));
        let stale = fx.owner.observe().unwrap();
        drop(fx.owner.try_use(&fx.set(&["a"]), &attempt("t2")).unwrap());
        assert!(matches!(
            fx.owner.clear(&stale, "t1"),
            Err(RetireError::Conflict(_))
        ));
        let seen = fx.owner.observe().unwrap();
        assert!(rejected(&fx.owner.clear(&seen, "t9")));
        let evidence: Vec<_> = seen.uses().iter().map(|b| b.evidence.as_str()).collect();
        assert_eq!(evidence, ["pid:1", "pid:1", ""]);
        first.finish(&seen).unwrap();
        let left = fx.owner.observe().unwrap();
        let attempts: Vec<_> = left.uses().iter().map(|b| b.attempt.as_str()).collect();
        assert_eq!(attempts, ["t2"]);
    }

    #[test]
    fn a_pending_handoff_survives_its_process_until_resolved() {
        let fx = Fixture::new("reserve-pending", &["cache/a"]);
        let leaf = fx.out.join("cache/a");
        fs::create_dir_all(&leaf).unwrap();
        drop(
            fx.owner
                .try_use(&fx.set(&["cache/a"]), &attempt("t0"))
                .unwrap(),
        );
        fx.owner.clear(&fx.owner.observe().unwrap(), "t0").unwrap();
        fx.spawn("handoff", &["cache/a"], "op1").kill();
        assert!(deferred(
            &fx.owner.try_use(&fx.set(&["cache/a"]), &attempt("t1"))
        ));
        assert!(deferred(
            &fx.owner.try_handoff(&fx.set(&["cache/a"]), "op2")
        ));
        let seen = fx.reopened().observe().unwrap();
        fs::rename(&leaf, fx.out.join("detached")).unwrap();
        assert!(matches!(
            fx.owner.resolve(&seen, "op1", Outcome::Aborted),
            Err(RetireError::Conflict(_))
        ));
        assert!(rejected(&fx.owner.resolve(
            &seen,
            "op9",
            Outcome::Transferred
        )));
        fx.owner
            .resolve(&seen, "op1", Outcome::Transferred)
            .unwrap();
        assert!(matches!(
            fx.owner.resolve(&seen, "op1", Outcome::Transferred),
            Err(RetireError::Conflict(_))
        ));
        fs::create_dir_all(&leaf).unwrap();
        drop(
            fx.owner
                .try_use(&fx.set(&["cache/a"]), &attempt("t1"))
                .unwrap(),
        );
        let seen = fx.owner.observe().unwrap();
        assert_eq!(seen.uses()[0].path.generation, 1);
        assert_eq!(seen.pending(), &[]);
    }

    #[test]
    fn a_missing_leaf_is_bound_when_created_and_a_replaced_leaf_is_refused() {
        let fx = Fixture::new("reserve-leaf", &["cache/a"]);
        let leaf = fx.out.join("cache/a");
        drop(
            fx.owner
                .try_use(&fx.set(&["cache/a"]), &attempt("t1"))
                .unwrap(),
        );
        fx.owner.clear(&fx.owner.observe().unwrap(), "t1").unwrap();
        fs::create_dir_all(&leaf).unwrap();
        drop(
            fx.owner
                .try_use(&fx.set(&["cache/a"]), &attempt("t2"))
                .unwrap(),
        );
        fs::rename(&leaf, fx.out.join("old")).unwrap();
        fs::create_dir(&leaf).unwrap();
        let replaced = fx.owner.try_use(&fx.set(&["cache/a"]), &attempt("t3"));
        assert!(matches!(replaced, Err(RetireError::Conflict(_))));
        fs::remove_dir(&leaf).unwrap();
        fs::rename(fx.out.join("old"), &leaf).unwrap();
        assert!(
            fx.owner
                .try_use(&fx.set(&["cache/a"]), &attempt("t3"))
                .is_ok()
        );
    }

    #[test]
    fn aliases_overlaps_and_the_private_state_are_never_enrolled() {
        let fx = Fixture::new("reserve-alias", &["target", "x/y"]);
        let before = fx.locks();
        let nested = scratch("reserve-alias-nested").unwrap();
        fs::create_dir_all(fx.out.join("x/y/z")).unwrap();
        symlink(fx.out.join("x"), fx.out.join("link")).unwrap();
        fs::create_dir(fx.state.join("reserve/inner")).unwrap();
        let refused = [
            reserve_in(&fx.out, "Target", "k1"),
            reserve_in(&fx.out, "x", "k1"),
            reserve_in(&fx.out, "x/y/z", "k1"),
            reserve_in(&fx.out.join("x"), "y", "k1"),
            reserve_in(&fx.out, "link/q", "k1"),
            reserve_in(&fx.state, "reserve", "k1"),
            reserve_in(&fx.state.join("reserve/inner"), "x", "k1"),
            reserve_in(
                fx.state.parent().unwrap(),
                fx.state.file_name().unwrap().to_str().unwrap(),
                "k1",
            ),
        ];
        for item in refused {
            let result = fx.owner.extend(slice::from_ref(&item));
            assert!(rejected(&result), "{}", item.relative);
        }
        for bad in ["../x", "a//b", "./a", "a/", "{seat}"] {
            let result = fx.owner.extend(&fx.set(&[bad]));
            assert!(matches!(result, Err(RetireError::Invalid(_))), "{bad}");
        }
        assert!(matches!(
            fx.owner.extend(&fx.set(&["d", "d"])),
            Err(RetireError::Invalid(_))
        ));
        assert_eq!(fx.locks(), before);
        let alias = fx.owner.try_use(&fx.set(&["TARGET"]), &attempt("t1"));
        assert!(rejected(&alias));
        assert!(rejected(
            &fx.owner.try_use(&fx.set(&["other"]), &attempt("t1"))
        ));
        fx.owner
            .extend(&[reserve_in(&nested, "target", "k1")])
            .unwrap();
        fx.owner.extend(&fx.set(&["target", "sibling"])).unwrap();
        assert_eq!(fx.locks().len(), 4);
    }

    #[test]
    fn a_replaced_lock_or_moved_root_blocks_admission() {
        let fx = Fixture::new("reserve-replaced", &["a"]);
        let holder = fx.spawn("use", &["a"], "t1");
        let (name, _) = fx.locks().remove(0);
        let lock = fx.state.join("reserve").join(&name);
        fs::copy(&lock, fx.state.join("reserve/fresh")).unwrap();
        fs::rename(fx.state.join("reserve/fresh"), &lock).unwrap();
        assert!(rejected(&fx.owner.try_use(&fx.set(&["a"]), &attempt("t2"))));
        holder.exit();
        let moved = Fixture::new("reserve-moved", &["a"]);
        let saved: PathBuf = moved.out.with_extension("saved");
        fs::rename(&*moved.out, &saved).unwrap();
        fs::create_dir(&*moved.out).unwrap();
        let swapped = moved.owner.try_use(&moved.set(&["a"]), &attempt("t1"));
        assert!(matches!(swapped, Err(RetireError::Conflict(_))));
        fs::remove_dir(&*moved.out).unwrap();
        fs::rename(&saved, &*moved.out).unwrap();
    }

    #[test]
    fn empty_requests_touch_nothing() {
        let fx = Fixture::new("reserve-empty", &["a"]);
        fs::rename(fx.state.join("reserve"), fx.state.join("moved")).unwrap();
        let guard = fx.owner.try_use(&[], &attempt("t1")).unwrap();
        let handoff = fx.owner.try_handoff(&[], "op1").unwrap();
        fx.owner.extend(&[]).unwrap();
        drop((guard, handoff));
        assert!(!fx.state.join("reserve").exists());
        fs::rename(fx.state.join("moved"), fx.state.join("reserve")).unwrap();
        assert_eq!(fx.owner.observe().unwrap().uses(), &[]);
        assert_eq!(fx.locks().len(), 1);
    }

    type FileSnap = (String, u64, Vec<u8>);

    #[derive(Debug, PartialEq, Eq)]
    struct StateSnap {
        revision: u64,
        uses: Vec<Binding>,
        pending: Vec<Pending>,
        files: Vec<FileSnap>,
        payload: Vec<u8>,
    }

    fn fixture_with_dirs(name: &str, create: &[&str], enroll: &[&str]) -> Fixture {
        let out = scratch(&format!("{name}-out")).unwrap();
        for rel in create {
            fs::create_dir_all(out.join(rel)).unwrap();
        }
        let state = scratch(&format!("{name}-state")).unwrap();
        let root = power(&state);
        let fresh = Reservations::prepare(&root, "inst").unwrap();
        let creation = fresh.creation().clone();
        let mode = Enrollment::start(fresh, |bytes| Ok(bytes.to_vec()));
        let (owner, anchor) = Reservations::enroll(&root, "inst", mode).unwrap();
        let fx = Fixture {
            out,
            state,
            owner,
            creation,
            anchor,
        };
        fx.owner.extend(&fx.set(enroll)).unwrap();
        fx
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

    fn progress_sibling(fx: &Fixture, rel: &str, id: &str) {
        let u = fx.owner.try_use(&fx.set(&[rel]), &attempt(id)).unwrap();
        u.finish(&fx.owner.observe().unwrap()).unwrap();
        let h = fx.owner.try_handoff(&fx.set(&[rel]), id).unwrap();
        h.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
    }

    #[test]
    fn rename_into_absent_destination_refuses_handoff() {
        let fx = fixture_with_dirs("reserve-rename-use", &["a", "a0"], &["a", "a0", "b"]);
        fs::write(fx.out.join("a/payload.txt"), b"live-cache").unwrap();
        let use_a = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op0")));
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b"));
        let payload = fx.out.join("b/payload.txt");
        let before = fx.snapshot(&payload);
        assert_eq!(before.uses[0].path.generation, 0);
        let reopened = fx.reopened();
        let handoff = reopened.try_handoff(&fx.set(&["b"]), "op1");
        assert!(
            rejected(&handoff),
            "try_handoff(b) should fail: {handoff:?}"
        );
        assert_eq!(fx.snapshot(&payload), before);
        assert_eq!(
            (fx.free("a"), fx.shareable("a"), fx.free("b")),
            (false, true, true)
        );
        assert!(rejected(
            &reopened.try_handoff(&fx.set(&["a0", "b"]), "op2")
        ));
        assert_eq!(fx.snapshot(&payload), before);
        assert_eq!(
            (fx.free("a"), fx.shareable("a"), fx.free("a0"), fx.free("b")),
            (false, true, true, true)
        );
        drop((dir_fd, use_a));
    }

    #[test]
    fn rename_with_live_handoff_refuses_use() {
        let fx = fixture_with_dirs("reserve-rename-handoff", &["a", "a0"], &["a", "a0", "b"]);
        fs::write(fx.out.join("a/payload.txt"), b"handoff-cache").unwrap();
        let handoff_a = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        assert!(deferred(&fx.owner.try_use(&fx.set(&["a"]), &attempt("t0"))));
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b"));
        let payload = fx.out.join("b/payload.txt");
        let before = fx.snapshot(&payload);
        assert_eq!(before.pending[0].paths[0].generation, 0);
        let reopened = fx.reopened();
        let use_b = reopened.try_use(&fx.set(&["b"]), &attempt("t1"));
        assert!(rejected(&use_b), "try_use(b) should fail: {use_b:?}");
        assert_eq!(fx.snapshot(&payload), before);
        assert_eq!(
            (fx.free("a"), fx.shareable("a"), fx.free("b")),
            (false, false, true)
        );
        assert!(rejected(
            &reopened.try_use(&fx.set(&["a0", "b"]), &attempt("t2"))
        ));
        assert_eq!(fx.snapshot(&payload), before);
        assert_eq!(
            (fx.free("a"), fx.shareable("a"), fx.free("a0"), fx.free("b")),
            (false, false, true, true)
        );
        drop((dir_fd, handoff_a));
    }

    fn verify_restore_use() {
        let fx = fixture_with_dirs("reserve-restore-use", &["a", "sib"], &["a", "b", "sib"]);
        let use_a = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b"));
        assert!(rejected(&fx.reopened().try_handoff(&fx.set(&["b"]), "op1")));
        progress_sibling(&fx, "sib", "sib-u");
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        let seen = fx.owner.observe().unwrap();
        use_a.finish(&seen).unwrap();
        let h = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        h.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    fn verify_restore_handoff() {
        let fx = fixture_with_dirs("reserve-restore-ho", &["a", "sib"], &["a", "b", "sib"]);
        let handoff_a = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b"));
        assert!(rejected(
            &fx.reopened().try_use(&fx.set(&["b"]), &attempt("t1"))
        ));
        progress_sibling(&fx, "sib", "sib-h");
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_use(&fx.set(&["a"]), &attempt("t1"))));
        let seen = fx.owner.observe().unwrap();
        handoff_a.resolve(&seen, Outcome::Aborted).unwrap();
        let u = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        u.finish(&fx.owner.observe().unwrap()).unwrap();
        drop(dir_fd);
    }

    fn verify_restore_changed_key_and_crash() {
        let fx = fixture_with_dirs("reserve-restore-crash", &["a"], &["a", "b"]);
        let u = fx
            .owner
            .try_use(&[reserve_in(&fx.out, "a", "k1")], &attempt("t1"))
            .unwrap();
        fs::rename(fx.out.join("a"), fx.out.join("b")).unwrap();
        let k2_b = [reserve_in(&fx.out, "b", "k2")];
        assert!(rejected(&fx.reopened().try_handoff(&k2_b, "op1")));
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        let k2_a = [reserve_in(&fx.out, "a", "k2")];
        assert!(deferred(&fx.owner.try_handoff(&k2_a, "op1")));
        u.finish(&fx.owner.observe().unwrap()).unwrap();
        let h = fx.owner.try_handoff(&k2_a, "op1").unwrap();
        h.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        fx.spawn("use", &["a"], "t-crash").kill();
        fs::rename(fx.out.join("a"), fx.out.join("b")).unwrap();
        assert!(rejected(&fx.reopened().try_handoff(&k2_b, "op2")));
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_handoff(&k2_a, "op2")));
        fx.owner
            .clear(&fx.owner.observe().unwrap(), "t-crash")
            .unwrap();
        let h2 = fx.owner.try_handoff(&k2_a, "op2").unwrap();
        h2.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        fx.spawn("handoff", &["a"], "op-crash").kill();
        fs::rename(fx.out.join("a"), fx.out.join("b")).unwrap();
        assert!(rejected(&fx.reopened().try_use(&k2_b, &attempt("t2"))));
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_use(&k2_a, &attempt("t2"))));
        fx.owner
            .resolve(&fx.owner.observe().unwrap(), "op-crash", Outcome::Aborted)
            .unwrap();
        fx.owner
            .try_use(&k2_a, &attempt("t2"))
            .unwrap()
            .finish(&fx.owner.observe().unwrap())
            .unwrap();
    }

    #[test]
    fn restore_after_refusal_then_reacquire() {
        verify_restore_use();
        verify_restore_handoff();
        verify_restore_changed_key_and_crash();
    }

    fn verify_subtree_crossings() {
        let fx = fixture_with_dirs("reserve-cross-above", &["a"], &["a", "p/sub"]);
        let use_a = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        fs::rename(fx.out.join("a"), fx.out.join("p")).unwrap();
        assert!(rejected(
            &fx.reopened().try_handoff(&fx.set(&["p/sub"]), "op1")
        ));
        fs::create_dir(fx.out.join("p/sub")).unwrap();
        assert!(rejected(
            &fx.reopened().try_handoff(&fx.set(&["p/sub"]), "op1")
        ));
        fs::remove_dir(fx.out.join("p/sub")).unwrap();
        fs::rename(fx.out.join("p"), fx.out.join("a")).unwrap();
        use_a.finish(&fx.owner.observe().unwrap()).unwrap();
        let parent = fixture_with_dirs("reserve-cross-parent", &["dir/a"], &["dir/a", "cand"]);
        let use_d = parent
            .owner
            .try_use(&parent.set(&["dir/a"]), &attempt("t1"))
            .unwrap();
        fs::rename(parent.out.join("dir"), parent.out.join("cand")).unwrap();
        assert!(rejected(
            &parent.reopened().try_handoff(&parent.set(&["cand"]), "op1")
        ));
        fs::rename(parent.out.join("cand"), parent.out.join("dir")).unwrap();
        use_d.finish(&parent.owner.observe().unwrap()).unwrap();
    }

    fn verify_multikey_and_late_alias() {
        let fx = fixture_with_dirs("reserve-cross-mk", &["a", "c"], &["a", "b", "c"]);
        let use_a = fx
            .owner
            .try_use(&[reserve_in(&fx.out, "a", "k1")], &attempt("t1"))
            .unwrap();
        fs::rename(fx.out.join("a"), fx.out.join("b")).unwrap();
        let batch = [
            reserve_in(&fx.out, "c", "k-c"),
            reserve_in(&fx.out, "b", "k-b"),
        ];
        assert!(rejected(&fx.reopened().try_handoff(&batch, "op-mk")));
        assert_eq!((fx.free("c"), fx.free("b")), (true, true));
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        use_a.finish(&fx.owner.observe().unwrap()).unwrap();
        let late = fixture_with_dirs("reserve-cross-late", &["a"], &["a", "b"]);
        let ua = late
            .owner
            .try_use(&late.set(&["a"]), &attempt("ta"))
            .unwrap();
        let ub = late
            .owner
            .try_use(&late.set(&["b"]), &attempt("tb"))
            .unwrap();
        fs::rename(late.out.join("a"), late.out.join("b")).unwrap();
        assert!(rejected(&ub.associate("ev-b")));
        let mid = late.owner.observe().unwrap();
        assert_eq!(
            mid.uses()
                .iter()
                .find(|b| b.attempt == "tb")
                .unwrap()
                .evidence,
            ""
        );
        assert!(rejected(&ub.finish(&mid)));
        let after = late.owner.observe().unwrap();
        assert!(after.uses().iter().any(|b| b.attempt == "tb"));
        fs::rename(late.out.join("b"), late.out.join("a")).unwrap();
        ua.finish(&late.owner.observe().unwrap()).unwrap();
        late.owner
            .clear(&late.owner.observe().unwrap(), "tb")
            .unwrap();
    }

    fn verify_shared_ancestors_and_transfer() {
        let fx = fixture_with_dirs(
            "reserve-disjoint",
            &["shared/a", "shared/b", "shared/nested/c"],
            &["shared/a", "shared/b", "shared/nested/c", "shared/d"],
        );
        let ua = fx
            .owner
            .try_use(&fx.set(&["shared/a"]), &attempt("ta"))
            .unwrap();
        let hb = fx
            .owner
            .try_handoff(&fx.set(&["shared/b"]), "op-b")
            .unwrap();
        let uc = fx
            .owner
            .try_use(&fx.set(&["shared/nested/c"]), &attempt("tc"))
            .unwrap();
        assert_eq!(fx.reopened().observe().unwrap().uses().len(), 2);
        let detached = fx.out.join("detached");
        fs::rename(fx.out.join("shared/b"), &detached).unwrap();
        let seen = fx.reopened().observe().unwrap();
        hb.resolve(&seen, Outcome::Transferred).unwrap();
        fs::create_dir(fx.out.join("shared/b")).unwrap();
        let ub = fx
            .owner
            .try_use(&fx.set(&["shared/b"]), &attempt("tb"))
            .unwrap();
        let after = fx.owner.observe().unwrap();
        let gen_b = after
            .uses()
            .iter()
            .find(|b| b.attempt == "tb")
            .unwrap()
            .path
            .generation;
        assert_eq!(gen_b, 1);
        fs::rename(&detached, fx.out.join("shared/d")).unwrap();
        let ud = fx
            .owner
            .try_use(&fx.set(&["shared/d"]), &attempt("td"))
            .unwrap();
        for guard in [ua, uc, ub, ud] {
            guard.finish(&fx.owner.observe().unwrap()).unwrap();
        }
    }

    fn replace_once(buf: &mut [u8], needle: &[u8], replacement: &[u8]) {
        let pos = buf
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("needle not found");
        let end = pos.checked_add(replacement.len()).unwrap();
        buf[pos..end].copy_from_slice(replacement);
    }

    fn verify_inconsistent_snapshot_reopen() {
        let fx = fixture_with_dirs("reserve-bad-snap", &["a", "b"], &["a", "b"]);
        let ino_a = fs::metadata(fx.out.join("a")).unwrap().ino().to_le_bytes();
        let ino_b = fs::metadata(fx.out.join("b")).unwrap().ino().to_le_bytes();
        let dir = fx.state.join("reserve");
        let mut control = fs::read(dir.join("control")).unwrap();
        let c_seal = control.len().checked_sub(64).unwrap();
        let slot_path = ["slot-0", "slot-1"]
            .into_iter()
            .map(|n| dir.join(n))
            .find(|p| {
                let d = sha256_bytes_hex(&fs::read(p).unwrap());
                control[..c_seal].windows(64).any(|w| w == d.as_bytes())
            })
            .unwrap();
        let mut slot = fs::read(&slot_path).unwrap();
        let old_digest = sha256_bytes_hex(&slot);
        let s_seal = slot.len().checked_sub(64).unwrap();
        let (s_body, s_tail) = slot.split_at_mut(s_seal);
        replace_once(s_body, &ino_b, &ino_a);
        s_tail.copy_from_slice(sha256_bytes_hex(s_body).as_bytes());
        fs::write(&slot_path, &slot).unwrap();
        let new_digest = sha256_bytes_hex(&slot);
        let (c_body, c_tail) = control.split_at_mut(c_seal);
        replace_once(c_body, old_digest.as_bytes(), new_digest.as_bytes());
        c_tail.copy_from_slice(sha256_bytes_hex(c_body).as_bytes());
        fs::write(dir.join("control"), &control).unwrap();
        let res = Reservations::reopen(&power(&fx.state), "inst", &fx.creation, &fx.anchor);
        assert!(rejected(&res));
    }

    #[test]
    fn crossing_and_disjoint_cases() {
        verify_subtree_crossings();
        verify_multikey_and_late_alias();
        verify_shared_ancestors_and_transfer();
        verify_inconsistent_snapshot_reopen();
    }

    fn assert_unchanged_and_free(fx: &Fixture, payload: &Path, before: &StateSnap, mode: &str) {
        assert_eq!(&fx.snapshot(payload), before);
        assert_eq!(
            (fx.free("a"), fx.shareable("a"), fx.free("a0"), fx.free("b")),
            (false, mode == "use", true, true)
        );
    }

    fn verify_moved_inside_use_direction() {
        let fx = fixture_with_dirs(
            "reserve-in-use",
            &["a", "b", "sib"],
            &["a", "a0", "b", "sib"],
        );
        fs::write(fx.out.join("a/payload.txt"), b"inside-use").unwrap();
        let use_a = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b/inside"));
        let payload = fx.out.join("b/inside/payload.txt");
        let before = fx.snapshot(&payload);
        let reopened = fx.reopened();
        assert!(deferred(&reopened.try_handoff(&fx.set(&["b"]), "op1")));
        assert!(deferred(
            &reopened.try_handoff(&fx.set(&["a0", "b"]), "op2")
        ));
        assert_unchanged_and_free(&fx, &payload, &before, "use");
        progress_sibling(&fx, "sib", "sib-in-u");
        fs::rename(fx.out.join("b/inside"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        use_a.finish(&fx.owner.observe().unwrap()).unwrap();
        let h_a = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        let h_b = fx.owner.try_handoff(&fx.set(&["b"]), "op2").unwrap();
        h_a.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        h_b.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    fn verify_moved_inside_handoff_direction() {
        let fx = fixture_with_dirs(
            "reserve-in-ho",
            &["a", "b", "sib"],
            &["a", "a0", "b", "sib"],
        );
        fs::write(fx.out.join("a/payload.txt"), b"inside-ho").unwrap();
        let ho_a = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b/inside"));
        let payload = fx.out.join("b/inside/payload.txt");
        let before = fx.snapshot(&payload);
        let reopened = fx.reopened();
        assert!(deferred(&reopened.try_use(&fx.set(&["b"]), &attempt("t1"))));
        assert!(deferred(
            &reopened.try_use(&fx.set(&["a0", "b"]), &attempt("t2"))
        ));
        assert_unchanged_and_free(&fx, &payload, &before, "handoff");
        progress_sibling(&fx, "sib", "sib-in-h");
        fs::rename(fx.out.join("b/inside"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_use(&fx.set(&["a"]), &attempt("t1"))));
        ho_a.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        for (rel, id) in [("a", "t1"), ("b", "t2")] {
            let u = fx.owner.try_use(&fx.set(&[rel]), &attempt(id)).unwrap();
            u.finish(&fx.owner.observe().unwrap()).unwrap();
        }
        drop(dir_fd);
    }

    #[test]
    fn moved_leaf_inside_enrolled_sibling_refuses_conflicting_guard() {
        verify_moved_inside_use_direction();
        verify_moved_inside_handoff_direction();
    }

    fn verify_unestablished_move(name: &str, mode: &str) {
        let fx = fixture_with_dirs(name, &[], &["a", "a0", "b"]);
        let use_a = fx.owner.try_use(&fx.set(&["a"]), &attempt("t1")).unwrap();
        fs::create_dir(fx.out.join("a")).unwrap();
        fs::write(fx.out.join("a/payload.txt"), mode.as_bytes()).unwrap();
        if mode == "extend" {
            fx.owner.extend(&fx.set(&["a"])).unwrap();
        }
        let dir_fd = rename_and_pin(&fx.out.join("a"), &fx.out.join("b"));
        let payload = fx.out.join("b/payload.txt");
        let before = fx.snapshot(&payload);
        let reopened = fx.reopened();
        let ho = reopened.try_handoff(&fx.set(&["b"]), "op1");
        let batch = reopened.try_handoff(&fx.set(&["a0", "b"]), "op2");
        assert!(deferred(&ho) && deferred(&batch), "{ho:?} {batch:?}");
        assert_unchanged_and_free(&fx, &payload, &before, "use");
        fs::rename(fx.out.join("b"), fx.out.join("a")).unwrap();
        assert!(deferred(&fx.owner.try_handoff(&fx.set(&["a"]), "op1")));
        use_a.finish(&fx.owner.observe().unwrap()).unwrap();
        let h = fx.owner.try_handoff(&fx.set(&["a"]), "op1").unwrap();
        h.resolve(&fx.owner.observe().unwrap(), Outcome::Aborted)
            .unwrap();
        drop(dir_fd);
    }

    #[test]
    fn unestablished_live_leaf_created_and_moved_refuses_handoff() {
        verify_unestablished_move("reserve-unest-imm", "immediate");
        verify_unestablished_move("reserve-unest-ext", "extend");
    }
}
