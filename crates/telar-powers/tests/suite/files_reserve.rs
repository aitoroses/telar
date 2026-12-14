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
        Anchor, Attempt, FilesPower, Outcome, Reservations, Reserve, RetireError,
    };
    use telar_powers::process::{GrantedStdioProcess, ProcessPower};
    use telar_scratch::{Scratch, scratch};

    const CHILD: &str = "files_reserve::tests::reservation_child";

    struct Fixture {
        out: Scratch,
        state: Scratch,
        owner: Reservations,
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
            let out = scratch(&format!("{name}-out")).unwrap();
            let state = scratch(&format!("{name}-state")).unwrap();
            let (owner, anchor) = Reservations::enroll(&power(&state), "inst").unwrap();
            let fx = Self {
                out,
                state,
                owner,
                anchor,
            };
            fx.owner.extend(&fx.set(paths)).unwrap();
            fx
        }

        fn set(&self, paths: &[&str]) -> Vec<Reserve> {
            paths
                .iter()
                .map(|p| reserve_in(&self.out, p, "k1"))
                .collect()
        }

        fn reopened(&self) -> Reservations {
            Reservations::reopen(&power(&self.state), &self.anchor).unwrap()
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
        let [state, anchor, out, op, paths, id] = fields[..] else {
            panic!("bad child request: {line}");
        };
        let anchor = Anchor::from_bytes(&unhex(anchor)).unwrap();
        let owner = Reservations::reopen(&power(Path::new(state)), &anchor).unwrap();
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
        let fx = Fixture::new("reserve-share", &["a"]);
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
        let fx = Fixture::new("reserve-order", &["a", "b", "c"]);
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
        let fx = Fixture::new("reserve-unwind", &["a", "b", "c"]);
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
}
