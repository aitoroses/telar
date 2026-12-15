#[cfg(test)]
mod tests {
    use super::super::fixture_test::fixture::{
        Fixture, decl_shared, expect_admitted, handoff_req, shared_req, target,
    };
    use super::super::{
        CheckedInstallation, DenyReason, HandoffAction, PolicyDecision, PolicyOutcome,
        StaticObserver,
    };
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn setup_pair_with_live_a(tag: &str) -> (Fixture, Fixture) {
        let mut fx_a = Fixture::named(&format!("{tag}-a"), "demo", &[decl_shared("telar/shared")]);
        let fx_b = Fixture::named(&format!("{tag}-b"), "demo", &[decl_shared("telar/shared")]);
        let sid_a = fx_a.add_active_seat();
        fx_a.create_tagged_dir("cache", "telar/shared");
        fx_b.create_tagged_dir("cache", "telar/shared");
        fx_a.enroll_clean(&[target("telar/shared")]);
        fx_b.enroll_clean(&[target("telar/shared")]);
        let obs_a = StaticObserver(fx_a.clean_consumers());
        let sreq = shared_req(
            vec![target("telar/shared")],
            sid_a.as_str(),
            "att-a-live",
            "launch-a-live",
        );
        let permit = expect_admitted(fx_a.policy().try_shared_use(&sreq, &obs_a));
        let assoc = permit.associate().unwrap();
        drop(assoc);
        (fx_a, fx_b)
    }

    #[test]
    fn overlap_same_name_mix_changed_granted_root_denies_before_revision_moves() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-root");
        let rev_a = fx_a.observe_ready().revision();
        let rev_b = fx_b.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let b_cache = fx_b.granted_dir().join("cache");
        fs::remove_dir_all(&b_cache).unwrap();
        symlink(fx_a.granted_dir().join("cache"), &b_cache).unwrap();

        assert!(matches!(
            fx_b.try_policy(),
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());

        fs::remove_file(&b_cache).unwrap();
        fx_b.create_tagged_dir("cache", "telar/shared");
        assert_eq!(fx_b.observe_ready().revision(), rev_b);
    }

    #[test]
    fn overlap_same_name_mix_changed_store_denies_before_revision_moves() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-store");
        let rev_a = fx_a.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();
        let b_meta = fx_b.home.state_dir.join("cache-use/enrollment.json");
        let saved_b_meta = fs::read(&b_meta).unwrap();
        let a_meta = fs::read(fx_a.home.state_dir.join("cache-use/enrollment.json")).unwrap();
        fs::write(&b_meta, &a_meta).unwrap();

        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-mix-store");
        assert!(matches!(
            fx_b.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx_b.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());

        fs::write(&b_meta, saved_b_meta).unwrap();
        assert_eq!(fx_b.observe_ready().uses(), []);
    }

    #[test]
    fn overlap_same_name_mix_changed_trail_denies_before_revision_moves() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-trail");
        let rev_a = fx_a.observe_ready().revision();
        let rev_b = fx_b.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let mixed = CheckedInstallation::new(&fx_b.home, &fx_b.config, &fx_a.engine, &fx_b.pool);
        assert!(matches!(
            mixed,
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_b.observe_ready().revision(), rev_b);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());
    }

    #[test]
    fn overlap_same_name_mix_changed_pool_denies_before_revision_moves() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-pool");
        let rev_a = fx_a.observe_ready().revision();
        let rev_b = fx_b.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let mixed = CheckedInstallation::new(&fx_b.home, &fx_b.config, &fx_b.engine, &fx_a.pool);
        assert!(matches!(
            mixed,
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_b.observe_ready().revision(), rev_b);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());
    }

    #[test]
    fn overlap_same_name_mix_changed_observer_provenance_denies_before_revision_moves() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-obs");
        let rev_a = fx_a.observe_ready().revision();
        let rev_b = fx_b.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-mix-obs");
        assert!(matches!(
            fx_b.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx_a.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_b.observe_ready().revision(), rev_b);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());
    }

    #[test]
    fn overlap_same_name_mix_b_only_and_same_home_controls_pass() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-ctrl");
        let rev_a = fx_a.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let hreq_b = handoff_req(vec![target("telar/shared")], "op-b-only-control");
        let b_called = AtomicBool::new(false);
        assert!(matches!(
            fx_b.policy().with_exclusive_handoff(
                &hreq_b,
                &StaticObserver(fx_b.clean_consumers()),
                |_| {
                    b_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Admitted(())
        ));
        assert!(b_called.load(Ordering::SeqCst));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());

        let reopened_engine = fx_b.reopen_engine();
        let reopened_pool = fx_b.reopen_pool();
        let inst =
            CheckedInstallation::new(&fx_b.home, &fx_b.config, &reopened_engine, &reopened_pool)
                .unwrap();
        let same_home = super::super::CachePolicy::new(inst);
        let hreq_same = handoff_req(vec![target("telar/shared")], "op-same-home-control");
        assert!(matches!(
            same_home.with_exclusive_handoff(
                &hreq_same,
                &StaticObserver(fx_b.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }
}
