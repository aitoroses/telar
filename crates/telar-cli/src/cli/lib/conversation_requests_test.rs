use core::cell::RefCell;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::cli::lib) enum Step {
    Report,
    Publish,
    Ack,
    Remove,
}

type FaultHook = Box<dyn FnMut(Step, &Path, &str, usize) -> Result<(), String>>;

thread_local! {
    static FAULT: RefCell<Option<FaultHook>> = const { RefCell::new(None) };
}

pub(super) fn hit(step: Step, state_dir: &Path, seat: &str, index: usize) -> Result<(), String> {
    let hook = FAULT.with_borrow_mut(Option::take);
    let Some(mut f) = hook else {
        return Ok(());
    };
    let res = f(step, state_dir, seat, index);
    FAULT.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(f);
        }
    });
    res
}

pub(in crate::cli::lib) struct FaultGuard;

impl FaultGuard {
    pub(in crate::cli::lib) fn arm(
        hook: impl FnMut(Step, &Path, &str, usize) -> Result<(), String> + 'static,
    ) -> Self {
        FAULT.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
        Self
    }
}

impl Drop for FaultGuard {
    fn drop(&mut self) {
        FAULT.with_borrow_mut(|slot| *slot = None);
    }
}

#[cfg(test)]
mod tests {
    use super::{FaultGuard, Step};
    use crate::cli::lib::conversation_auth::Binding;
    use crate::cli::lib::conversation_requests::{
        ConversationRequests, DIR, Invalidation, REPORTS_DIR, Reason, Receipt, Target, blocked,
        refusal_note, report_name,
    };
    use core::cell::RefCell;
    use serde_json::{Value, json};
    use std::fs::{self, Permissions};
    use std::io::{self, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{canonicalize_json, sha256_hex};
    use telar_powers::files::{DurableFault, DurablePoint};
    use telar_scratch::{Scratch, TemporaryMode, scratch};

    const SEAT: &str = "s-000001";
    const SIBLING: &str = "s-000002";
    const TEXT: &str = "secret operator intervention text";

    struct Fixture {
        _root: Scratch,
        state: PathBuf,
        req: ConversationRequests,
    }

    fn fixture(tag: &str) -> Fixture {
        let root = scratch(tag).unwrap();
        let state = root.join("state/telar/demo");
        fs::create_dir_all(&state).unwrap();
        let req = ConversationRequests::open(&state, "demo");
        Fixture {
            _root: root,
            state,
            req,
        }
    }

    fn binding(seat: &str) -> Binding {
        Binding {
            instance: String::from("demo"),
            surface: String::from("demo/surface/chat/1"),
            seat: seat.to_owned(),
            generation: String::from("gen-1"),
        }
    }

    fn target() -> Target {
        Target::new("acp@acct-a", "sess-1", "auth-1")
    }

    fn report_files(state: &Path) -> Vec<String> {
        let dir = state.join(REPORTS_DIR);
        if !dir.exists() {
            return Vec::new();
        }
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn read_report(state: &Path, seat: &str, index: usize) -> String {
        let path = state.join(REPORTS_DIR).join(report_name(seat, index));
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file() && meta.nlink() == 1);
        assert_eq!(meta.mode() & 0o777, 0o600);
        fs::read_to_string(path).unwrap()
    }

    fn assert_seat_blocked(f: &Fixture, b: &Binding, id: &str) {
        assert!(
            f.req
                .status(b, id)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert!(
            f.req
                .candidate(SEAT)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert!(
            f.req
                .close(SEAT)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
    }

    fn assert_sibling_ok(f: &Fixture) {
        let sib = binding(SIBLING);
        assert_eq!(
            f.req.submit(&sib, "sib-1", &target(), "ok"),
            Ok(Receipt::Pending)
        );
        assert_eq!(f.req.status(&sib, "sib-1"), Ok(Some(Receipt::Pending)));
    }

    fn assert_blocked_seat_local(f: &Fixture, b: &Binding, at: Step) {
        assert_eq!(f.req.reserved(SEAT), Ok(true));
        let keep = FaultGuard::arm(move |step, _, seat, _| {
            if step == at && seat == SEAT {
                return Err(blocked(seat, "still failing"));
            }
            Ok(())
        });
        assert_seat_blocked(f, b, "r1");
        assert_sibling_ok(f);
        drop(keep);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ReportsAccess {
        Writable,
        ReadOnly,
    }

    fn check_recovered(f: &Fixture, b: &Binding, access: ReportsAccess) {
        let restarted = ConversationRequests::open(&f.state, "demo");
        let mut recover_err = Vec::new();
        let ro_reports = (access == ReportsAccess::ReadOnly)
            .then(|| TemporaryMode::set(&f.state.join(REPORTS_DIR), 0o500).unwrap());
        restarted
            .resume_refusals(SEAT, Some(&mut recover_err))
            .unwrap();
        drop(ro_reports);
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
        let body = read_report(&f.state, SEAT, 0);
        assert_eq!(body, format!("{}\n", refusal_note(SEAT, Reason::Revoked)));
        assert!(!body.contains(TEXT) && !body.contains("r1"));
        assert_eq!(
            restarted.status(b, "r1"),
            Ok(Some(Receipt::Refused(Reason::Revoked)))
        );
        assert_eq!(restarted.reserved(SEAT), Ok(false));
        let mut second_err = Vec::new();
        restarted
            .resume_refusals(SEAT, Some(&mut second_err))
            .unwrap();
        assert_eq!(second_err, b"");
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
    }

    fn check_boundary_fault(tag: &str, at: Step) {
        let f = fixture(tag);
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let mut fired = false;
        let guard = FaultGuard::arm(move |step, _, seat, index| {
            if step != at || seat != SEAT || fired {
                return Ok(());
            }
            assert_eq!(index, 0);
            fired = true;
            Err(blocked(seat, "injected fault"))
        });
        let mut err = Vec::new();
        let res = f
            .req
            .refuse_pending_with(SEAT, Invalidation::Revoked, Some(&mut err));
        assert!(res.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")));
        let raw = fs::read_to_string(f.state.join(DIR).join(format!("{SEAT}.json"))).unwrap();
        assert!(!raw.contains(TEXT), "{raw}");
        assert_blocked_seat_local(&f, &b, at);
        drop(guard);
        let access = if at == Step::Ack {
            ReportsAccess::ReadOnly
        } else {
            ReportsAccess::Writable
        };
        check_recovered(&f, &b, access);
    }

    fn check_report_durable_fault(tag: &str, point: DurablePoint) {
        let f = fixture(tag);
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let report = f.state.join(REPORTS_DIR).join(report_name(SEAT, 0));
        let path = match point {
            DurablePoint::DirSync => f.state.join(REPORTS_DIR),
            DurablePoint::FileSync | DurablePoint::Persist => report.clone(),
        };
        let fault = DurableFault::arm(point, &path);
        let mut err = Vec::new();
        let res = f
            .req
            .refuse_pending_with(SEAT, Invalidation::Revoked, Some(&mut err));
        assert!(res.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")));
        assert_eq!(report.exists(), point == DurablePoint::DirSync);
        let raw = fs::read_to_string(f.state.join(DIR).join(format!("{SEAT}.json"))).unwrap();
        assert!(raw.contains("\"refusing\"") && !raw.contains(TEXT), "{raw}");
        assert_eq!(f.req.reserved(SEAT), Ok(true));
        assert_seat_blocked(&f, &b, "r1");
        assert_sibling_ok(&f);
        drop(fault);
        let access = if point == DurablePoint::DirSync {
            ReportsAccess::ReadOnly
        } else {
            ReportsAccess::Writable
        };
        check_recovered(&f, &b, access);
    }

    fn check_ack_durable_fault(tag: &str, point: DurablePoint) {
        let f = fixture(tag);
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let jpath = f.state.join(DIR).join(format!("{SEAT}.json"));
        let fault_path = match point {
            DurablePoint::DirSync => f.state.join(DIR),
            DurablePoint::FileSync | DurablePoint::Persist => jpath.clone(),
        };
        let held_fault: RefCell<Option<DurableFault>> = RefCell::new(None);
        let arm = FaultGuard::arm(move |step, _, seat, _| {
            if step == Step::Ack && seat == SEAT && held_fault.borrow().is_none() {
                *held_fault.borrow_mut() = Some(DurableFault::arm(point, &fault_path));
            }
            Ok(())
        });
        let mut err = Vec::new();
        let res = f
            .req
            .refuse_pending_with(SEAT, Invalidation::Revoked, Some(&mut err));
        assert!(res.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")));
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
        let raw = fs::read_to_string(&jpath).unwrap();
        let expected_state = match point {
            DurablePoint::DirSync => "\"refused\"",
            DurablePoint::FileSync | DurablePoint::Persist => "\"refusing\"",
        };
        assert!(raw.contains(expected_state) && !raw.contains(TEXT), "{raw}");
        match point {
            DurablePoint::FileSync | DurablePoint::DirSync => assert!(
                f.req
                    .reserved(SEAT)
                    .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
            ),
            DurablePoint::Persist => assert_eq!(f.req.reserved(SEAT), Ok(true)),
        }
        assert_seat_blocked(&f, &b, "r1");
        if point != DurablePoint::DirSync {
            assert_sibling_ok(&f);
        }
        drop(arm);
        check_recovered(&f, &b, ReportsAccess::ReadOnly);
    }

    #[test]
    fn conversation_requests_refusal_report_fault_at_every_commit_boundary_recovers_once() {
        check_boundary_fault("req-fault-before-report", Step::Report);
        check_boundary_fault("req-fault-before-publish", Step::Publish);
        check_boundary_fault("req-fault-before-ack", Step::Ack);
    }

    #[test]
    fn conversation_requests_refusal_report_publish_file_sync_persist_and_dir_sync_faults() {
        check_report_durable_fault("req-fault-report-file-sync", DurablePoint::FileSync);
        check_report_durable_fault("req-fault-report-persist", DurablePoint::Persist);
        check_report_durable_fault("req-fault-report-dir-sync", DurablePoint::DirSync);
    }

    #[test]
    fn conversation_requests_refusal_ack_file_sync_persist_and_dir_sync_faults() {
        check_ack_durable_fault("req-fault-ack-file-sync", DurablePoint::FileSync);
        check_ack_durable_fault("req-fault-ack-persist", DurablePoint::Persist);
        check_ack_durable_fault("req-fault-ack-dir-sync", DurablePoint::DirSync);
    }

    #[test]
    fn conversation_requests_refusal_report_first_dir_parent_sync_and_staging_faults() {
        let f = fixture("req-fault-parent-sync");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let parent_fault = RefCell::new(None);
        let arm = FaultGuard::arm(move |step, state, seat, _| {
            if step == Step::Publish && seat == SEAT && parent_fault.borrow().is_none() {
                *parent_fault.borrow_mut() = Some(DurableFault::arm(DurablePoint::DirSync, state));
            }
            Ok(())
        });
        assert!(
            f.req
                .refuse_pending(SEAT, Reason::SessionChanged)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert!(f.state.join(REPORTS_DIR).is_dir());
        assert_eq!(report_files(&f.state), Vec::<String>::new());
        assert!(
            f.req
                .status(&b, "r1")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(arm);
        let ro_dir = TemporaryMode::set(&f.state.join(REPORTS_DIR), 0o500).unwrap();
        assert!(
            f.req
                .status(&b, "r1")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(ro_dir);
        let restarted = ConversationRequests::open(&f.state, "demo");
        assert_eq!(
            restarted.status(&b, "r1"),
            Ok(Some(Receipt::Refused(Reason::SessionChanged)))
        );
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
        assert_eq!(
            read_report(&f.state, SEAT, 0),
            format!("{}\n", refusal_note(SEAT, Reason::SessionChanged))
        );
    }

    #[test]
    fn conversation_requests_refusal_report_rejects_mismatched_and_unsafe_destinations() {
        let f = fixture("req-fault-dest");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let reports = f.state.join(REPORTS_DIR);
        fs::create_dir_all(&reports).unwrap();
        fs::set_permissions(&reports, Permissions::from_mode(0o700)).unwrap();
        let target_file = reports.join(report_name(SEAT, 0));
        fs::write(&target_file, "wrong refusal content\n").unwrap();
        fs::set_permissions(&target_file, Permissions::from_mode(0o600)).unwrap();
        assert!(
            f.req
                .refuse_pending(SEAT, Reason::Revoked)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert_eq!(
            fs::read_to_string(&target_file).unwrap(),
            "wrong refusal content\n"
        );
        fs::remove_file(&target_file).unwrap();
        symlink(f.state.join("missing"), &target_file).unwrap();
        assert!(
            f.req
                .status(&b, "r1")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        fs::remove_file(&target_file).unwrap();
        let staged = reports.join(format!(".{}.crash", report_name(SEAT, 0)));
        fs::write(&staged, "partial").unwrap();
        fs::set_permissions(&staged, Permissions::from_mode(0o600)).unwrap();
        let restarted = ConversationRequests::open(&f.state, "demo");
        assert_eq!(
            restarted.status(&b, "r1"),
            Ok(Some(Receipt::Refused(Reason::Revoked)))
        );
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
    }

    #[test]
    fn conversation_requests_refusal_report_two_same_reason_and_invalid_combinations() {
        let f = fixture("req-fault-same-reason");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let mut fired = false;
        let arm = FaultGuard::arm(move |step, _, seat, _| {
            if step == Step::Ack && seat == SEAT && !fired {
                fired = true;
                return Err(blocked(seat, "interrupted before ack"));
            }
            Ok(())
        });
        assert!(
            f.req
                .submit(&b, "r2", &target(), "second")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(arm);
        let restarted = ConversationRequests::open(&f.state, "demo");
        assert_eq!(
            restarted.submit(&b, "r2", &target(), "second"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
        assert_eq!(
            restarted.submit(&b, "r3", &target(), "third"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
        assert_eq!(
            report_files(&f.state),
            vec![report_name(SEAT, 1), report_name(SEAT, 2)]
        );
        for idx in [1, 2] {
            assert_eq!(
                read_report(&f.state, SEAT, idx),
                format!("{}\n", refusal_note(SEAT, Reason::SecondPending))
            );
        }
        let jpath = f.state.join(DIR).join(format!("{SEAT}.json"));
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&jpath).unwrap()).unwrap();
        doc["body"]["requests"][1]["state"] = json!({ "refusing": { "reason": "revoked" } });
        doc["checksum"] = json!(sha256_hex(&canonicalize_json(&doc["body"]).unwrap()));
        fs::write(&jpath, doc.to_string()).unwrap();
        assert!(
            restarted
                .status(&b, "r1")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
    }

    #[test]
    fn conversation_requests_refusal_report_ended_seat_interrupted_remove_and_reappearing() {
        let f = fixture("req-fault-ended");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let mut fired = false;
        let arm = FaultGuard::arm(move |step, _, seat, _| {
            if step == Step::Remove && seat == SEAT && !fired {
                fired = true;
                return Err(blocked(seat, "interrupted before remove"));
            }
            Ok(())
        });
        let mut err = Vec::new();
        assert!(
            f.req
                .end(SEAT, &mut err)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(arm);
        let jpath = f.state.join(DIR).join(format!("{SEAT}.json"));
        let saved_journal = fs::read(&jpath).unwrap();
        f.req.end(SEAT, &mut Vec::new()).unwrap();
        assert!(!jpath.exists());
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
        assert_eq!(
            read_report(&f.state, SEAT, 0),
            format!("{}\n", refusal_note(SEAT, Reason::SeatEnded))
        );
        fs::write(&jpath, &saved_journal).unwrap();
        fs::set_permissions(&jpath, Permissions::from_mode(0o600)).unwrap();
        f.req.end(SEAT, &mut Vec::new()).unwrap();
        assert!(!jpath.exists());
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
    }

    struct PartialWriter(usize);

    impl Write for PartialWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "short"));
            }
            let n = buf.len().min(self.0);
            self.0 = self.0.saturating_sub(n);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
        }
    }

    #[test]
    fn conversation_requests_refusal_report_partial_and_zero_locator_streams_still_commit() {
        let f = fixture("req-fault-partial-stream");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let mut short = PartialWriter(5);
        assert_eq!(
            f.req
                .refuse_pending_with(SEAT, Invalidation::Revoked, Some(&mut short)),
            Ok(true)
        );
        assert_eq!(
            f.req.status(&b, "r1"),
            Ok(Some(Receipt::Refused(Reason::Revoked)))
        );
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 0)]);
        assert_eq!(
            read_report(&f.state, SEAT, 0),
            format!("{}\n", refusal_note(SEAT, Reason::Revoked))
        );
        assert_eq!(
            f.req.submit(&b, "r2", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let mut healthy = Vec::new();
        assert_eq!(
            f.req
                .refuse_pending_with(SEAT, Invalidation::SessionChanged, Some(&mut healthy)),
            Ok(true)
        );
        let locator = String::from_utf8(healthy).unwrap();
        assert!(locator.contains(REPORTS_DIR), "{locator}");
        assert!(!locator.contains("session changed"), "{locator}");
        assert!(
            !locator.contains("conversation request is refused"),
            "{locator}"
        );
        assert!(
            !locator.contains(TEXT) && !locator.contains("r2"),
            "{locator}"
        );
    }

    #[test]
    fn conversation_requests_refuse_pending_rejects_admission_only_reasons_without_poisoning() {
        let f = fixture("req-fault-admission-reason");
        let b = binding(SEAT);
        assert_eq!(
            f.req.submit(&b, "r1", &target(), TEXT),
            Ok(Receipt::Pending)
        );
        let report_fault = DurableFault::arm(
            DurablePoint::FileSync,
            &f.state.join(REPORTS_DIR).join(report_name(SEAT, 0)),
        );
        for reason in [Reason::SecondPending, Reason::Held] {
            let err = f.req.refuse_pending(SEAT, reason).unwrap_err();
            assert!(err.starts_with("REFUSED:"), "{reason:?}: {err}");
        }
        drop(report_fault);
        let restarted = ConversationRequests::open(&f.state, "demo");
        assert_eq!(restarted.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        assert_eq!(
            restarted.candidate(SEAT).unwrap().map(|c| c.text),
            Some(String::from(TEXT))
        );
        assert_eq!(report_files(&f.state), Vec::<String>::new());
        let second_fault = DurableFault::arm(
            DurablePoint::FileSync,
            &f.state.join(REPORTS_DIR).join(report_name(SEAT, 1)),
        );
        assert!(
            restarted
                .submit(&b, "r2", &target(), "second")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(second_fault);
        let recovered = ConversationRequests::open(&f.state, "demo");
        assert_eq!(
            recovered.submit(&b, "r2", &target(), "second"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
        assert_eq!(recovered.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        assert_eq!(
            recovered.candidate(SEAT).unwrap().map(|c| c.text),
            Some(String::from(TEXT))
        );
        assert_eq!(report_files(&f.state), vec![report_name(SEAT, 1)]);
        assert_eq!(
            read_report(&f.state, SEAT, 1),
            format!("{}\n", refusal_note(SEAT, Reason::SecondPending))
        );
    }
}
