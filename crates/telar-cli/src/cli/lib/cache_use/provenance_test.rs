#[cfg(test)]
mod tests {
    use super::super::super::config::{HostConfig, ProfileConfig};
    use super::super::super::home::InstallationHome;
    use super::super::super::turn_pool::TurnPool;
    use super::super::fixture_test::fixture::{
        ControlledObserver, Fixture, abs_output, confined_route, decl_shared, expect_admitted,
        handoff_req, open_rw_engine_at, open_snapshot_engine_at, proof_exited, shared_req, target,
    };
    use super::super::{
        CachePolicy, CheckedInstallation, DeferReason, DenyReason, EnrollOutcome,
        EnrollmentStageKind, HandoffAction, ObservedConsumers, PolicyDecision, PolicyObserver,
        PolicyOutcome,
    };
    use serde_json::json;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::case::Engine;
    use telar_core::protocol::{FieldName, InstallationSpec, NonEmptyString, RoleName};
    use telar_core::seat::SeatKey;
    use telar_core::world::ManualClock;
    use telar_powers::files::{FilesError, SqliteOpenHook};
    use telar_store::sqlite::SqliteTrailStore;

    fn setup_pair_with_live_a(tag: &str) -> (Fixture, Fixture) {
        let mut fx_a = Fixture::named(&format!("{tag}-a"), "demo", &[decl_shared("telar/shared")]);
        let fx_b = Fixture::named(&format!("{tag}-b"), "demo", &[decl_shared("telar/shared")]);
        let sid_a = fx_a.add_active_seat();
        fx_a.create_tagged_dir("cache", "telar/shared");
        fx_b.create_tagged_dir("cache", "telar/shared");
        fx_a.enroll_clean(&[target("telar/shared")]);
        fx_b.enroll_clean(&[target("telar/shared")]);
        let obs_a = fx_a.clean_observer();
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
            fx_b.policy()
                .with_exclusive_handoff(&hreq, &fx_b.clean_observer(), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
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

        let mixed = CheckedInstallation::new(
            &fx_b.home,
            &fx_b.config,
            &fx_a.engine,
            &fx_b.pool,
            &fx_b.writers,
        );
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

        let mixed = CheckedInstallation::new(
            &fx_b.home,
            &fx_b.config,
            &fx_b.engine,
            &fx_a.pool,
            &fx_b.writers,
        );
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
                &fx_b.observer(fx_a.clean_consumers()),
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
            fx_b.policy()
                .with_exclusive_handoff(&hreq_b, &fx_b.clean_observer(), |_| {
                    b_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Admitted(())
        ));
        assert!(b_called.load(Ordering::SeqCst));
        assert_eq!(fx_a.observe_ready().revision(), rev_a);
        assert_eq!(fx_a.observe_ready().uses(), rows_a.as_slice());

        let reopened_engine = fx_b.reopen_engine();
        let reopened_pool = fx_b.reopen_pool();
        let inst = CheckedInstallation::new(
            &fx_b.home,
            &fx_b.config,
            &reopened_engine,
            &reopened_pool,
            &fx_b.writers,
        )
        .unwrap();
        let same_home = CachePolicy::new(inst);
        let hreq_same = handoff_req(vec![target("telar/shared")], "op-same-home-control");
        assert!(matches!(
            same_home.with_exclusive_handoff(&hreq_same, &fx_b.clean_observer(), |_| (
                HandoffAction::Abort,
                ()
            )),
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
        let mixed_pool = TurnPool::for_home(mixed_home).unwrap();
        let inst = CheckedInstallation::new(
            mixed_home,
            &state_fx.config,
            &share_fx.engine,
            &mixed_pool,
            &state_fx.writers,
        )
        .unwrap();
        let mut obs = state_fx.clean_consumers();
        obs.provenance = Some(inst.provenance().clone());
        let policy = CachePolicy::new(inst);
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], op);
        assert!(matches!(
            policy.with_exclusive_handoff(&hreq, &state_fx.observer(obs), |_| {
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
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap();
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
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers),
            Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
        ));
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-stale-trail");
        assert!(matches!(
            policy_pinned.with_exclusive_handoff(&hreq, &fx.observer(obs_pinned), |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        let inst_2 =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_2, &fx.pool, &fx.writers)
                .unwrap();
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
                .with_exclusive_handoff(&hreq, &fx.observer(old_obs), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().revision(), rev_before);
    }

    fn append_late_seat(
        engine: &mut Engine<SqliteTrailStore, ManualClock>,
        spec: &InstallationSpec,
        slot: &str,
    ) {
        engine.adopt_spec(spec.clone(), None).unwrap();
        let role = RoleName::new("worker").unwrap();
        let key = SeatKey::Field {
            field: FieldName::new("slot").unwrap(),
            value: NonEmptyString::new(slot).unwrap(),
        };
        engine.bind_seat(role, key).unwrap();
    }

    type LateSeatWriter = (
        Engine<SqliteTrailStore, ManualClock>,
        InstallationSpec,
        String,
    );

    struct LateSeatOnSnapshotObserver {
        handle: ControlledObserver,
        calls: AtomicUsize,
        trigger_at: usize,
        writer: RefCell<Option<LateSeatWriter>>,
    }

    impl LateSeatOnSnapshotObserver {
        fn new(
            handle: ControlledObserver,
            trigger_at: usize,
            writer: Engine<SqliteTrailStore, ManualClock>,
            spec: InstallationSpec,
            slot: &str,
        ) -> Self {
            Self {
                handle,
                calls: AtomicUsize::new(0),
                trigger_at,
                writer: RefCell::new(Some((writer, spec, slot.to_owned()))),
            }
        }
    }

    impl PolicyObserver for LateSeatOnSnapshotObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.trigger_at
                && let Some((mut engine, spec, slot)) = self.writer.borrow_mut().take()
            {
                append_late_seat(&mut engine, &spec, &slot);
            }
            self.handle.snapshot()
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    fn ready_revision_at(
        (home, config, pool, writers): (
            &InstallationHome,
            &HostConfig,
            &TurnPool,
            &super::super::fixture_test::fixture::FixtureWriters,
        ),
        engine: &Engine<SqliteTrailStore, ManualClock>,
    ) -> u64 {
        let inst = CheckedInstallation::new(home, config, engine, pool, writers).unwrap();
        match super::super::store::open_ready_for_operation(&inst) {
            Ok(ready) => ready.reservations.observe().unwrap().revision(),
            Err(err) => panic!("expected ready store: {err:?}"),
        }
    }

    #[test]
    fn pinned_old_read_view_detects_live_trail_head_advance() {
        let fx = Fixture::new("cache-use-pinned-view-head", &[decl_shared("telar/shared")]);
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let rev_before = fx.observe_ready().revision();
        let base_obs = fx.clean_consumers();
        let Fixture {
            _dir,
            home,
            config,
            pool,
            writers,
            engine,
            ..
        } = fx;
        drop(engine);

        let snap_engine = open_snapshot_engine_at(&home);
        let snap_inst =
            CheckedInstallation::new(&home, &config, &snap_engine, &pool, &writers).unwrap();
        let mut snap_obs = base_obs.clone();
        snap_obs.provenance = Some(snap_inst.provenance().clone());
        let snap_policy = CachePolicy::new(snap_inst);

        let mut writer = open_rw_engine_at(&home);
        append_late_seat(&mut writer, &config.spec, "late-snap");
        assert_eq!(
            snap_engine.store().watch_state().unwrap().1,
            snap_engine.last_seq()
        );
        assert!(matches!(
            CheckedInstallation::new(&home, &config, &snap_engine, &pool, &writers),
            Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
        ));
        assert_pinned_policy_defers(&snap_policy, &writers.observer(snap_obs), "op-pinned-snap");
        assert_outer_read_tx_defers((&home, &config, &pool, &writers), &base_obs, &mut writer);
        assert_eq!(
            ready_revision_at((&home, &config, &pool, &writers), &writer),
            rev_before
        );
    }

    fn assert_outer_read_tx_defers(
        (home, config, pool, writers): (
            &InstallationHome,
            &HostConfig,
            &TurnPool,
            &super::super::fixture_test::fixture::FixtureWriters,
        ),
        base_obs: &ObservedConsumers,
        writer: &mut Engine<SqliteTrailStore, ManualClock>,
    ) {
        let tx_engine = open_rw_engine_at(home);
        let tx_inst = CheckedInstallation::new(home, config, &tx_engine, pool, writers).unwrap();
        let mut tx_obs = base_obs.clone();
        tx_obs.provenance = Some(tx_inst.provenance().clone());
        let tx_policy = CachePolicy::new(tx_inst);
        let pinned_seq = tx_engine.last_seq();
        tx_engine
            .store()
            .handle()
            .with_read_transaction(
                |e| e.to_string(),
                || {
                    assert_eq!(tx_engine.store().watch_state().unwrap().1, pinned_seq);
                    append_late_seat(writer, &config.spec, "late-wal-tx");
                    assert_eq!(tx_engine.store().watch_state().unwrap().1, pinned_seq);
                    assert!(matches!(
                        CheckedInstallation::new(home, config, &tx_engine, pool, writers),
                        Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
                    ));
                    assert_pinned_policy_defers(
                        &tx_policy,
                        &writers.observer(tx_obs.clone()),
                        "op-pinned-wal-tx",
                    );
                    Ok(())
                },
            )
            .unwrap();
    }

    fn assert_pinned_policy_defers(policy: &CachePolicy<'_>, obs: &dyn PolicyObserver, op: &str) {
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], op);
        assert!(matches!(
            policy.with_exclusive_handoff(&hreq, obs, |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
    }

    #[test]
    fn late_seat_during_final_handoff_snapshot_defers_without_callback() {
        let fx = Fixture::new(
            "cache-use-late-handoff-snap",
            &[decl_shared("telar/shared")],
        );
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);

        let obs = LateSeatOnSnapshotObserver::new(
            fx.clean_observer(),
            4,
            fx.reopen_engine(),
            fx.config.spec.clone(),
            "late-during-handoff",
        );
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-late-handoff-snap");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(&hreq, &obs, |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert!(obs.calls.load(Ordering::SeqCst) >= 5);
        assert!(!called.load(Ordering::SeqCst));
        let fresh = fx.reopen_engine();
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool, &fx.writers).unwrap();
        let seen = CachePolicy::new(inst).observe_ready_store().unwrap();
        assert_eq!(seen.pending(), []);
    }

    #[test]
    fn late_seat_during_final_reconcile_snapshot_defers_preserving_rows() {
        let mut fx = Fixture::new(
            "cache-use-late-reconcile-snap",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-late-rec",
            "launch-late-rec",
        );
        let clean_obs = fx.clean_observer();
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &clean_obs));
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        let rev_before = fx.observe_ready().revision();

        fx.set_declarations(&[]);
        let mut base = fx.clean_consumers();
        base.exit_proofs.push(proof_exited(
            "att-late-rec",
            "launch-late-rec",
            &grant,
            vec![
                ((fx.root_str("cache"), String::from("telar/a")), 0),
                ((fx.root_str("cache"), String::from("telar/b")), 0),
            ],
        ));
        let obs = LateSeatOnSnapshotObserver::new(
            fx.observer(base),
            1,
            fx.reopen_engine(),
            fx.config.spec.clone(),
            "late-during-reconcile",
        );
        assert!(matches!(
            fx.policy().reconcile(&[], &obs),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(obs.calls.load(Ordering::SeqCst), 2);
        let fresh = fx.reopen_engine();
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool, &fx.writers).unwrap();
        let seen = CachePolicy::new(inst).observe_ready_store().unwrap();
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);
    }

    #[test]
    fn late_seat_during_final_enroll_snapshot_defers_without_ready_promotion() {
        let fx = Fixture::new("cache-use-late-enroll-snap", &[decl_shared("telar/shared")]);
        fx.create_tagged_dir("cache", "telar/shared");
        let obs = LateSeatOnSnapshotObserver::new(
            fx.clean_observer(),
            4,
            fx.reopen_engine(),
            fx.config.spec.clone(),
            "late-during-enroll",
        );
        assert!(matches!(
            fx.policy().enroll(&[target("telar/shared")], &[], &obs),
            EnrollOutcome::PendingRevalidation {
                reason: DeferReason::StaleObservation(_)
            }
        ));
        assert!(obs.calls.load(Ordering::SeqCst) >= 5);
        let fresh = fx.reopen_engine();
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool, &fx.writers).unwrap();
        let (stage, _) = CachePolicy::new(inst).inspect_enrollment().unwrap();
        assert_eq!(stage, EnrollmentStageKind::PendingBaseline);
    }

