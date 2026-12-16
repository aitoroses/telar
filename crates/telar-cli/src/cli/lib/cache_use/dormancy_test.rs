#[cfg(test)]
mod tests {
    use super::super::super::configuration::{ConfigFailure, admitted_config_with};
    use super::super::super::host_runner::sweep_ended_seats;
    use super::super::super::host_runner::turn_identity::is_seat_ended_in_trail;
    use super::super::super::release::CachePolicy as ReleaseCachePolicy;
    use super::super::super::seat_state::guard_seat_in;
    use super::super::fixture_test::fixture::{
        Fixture, decl_shared, expect_admitted, handoff_req, observe_count, shared_req, target,
    };
    use super::super::{
        CachePolicy, CheckedInstallation, ControlledSources, DeferReason, DenyReason,
        EnrollOutcome, HandoffAction, ObservedConsumers, PolicyDecision, PolicyObserver,
        UnprotectedWriterDomain, WriterBinding, WriterDomain, WriterPin,
    };
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn empty_declaration_performs_zero_guard_and_observer_work() {
        let mut fx = Fixture::new("cache-use-empty-decl", &[]);
        let sid = fx.add_active_seat();
        let (locked, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let (dir, name) = (fx.home.state_dir.clone(), sid.as_str().to_owned());
        let (l_bg, r_bg) = (Arc::clone(&locked), Arc::clone(&release));
        let holder = thread::spawn(move || {
            let _guard = guard_seat_in(&dir, &name).unwrap();
            l_bg.wait();
            r_bg.wait();
        });
        locked.wait();

        let calls = AtomicUsize::new(0);
        let base_obs = fx.clean_consumers();
        let obs = observe_count(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            base_obs.clone()
        });
        let sreq = shared_req(vec![target("telar/shared")], sid.as_str(), "att-e", "l-e");
        let hreq = handoff_req(vec![target("telar/shared")], "op-empty");
        assert!(matches!(
            fx.policy().enroll(&[], &[], &obs),
            EnrollOutcome::EmptyPass
        ));
        assert!(matches!(
            fx.policy().reconcile(&[], &obs),
            PolicyDecision::EmptyPass
        ));
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs),
            PolicyDecision::EmptyPass
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::EmptyPass
        ));
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::EmptyPass
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!fx.home.state_dir.join("reserve").exists());
        assert!(!fx.home.state_dir.join("retire").exists());
        assert!(!fx.home.state_dir.join("cache-use").exists());
        assert!(!fx.home.state_dir.join("cache-use-enrollment.lock").exists());

        release.wait();
        holder.join().unwrap();
    }

    #[test]
    fn empty_declaration_with_unknown_or_corrupt_metadata_never_returns_empty_pass() {
        let fx = Fixture::new("cache-use-empty-unknown-meta", &[]);
        let meta_dir = fx.home.state_dir.join("cache-use");
        fs::create_dir_all(&meta_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&meta_dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let meta_file = meta_dir.join("enrollment.json");
        fs::write(&meta_file, b"{corrupt").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&meta_file, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let obs = fx.observer(fx.clean_consumers());
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
        assert!(matches!(
            fx.policy().reconcile(&[], &obs),
            PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
        assert!(matches!(
            fx.policy().enroll(&[], &[], &obs),
            EnrollOutcome::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
    }

    #[test]
    fn empty_declaration_missing_u2_metadata_over_established_u1_store_defers_via_prepare() {
        let mut fx = Fixture::new(
            "cache-use-empty-missing-u2-over-u1",
            &[decl_shared("telar/a")],
        );
        fx.create_tagged_dir("cache", "telar/a");
        fx.enroll_clean(&[target("telar/a")]);
        fs::remove_dir_all(fx.home.state_dir.join("cache-use")).unwrap();
        fx.set_declarations(&[]);

        let obs = fx.observer(fx.clean_consumers());
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
        assert!(matches!(
            fx.policy().reconcile(&[], &obs),
            PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
        assert!(!fx.home.state_dir.join("cache-use").exists());
    }

    #[test]
    fn dormant_inactive_configuration_refusal_precedes_persistence() {
        let dir = telar_scratch::scratch("cache-use-inactive-config").unwrap();
        let cfg_dir = dir.join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(
            cfg_dir.join("inst.ts"),
            concat!(
                "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step } from \"telar/spec\";\n",
                "const worker = role(\"worker\", { view: \"all\" });\n",
                "const ops = defineClass(\"ops\", { authorized: [worker] });\n",
                "const empty = contract(\"empty\", {});\n",
                "const root = protocol(\"p\", { data: fields({}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"go\", { from: \"open\", to: \"done\", needs: [answer(worker, empty)] })] });\n",
                "export const demo = defineInstallation({ name: \"demo\", spec: () => installation({ name: \"demo\", roles: [worker], classes: [ops], protocols: [root], root, roster: { seating: {}, caps: {}, grants: { guild: { roots: [{ root: \"cache\" }], files: [{ root: \"cache\", mode: \"read-write\" }] } } } }) });\n",
                "export const { declare, call } = demo;\n"
            ),
        )
        .unwrap();
        fs::write(
            cfg_dir.join("telar.config.ts"),
            concat!(
                "import { demo } from \"./inst.ts\";\n",
                "export default {\n",
                "  name: \"demo\",\n",
                "  installation: demo,\n",
                "  seating: { roles: { worker: { manual: true } } },\n",
                "  disposableCaches: [{ grantee: \"guild\", root: \"cache\", path: \"telar/shared\", owner: \"shared\" }],\n",
                "};\n"
            ),
        )
        .unwrap();
        let err = match admitted_config_with(&cfg_dir, ReleaseCachePolicy::ReadOnly) {
            Ok(_) => panic!("expected DISPOSABLE_CACHES_INACTIVE refusal"),
            Err(ConfigFailure::Refused(refusal)) => refusal,
            Err(ConfigFailure::Failed(msg)) => panic!("expected refusal, got failure: {msg}"),
        };
        assert_eq!(err.code(), "DISPOSABLE_CACHES_INACTIVE");
        assert!(!dir.join("state/reserve").exists());
        assert!(!dir.join("state/retire").exists());
        assert!(!dir.join("state/cache-use").exists());
        assert!(!cfg_dir.join("reserve").exists());
        assert!(!cfg_dir.join("retire").exists());
    }

    #[test]
    fn dormant_sweep_ended_seats_behavior_unchanged() {
        let mut fx = Fixture::new("cache-use-sweep-ended-unchanged", &[]);
        let sid = fx.add_active_seat();
        let root = fx.home.ensure_seat_root(sid.as_str()).unwrap();
        assert!(root.root.exists());

        fx.end_seat(&sid);
        assert!(is_seat_ended_in_trail(&fx.engine, sid.as_str()));

        fx.write_staged_ready(sid.as_str());
        let mut err = Vec::new();
        sweep_ended_seats(&fx.engine, &fx.home, (&fx.pool, false, &mut err)).unwrap();
        assert!(root.root.exists());

        let comp = fx
            .home
            .state_dir
            .join("completions")
            .join(format!("{}.json", sid.as_str()));
        fs::remove_file(&comp).unwrap();

        sweep_ended_seats(&fx.engine, &fx.home, (&fx.pool, false, &mut err)).unwrap();
        assert!(!root.root.exists());
    }

    #[test]
    fn empty_transition_rejects_substituted_state_directory_after_policy_construction() {
        let mut fx = Fixture::new(
            "cache-use-subst-state-dir",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-subst-state",
            "launch-subst-state",
        );
        let obs = fx.observer(fx.clean_consumers());
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        drop(permit.associate().unwrap());
        let rev_before = fx.observe_ready().revision();

        fx.set_declarations(&[]);
        let pinned_policy = fx.policy();
        let pinned_obs = fx.observer(fx.clean_consumers());

        let moved_state = fx.home.state_dir.parent().unwrap().join("state-orig");
        fs::rename(&fx.home.state_dir, &moved_state).unwrap();
        fs::create_dir_all(&fx.home.state_dir).unwrap();

        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a")], "op-subst-state");
        assert!(matches!(
            pinned_policy.check_empty_transition(),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(matches!(
            pinned_policy.reconcile(&[], &pinned_obs),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(matches!(
            pinned_policy.with_exclusive_handoff(&hreq, &pinned_obs, |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        fs::remove_dir_all(&fx.home.state_dir).unwrap();
        fs::rename(&moved_state, &fx.home.state_dir).unwrap();
        let restored = fx.observe_ready();
        assert_eq!(restored.uses().len(), 2);
        assert_eq!(restored.revision(), rev_before);
    }

    struct CountingWriters {
        calls: AtomicUsize,
    }

    impl WriterDomain for CountingWriters {
        fn binding(&self) -> Result<WriterBinding, DeferReason> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(DeferReason::WriterUnavailable(String::from("counted")))
        }

        fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(DeferReason::WriterUnavailable(String::from("counted")))
        }

        fn verify_sources(&self, _live: &ControlledSources<'_>) -> Result<(), DeferReason> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(DeferReason::WriterUnavailable(String::from("counted")))
        }

        fn on_reservation_commit(&self, _new_rev: u64) {}

        fn continuity_epoch(&self) -> Option<(String, u64)> {
            None
        }

        fn note_identity_loss(&self, _attempt: &str, _gkey: &str) {}

        fn is_identity_lost(&self, _attempt: &str, _gkey: &str) -> bool {
            true
        }
    }

    struct CountingObserver {
        calls: AtomicUsize,
    }

    impl PolicyObserver for CountingObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ObservedConsumers::default())
        }
    }

    #[test]
    fn empty_unmanaged_passes_without_pinning_writers_or_observing() {
        let fx = Fixture::new("cache-use-empty-no-pin", &[]);
        let counted = CountingWriters {
            calls: AtomicUsize::new(0),
        };
        let obs = CountingObserver {
            calls: AtomicUsize::new(0),
        };
        let inst_c =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &counted).unwrap();
        let pol_c = CachePolicy::new(inst_c);
        assert!(matches!(
            pol_c.enroll(&[], &[], &obs),
            EnrollOutcome::EmptyPass
        ));
        assert!(matches!(
            pol_c.check_empty_transition(),
            PolicyDecision::EmptyPass
        ));
        assert!(matches!(
            pol_c.reconcile(&[], &obs),
            PolicyDecision::EmptyPass
        ));
        assert_eq!(counted.calls.load(Ordering::SeqCst), 0);
        assert_eq!(obs.calls.load(Ordering::SeqCst), 0);

        let unprot = UnprotectedWriterDomain;
        let inst_u =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &unprot).unwrap();
        assert!(matches!(
            CachePolicy::new(inst_u).enroll(&[], &[], &obs),
            EnrollOutcome::EmptyPass
        ));
        let _busy = fx.writers.hold_write_lock();
        assert!(matches!(
            fx.policy().enroll(&[], &[], &obs),
            EnrollOutcome::EmptyPass
        ));
        assert!(!fx.home.state_dir.join("cache-use").exists());
        assert!(!fx.home.state_dir.join("retire").exists());
    }
}
