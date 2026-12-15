#[cfg(test)]
mod tests {
    use super::super::super::config::ProfileConfig;
    use super::super::super::home::InstallationHome;
    use super::super::fixture_test::fixture::{
        Fixture, abs_output, confined_route, decl_shared, expect_admitted, handoff_req, shared_req,
        target,
    };
    use super::super::{
        CachePolicy, CheckedInstallation, DeferReason, DenyReason, HandoffAction, PolicyDecision,
        PolicyOutcome, StaticObserver,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicBool, Ordering};
    use telar_core::protocol::{FieldName, NonEmptyString, RoleName};
    use telar_core::seat::SeatKey;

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
        let same_home = CachePolicy::new(inst);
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

    #[test]
    fn overlap_same_name_mix_foreign_share_and_engine_pair_denies_both_directions() {
        let (fx_a, fx_b) = setup_pair_with_live_a("cache-use-mix-share-engine");
        let rev_a = fx_a.observe_ready().revision();
        let rev_b = fx_b.observe_ready().revision();
        let rows_a = fx_a.observe_ready().uses().to_vec();

        let mix_b_with_a_share = InstallationHome {
            name: fx_b.home.name.clone(),
            config_dir: fx_b.home.config_dir.clone(),
            share_dir: fx_a.home.share_dir.clone(),
            state_dir: fx_b.home.state_dir.clone(),
        };
        assert_foreign_share_pair_denied((&mix_b_with_a_share, &fx_b, &fx_a), "op-mix-b-share-a");

        let mix_a_with_b_share = InstallationHome {
            name: fx_a.home.name.clone(),
            config_dir: fx_a.home.config_dir.clone(),
            share_dir: fx_b.home.share_dir.clone(),
            state_dir: fx_a.home.state_dir.clone(),
        };
        assert_foreign_share_pair_denied((&mix_a_with_b_share, &fx_a, &fx_b), "op-mix-a-share-b");

        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_b.observe_ready().revision(), rev_b);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());
    }

    fn assert_foreign_share_pair_denied(
        (mixed_home, state_fx, share_fx): (&InstallationHome, &Fixture, &Fixture),
        op: &str,
    ) {
        let mixed_pool = super::super::super::turn_pool::TurnPool::for_home(mixed_home).unwrap();
        let inst =
            CheckedInstallation::new(mixed_home, &state_fx.config, &share_fx.engine, &mixed_pool)
                .unwrap();
        let mut obs = state_fx.clean_consumers();
        obs.provenance = Some(inst.provenance().clone());
        let policy = CachePolicy::new(inst);
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], op);
        assert!(matches!(
            policy.with_exclusive_handoff(&hreq, &StaticObserver(obs), |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
    }

    #[test]
    fn stale_same_file_trail_engine_defers_before_revision_moves() {
        let fx = Fixture::new("cache-use-stale-same-trail", &[decl_shared("telar/shared")]);
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let rev_before = fx.observe_ready().revision();

        let inst_pinned =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool).unwrap();
        let obs_pinned = fx.clean_consumers();
        let policy_pinned = CachePolicy::new(inst_pinned);

        let mut engine_2 = fx.reopen_engine();
        engine_2.adopt_spec(fx.config.spec.clone(), None).unwrap();
        let role = RoleName::new("worker").unwrap();
        let key = SeatKey::Field {
            field: FieldName::new("slot").unwrap(),
            value: NonEmptyString::new("late-seat").unwrap(),
        };
        engine_2.bind_seat(role, key).unwrap();

        assert!(matches!(
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool),
            Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
        ));
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-stale-trail");
        assert!(matches!(
            policy_pinned.with_exclusive_handoff(&hreq, &StaticObserver(obs_pinned), |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        let inst_2 = CheckedInstallation::new(&fx.home, &fx.config, &engine_2, &fx.pool).unwrap();
        let rev_after = match super::super::store::open_ready_for_operation(&inst_2) {
            Ok(ready) => ready.reservations.observe().unwrap().revision(),
            Err(err) => panic!("expected ready store: {err:?}"),
        };
        assert_eq!(rev_after, rev_before);
    }

    #[test]
    fn profile_only_change_invalidates_old_observer_provenance() {
        let mut fx = Fixture::new(
            "cache-use-profile-change-prov",
            &[decl_shared("telar/shared")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let other_dir = fx.create_tagged_dir("cache", "telar/disjoint");
        fx.enroll_clean(&[target("telar/shared")]);

        let mut old_obs = fx.clean_consumers();
        old_obs.seat_routes.insert(
            sid.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", other_dir)],
            ),
        );

        fx.config.seating.roles.get_mut("worker").unwrap().profiles = vec![ProfileConfig {
            runtime: String::from("telar.std/runtime/acp/1"),
            account: String::from("acct-changed"),
            group: None,
            cfg: BTreeMap::new(),
        }];

        let rev_before = fx.observe_ready().revision();
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-stale-profile-obs");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(old_obs), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().revision(), rev_before);
    }
}