    #[test]
    fn colliding_profile_boundary_encoding_invalidates_old_observer() {
        let mut fx = Fixture::new("cache-use-profile-boundary", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let other_dir = fx.create_tagged_dir("cache", "telar/disjoint");
        let colliding = json!([{
            "runtime": "telar.std/runtime/acp/1",
            "account": "a:g=0:c=|p:telar.std/runtime/acp/1@b"
        }]);
        fx.set_worker_profiles(&colliding);
        fx.enroll_clean(&[target("telar/shared")]);

        let route = confined_route(
            fx.checkout_dir.clone(),
            vec![abs_output("targetDir", other_dir)],
        );
        let mut old_obs = fx.clean_consumers();
        old_obs
            .seat_routes
            .insert(sid.as_str().to_owned(), route.clone());
        let old_gen = old_obs.provenance.as_ref().unwrap().generation.clone();

        let split = json!([
            { "runtime": "telar.std/runtime/acp/1", "account": "a" },
            { "runtime": "telar.std/runtime/acp/1", "account": "b" }
        ]);
        fx.set_worker_profiles(&split);
        assert_ne!(fx.policy().provenance().generation, old_gen);

        let rev_before = fx.observe_ready().revision();
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-profile-collide");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(old_obs), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Denied(DenyReason::StoreMismatch(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().revision(), rev_before);

        let mut fresh_obs = fx.clean_consumers();
        fresh_obs.seat_routes.insert(sid.as_str().to_owned(), route);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(fresh_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn sqlite_open_replacement_and_equal_seq_divergent_trail_refuse_without_callback() {
        let mut fx_a = Fixture::new("cache-use-prov-swap-a", &[decl_shared("telar/a")]);
        let mut fx_b = Fixture::new("cache-use-prov-swap-b", &[decl_shared("telar/a")]);
        let _s_a = fx_a.add_active_seat();
        fx_b.engine
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("slot").unwrap(),
                    value: NonEmptyString::new("slot-divergent").unwrap(),
                },
            )
            .unwrap();
        assert_eq!(fx_a.engine.last_seq(), fx_b.engine.last_seq());
        fx_a.create_tagged_dir("cache", "telar/a");
        fx_a.enroll_clean(&[target("telar/a")]);
        let rev_before = fx_a.observe_ready().revision();

        let trail_a = fx_a.home.share_dir.join("trail.sqlite");
        let trail_b = fx_b.home.share_dir.join("trail.sqlite");
        let conn_b = rusqlite::Connection::open(&trail_b).unwrap();
        conn_b
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(conn_b);
        let backup_a = fx_a.home.share_dir.join("trail.sqlite.bak");
        let conn_a = rusqlite::Connection::open(&trail_a).unwrap();
        conn_a
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        drop(conn_a);

        let (src_a, dst_b, bak_a) = (trail_a.clone(), trail_b, backup_a.clone());
        let _hook = SqliteOpenHook::arm_once(move || {
            let staged = src_a.with_extension("swap");
            fs::copy(&dst_b, &staged).unwrap();
            fs::rename(&src_a, &bak_a).unwrap();
            fs::rename(&staged, &src_a).unwrap();
        });
        let share_power = fx_a.home.share_files().unwrap();
        assert!(matches!(
            share_power.open_sqlite("trail.sqlite"),
            Err(FilesError::Io { .. })
        ));
        assert!(matches!(
            fx_a.try_policy(),
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        fs::rename(&backup_a, &trail_a).unwrap();
        assert_eq!(fx_a.observe_ready().revision(), rev_before);
    }

    #[test]
    fn unprotected_sqlite_open_and_aba_swap_defer_while_protected_open_excludes_swap() {
        let fx_a = Fixture::new("cache-use-prov-aba-a", &[decl_shared("telar/a")]);
        let fx_b = Fixture::new("cache-use-prov-aba-b", &[decl_shared("telar/a")]);
        fx_a.create_tagged_dir("cache", "telar/a");
        fx_a.enroll_clean(&[target("telar/a")]);
        let rev_before = fx_a.observe_ready().revision();

        let trail_a = fx_a.home.share_dir.join("trail.sqlite");
        let trail_b = fx_b.home.share_dir.join("trail.sqlite");
        let backup_a = fx_a.home.share_dir.join("trail.sqlite.aba-bak");
        let (src_a, dst_b, bak_a) = (trail_a, trail_b, backup_a);
        let _aba_hook = SqliteOpenHook::arm_once(move || {
            let staged = src_a.with_extension("aba-swap");
            fs::copy(&dst_b, &staged).unwrap();
            fs::rename(&src_a, &bak_a).unwrap();
            fs::rename(&staged, &src_a).unwrap();
            fs::rename(&bak_a, &src_a).unwrap();
        });
        let unprot_engine = open_rw_engine_at(&fx_a.home);
        assert!(!unprot_engine.store().is_provenance_protected());
        let unprot_inst = CheckedInstallation::new(
            &fx_a.home,
            &fx_a.config,
            &unprot_engine,
            &fx_a.pool,
            &fx_a.writers,
        )
        .unwrap();
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a")], "op-unprot-aba");
        assert!(matches!(
            CachePolicy::new(unprot_inst).with_exclusive_handoff(
                &hreq,
                &fx_a.clean_observer(),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx_a.observe_ready().revision(), rev_before);
        assert_protected_open_excludes_swap_and_admits(&fx_a, &hreq);
    }

    fn assert_protected_open_excludes_swap_and_admits(
        fx_a: &Fixture,
        hreq: &super::super::HandoffRequest,
    ) {
        let excluded = Arc::new(AtomicBool::new(false));
        let (writers_c, excluded_c) = (fx_a.writers.clone(), Arc::clone(&excluded));
        let _prot_hook = SqliteOpenHook::arm_once(move || {
            assert!(writers_c.try_write_identity(|| ()).is_err());
            excluded_c.store(true, Ordering::SeqCst);
        });
        let prot_engine = fx_a.reopen_engine();
        assert!(excluded.load(Ordering::SeqCst));
        assert!(prot_engine.store().is_provenance_protected());
        let prot_inst = CheckedInstallation::new(
            &fx_a.home,
            &fx_a.config,
            &prot_engine,
            &fx_a.pool,
            &fx_a.writers,
        )
        .unwrap();
        assert!(matches!(
            CachePolicy::new(prot_inst).with_exclusive_handoff(
                hreq,
                &fx_a.clean_observer(),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }
}
