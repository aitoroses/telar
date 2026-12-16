#[cfg(test)]
mod tests {
    use super::super::super::home::{SeatRunnerEntry, SeatRunnerRoute, files_for_dir};
    use super::super::fixture_test::fixture::{
        Fixture, abs_output, confined_route, decl_ended, decl_shared, expect_admitted, handoff_req,
        proof_exited, shared_req, target,
    };
    use super::super::guard::hook::{ArmedHook, HookPoint};
    use super::super::membership::Membership;
    use super::super::store::open_ready_for_operation;
    use super::super::{
        CheckedInstallation, DeferReason, EnrollOutcome, EnrollmentStageKind, HandoffAction,
        ObservedConsumers, PendingResolution, PolicyDecision, PolicyOutcome, StaticObserver,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use telar_core::protocol::ExactJson;
    use telar_core::seat::SeatId;
    use telar_powers::files::{Outcome, Reserve};

    fn dir_route(dir: &Path) -> SeatRunnerRoute {
        SeatRunnerRoute {
            runner: String::from("demo/runner/fake/1"),
            options: BTreeMap::from([(
                String::from("targetDir"),
                ExactJson::String(dir.to_str().unwrap().to_owned()),
            )]),
        }
    }

    fn nested_dir_route(dir: &Path) -> SeatRunnerRoute {
        let nested = BTreeMap::from([(
            String::from("cacheDir"),
            ExactJson::String(dir.to_str().unwrap().to_owned()),
        )]);
        SeatRunnerRoute {
            runner: String::from("demo/runner/fake/1"),
            options: BTreeMap::from([(String::from("nested"), ExactJson::Object(nested))]),
        }
    }

    fn seed_pending_op(fx: &Fixture, rel: &str, op: &str) -> PendingResolution {
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap();
        let ready = match open_ready_for_operation(&inst) {
            Ok(r) => r,
            Err(err) => panic!("expected ready store: {err:?}"),
        };
        let out = files_for_dir(&fx.granted_dir().join("cache")).unwrap();
        let key = fx
            .config
            .disposable_caches
            .iter()
            .find(|d| d.path() == rel)
            .unwrap()
            .key();
        let handoff = ready
            .reservations
            .try_handoff(
                &[Reserve {
                    out,
                    key,
                    relative: rel.to_owned(),
                }],
                op,
            )
            .unwrap();
        drop(handoff);
        let seen = ready.reservations.observe().unwrap();
        fx.writers.sync_reservation_rev(seen.revision());
        let pend = seen.pending().iter().find(|p| p.operation == op).unwrap();
        let gens = pend
            .paths
            .iter()
            .map(|p| ((p.root.clone(), p.relative.clone()), p.generation))
            .collect();
        PendingResolution {
            operation: op.to_owned(),
            grant: pend.grant.clone(),
            generations: gens,
            outcome: Outcome::Transferred,
        }
    }

    #[test]
    fn subject_route_mutations_before_associate_at_unchanged_trail_defer_unwind_and_retry() {
        let mut fx = Fixture::new(
            "cache-use-mem-subj-assoc",
            &[
                decl_shared("telar/a"),
                decl_shared("telar/b"),
                decl_shared("telar/keep"),
            ],
        );
        let (s_keep, sid) = (fx.add_active_seat(), fx.add_active_seat());
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let dir_b = fx.create_tagged_dir("cache", "telar/b");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/b"), target("telar/keep")]);
        let keep_req = shared_req(
            vec![target("telar/keep")],
            s_keep.as_str(),
            "att-keep",
            "l-keep",
        );
        let keep_grant = fx.associate_clean(&keep_req);
        assert_subject_assoc_case(&fx, sid.as_str(), &dir_a, &dir_b, "replace-primary");
        assert_subject_assoc_case(&fx, sid.as_str(), &dir_a, &dir_b, "add-pending-cleanup");
        assert_subject_assoc_case(&fx, sid.as_str(), &dir_a, &dir_b, "flip-primary-done");
        assert_subject_assoc_case(&fx, sid.as_str(), &dir_a, &dir_b, "remove-entry");
        let seen = fx.observe_ready();
        assert!(
            seen.uses()
                .iter()
                .any(|b| b.attempt == "att-keep" && b.grant == keep_grant)
        );
    }

    fn assert_subject_assoc_case(fx: &Fixture, seat: &str, dir_a: &Path, dir_b: &Path, kind: &str) {
        let initial = SeatRunnerEntry::new(dir_route(dir_a));
        fx.writers
            .save_seat_runner(&fx.home, seat, &initial)
            .unwrap();
        let obs = StaticObserver(fx.clean_consumers());
        let sreq = shared_req(
            vec![target("telar/a")],
            seat,
            &format!("att-{kind}"),
            &format!("l-{kind}"),
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        apply_route_mutation(fx, seat, dir_a, dir_b, kind);
        assert!(matches!(
            permit.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(_)))
        ));
        assert!(
            !fx.observe_ready()
                .uses()
                .iter()
                .any(|b| b.attempt == sreq.attempt_id)
        );
        let retry_req = shared_req(
            vec![target("telar/a")],
            seat,
            &format!("att-retry-{kind}"),
            &format!("l-retry-{kind}"),
        );
        let retry_obs = StaticObserver(fx.clean_consumers());
        let retry = expect_admitted(fx.policy().try_shared_use(&retry_req, &retry_obs));
        retry.cancel_before_exposure().unwrap();
    }

    fn apply_route_mutation(fx: &Fixture, seat: &str, dir_a: &Path, dir_b: &Path, kind: &str) {
        match kind {
            "replace-primary" => {
                fx.writers
                    .write_seat_runner(&fx.home, seat, &dir_route(dir_b))
                    .unwrap();
            }
            "add-pending-cleanup" => {
                fx.writers
                    .add_pending_cleanup_route(&fx.home, seat, &dir_route(dir_b))
                    .unwrap();
            }
            "flip-primary-done" => {
                let mut entry = SeatRunnerEntry::new(dir_route(dir_a));
                entry.primary_done = true;
                fx.writers.save_seat_runner(&fx.home, seat, &entry).unwrap();
            }
            "remove-entry" => {
                fx.writers.remove_seat_runner(&fx.home, seat).unwrap();
            }
            _ => panic!("unknown mutation kind {kind}"),
        }
    }

    #[test]
    fn formerly_guarded_seat_route_change_before_associate_at_unchanged_trail_defers() {
        let mut fx = Fixture::new(
            "cache-use-mem-guarded-assoc",
            &[
                decl_shared("telar/a"),
                decl_shared("telar/b"),
                decl_shared("telar/keep"),
            ],
        );
        let (s_keep, s_subj, s_other) = (
            fx.add_active_seat(),
            fx.add_active_seat(),
            fx.add_active_seat(),
        );
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let dir_b = fx.create_tagged_dir("cache", "telar/b");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/b"), target("telar/keep")]);
        fx.associate_clean(&shared_req(
            vec![target("telar/keep")],
            s_keep.as_str(),
            "att-keep-g",
            "l-keep-g",
        ));
        fx.writers
            .write_seat_runner(&fx.home, s_other.as_str(), &dir_route(&dir_a))
            .unwrap();
        let obs = StaticObserver(fx.clean_consumers());
        let sreq = shared_req(
            vec![target("telar/a")],
            s_subj.as_str(),
            "att-guarded-shift",
            "l-guarded-shift",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        fx.writers
            .add_pending_cleanup_route(&fx.home, s_other.as_str(), &dir_route(&dir_b))
            .unwrap();
        assert!(matches!(
            permit.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(_)))
        ));
        assert_eq!(fx.observe_ready().uses().len(), 1);
        assert_eq!(fx.observe_ready().uses()[0].attempt, "att-keep-g");
        let retry = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        drop(retry.associate().unwrap());
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn excluded_recovery_seat_route_shift_at_final_handoff_shared_and_enroll_defers() {
        let mut fx = Fixture::new(
            "cache-use-mem-excluded-final",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let (s1, s2) = (fx.add_active_seat(), fx.add_active_seat());
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let (rel_a, rel_b) = (
            format!("telar/cargo-{}", s1.as_str()),
            format!("telar/cargo-{}", s2.as_str()),
        );
        let dir_a = fx.create_tagged_dir("cache", &rel_a);
        let dir_b = fx.create_tagged_dir("cache", &rel_b);
        fx.writers
            .write_seat_runner(&fx.home, s2.as_str(), &dir_route(&dir_b))
            .unwrap();
        let obs = disjoint_seat_obs(&fx, s2.as_str(), &dir_b);

        assert_enroll_final_route_shift_defers(&fx, &s2, (&rel_a, &rel_b), (&dir_a, &dir_b), &obs);
        assert_handoff_final_route_shift_defers(&fx, &s2, &rel_a, (&dir_a, &dir_b), &obs);
        assert_shared_final_route_shift_defers(&fx, (&s1, &s2), &rel_a, (&dir_a, &dir_b), &obs);
    }

    fn disjoint_seat_obs(fx: &Fixture, seat: &str, dir_b: &Path) -> ObservedConsumers {
        let mut obs = fx.clean_consumers();
        obs.seat_routes.insert(
            seat.to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b.to_path_buf())],
            ),
        );
        obs
    }

    fn assert_enroll_final_route_shift_defers(
        fx: &Fixture,
        s2: &SeatId,
        (rel_a, rel_b): (&str, &str),
        (dir_a, dir_b): (&Path, &Path),
        obs: &ObservedConsumers,
    ) {
        let (home_c, writers_c, s2_c, dir_a_c) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook = ArmedHook::arm(HookPoint::EnrollPlan, move || {
            writers_c
                .write_seat_runner(&home_c, &s2_c, &nested_dir_route(&dir_a_c))
                .unwrap();
        });
        assert!(matches!(
            fx.policy().enroll(
                &[target(rel_a), target(rel_b)],
                &[],
                &StaticObserver(obs.clone())
            ),
            EnrollOutcome::PendingRevalidation {
                reason: DeferReason::MembershipChanged(_)
            }
        ));
        assert_eq!(
            fx.policy().inspect_enrollment().unwrap().0,
            EnrollmentStageKind::PendingBaseline
        );
        fx.writers
            .save_seat_runner(
                &fx.home,
                s2.as_str(),
                &SeatRunnerEntry::new(dir_route(dir_b)),
            )
            .unwrap();
        assert!(matches!(
            fx.policy().enroll(
                &[target(rel_a), target(rel_b)],
                &[],
                &StaticObserver(obs.clone())
            ),
            EnrollOutcome::Enrolled { .. }
        ));
    }

    fn assert_handoff_final_route_shift_defers(
        fx: &Fixture,
        s2: &SeatId,
        rel_a: &str,
        (dir_a, dir_b): (&Path, &Path),
        obs: &ObservedConsumers,
    ) {
        let (home_c, writers_c, s2_c, dir_a_c) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook = ArmedHook::arm(HookPoint::FinalHandoffPlan, move || {
            writers_c
                .write_seat_runner(&home_c, &s2_c, &dir_route(&dir_a_c))
                .unwrap();
        });
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target(rel_a)], "op-excl-final-h");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs.clone()), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().pending(), []);

        fx.writers
            .save_seat_runner(
                &fx.home,
                s2.as_str(),
                &SeatRunnerEntry::new(dir_route(dir_b)),
            )
            .unwrap();
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs.clone()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    fn assert_shared_final_route_shift_defers(
        fx: &Fixture,
        (s1, s2): (&SeatId, &SeatId),
        rel_a: &str,
        (dir_a, dir_b): (&Path, &Path),
        obs: &ObservedConsumers,
    ) {
        let (home_c, writers_c, s2_c) =
            (fx.home.clone(), fx.writers.clone(), s2.as_str().to_owned());
        let _hook = ArmedHook::arm(HookPoint::FinalSharedPlan, move || {
            writers_c.remove_seat_runner(&home_c, &s2_c).unwrap();
        });
        let _ = dir_a;
        let sreq = shared_req(vec![target(rel_a)], s1.as_str(), "att-excl-s", "l-excl-s");
        assert!(matches!(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);

        fx.writers
            .save_seat_runner(
                &fx.home,
                s2.as_str(),
                &SeatRunnerEntry::new(dir_route(dir_b)),
            )
            .unwrap();
        let obs_ok = StaticObserver(obs.clone());
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs_ok));
        permit.cancel_before_exposure().unwrap();
    }

    #[test]
    fn route_change_between_clears_clear_resolve_and_two_resolves_preserves_prior_delta() {
        let mut fx = Fixture::new(
            "cache-use-mem-between-commits",
            &[
                decl_shared("telar/a"),
                decl_shared("telar/b"),
                decl_shared("telar/c"),
                decl_shared("telar/d"),
            ],
        );
        let (s1, s2) = (fx.add_active_seat(), fx.add_active_seat());
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.create_tagged_dir("cache", "telar/c");
        fx.create_tagged_dir("cache", "telar/d");
        fx.enroll_clean(&[
            target("telar/a"),
            target("telar/b"),
            target("telar/c"),
            target("telar/d"),
        ]);
        assert_route_change_between_two_clears(&fx, (&s1, &s2), &dir_a);
        assert_route_change_between_clear_and_resolve(&fx, (&s1, &s2), &dir_a);
        assert_route_change_between_two_resolves(&fx, &s2, &dir_a);
    }

    fn assert_route_change_between_clear_and_resolve(
        fx: &Fixture,
        (s1, s2): (&SeatId, &SeatId),
        dir_a: &Path,
    ) {
        let g1 = fx.associate_clean(&shared_req(
            vec![target("telar/a")],
            s1.as_str(),
            "att-cr1",
            "l-cr1",
        ));
        let p1 = seed_pending_op(fx, "telar/b", "op-cr-res");
        let rev_before = fx.observe_ready().revision();
        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-cr1",
            "l-cr1",
            &g1,
            vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
        ));
        obs.pending_resolutions.push(p1);
        let (home_c, writers_c, s2_c, dir_c) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook = ArmedHook::arm(HookPoint::ClearCommit, move || {
            writers_c
                .add_pending_cleanup_route(&home_c, &s2_c, &nested_dir_route(&dir_c))
                .unwrap();
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        let mid = fx.observe_ready();
        assert_eq!(mid.revision(), rev_before.saturating_add(1));
        assert_eq!(mid.uses(), []);
        assert_eq!(mid.pending().len(), 1);
        assert_eq!(mid.pending()[0].operation, "op-cr-res");

        let done = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs)));
        assert_eq!(done.pending(), []);
        assert_eq!(done.revision(), rev_before.saturating_add(2));
    }

    #[test]
    fn pool_category_switch_on_same_seat_defers_membership_match() {
        let mut fx = Fixture::new("cache-use-mem-pool-cat", &[decl_shared("telar/a")]);
        let (_s1, s2) = (fx.add_active_seat(), fx.add_active_seat());
        fx.create_tagged_dir("cache", "telar/a");
        let obs = fx.clean_consumers();
        let tracked = BTreeSet::new();
        let m1 = {
            let inst =
                CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                    .unwrap();
            Membership::capture(&inst, obs.clone(), None, &tracked, &[]).unwrap()
        };
        fx.pool.hold_recovery(s2.as_str());
        let m2 = {
            let inst =
                CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                    .unwrap();
            Membership::capture(&inst, obs.clone(), None, &tracked, &[]).unwrap()
        };
        assert_eq!(
            m1.seats.keys().collect::<Vec<_>>(),
            m2.seats.keys().collect::<Vec<_>>()
        );
        assert!(matches!(
            m1.verify_matches(&m2),
            Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(_)))
        ));
        fx.pool.settle_recovery(s2.as_str());
        let m3 = {
            let inst =
                CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                    .unwrap();
            Membership::capture(&inst, obs, None, &tracked, &[]).unwrap()
        };
        assert!(m1.verify_matches(&m3).is_ok());
    }

    fn assert_route_change_between_two_clears(
        fx: &Fixture,
        (s1, s2): (&SeatId, &SeatId),
        dir_a: &Path,
    ) {
        let g1 = fx.associate_clean(&shared_req(
            vec![target("telar/a")],
            s1.as_str(),
            "att-c1",
            "l-c1",
        ));
        let g2 = fx.associate_clean(&shared_req(
            vec![target("telar/b")],
            s2.as_str(),
            "att-c2",
            "l-c2",
        ));
        let rev_before = fx.observe_ready().revision();
        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-c1",
            "l-c1",
            &g1,
            vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
        ));
        obs.exit_proofs.push(proof_exited(
            "att-c2",
            "l-c2",
            &g2,
            vec![((fx.root_str("cache"), String::from("telar/b")), 0)],
        ));
        let (home_c, writers_c, s2_c, dir_c) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook = ArmedHook::arm(HookPoint::ClearCommit, move || {
            writers_c
                .write_seat_runner(&home_c, &s2_c, &dir_route(&dir_c))
                .unwrap();
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        let mid = fx.observe_ready();
        assert_eq!(mid.revision(), rev_before.saturating_add(1));
        assert_eq!(mid.uses().len(), 1);
        assert_eq!(mid.uses()[0].attempt, "att-c2");

        let cleared = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs)));
        assert_eq!(cleared.uses(), []);
        assert_eq!(cleared.revision(), rev_before.saturating_add(2));
    }

    fn assert_route_change_between_two_resolves(fx: &Fixture, s2: &SeatId, dir_a: &Path) {
        let p1 = seed_pending_op(fx, "telar/c", "op-res-1");
        let p2 = seed_pending_op(fx, "telar/d", "op-res-2");
        let rev_before = fx.observe_ready().revision();
        let mut obs = fx.clean_consumers();
        obs.pending_resolutions.push(p1);
        obs.pending_resolutions.push(p2);
        let (home_c, writers_c, s2_c) =
            (fx.home.clone(), fx.writers.clone(), s2.as_str().to_owned());
        let _hook = ArmedHook::arm(HookPoint::ResolveCommit, move || {
            writers_c.remove_seat_runner(&home_c, &s2_c).unwrap();
        });
        let _ = dir_a;
        assert!(matches!(
            fx.policy().reconcile(&[], &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        let mid = fx.observe_ready();
        assert_eq!(mid.revision(), rev_before.saturating_add(1));
        assert_eq!(mid.pending().len(), 1);
        assert_eq!(mid.pending()[0].operation, "op-res-2");

        let done = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs)));
        assert_eq!(done.pending(), []);
        assert_eq!(done.revision(), rev_before.saturating_add(2));
    }

    #[test]
    fn owner_discovery_drift_between_discover_and_plan_defers_and_retries() {
        let mut fx = Fixture::new(
            "cache-use-mem-owner-drift",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let (s1, s2) = (fx.add_active_seat(), fx.add_active_seat());
        fx.end_seat(&s1);
        let (rel_a, rel_b) = (
            format!("telar/cargo-{}", s1.as_str()),
            format!("telar/cargo-{}", s2.as_str()),
        );
        let dir_a = fx.create_tagged_dir("cache", &rel_a);
        let dir_b = fx.create_tagged_dir("cache", &rel_b);
        fx.writers
            .save_seat_runner(
                &fx.home,
                s2.as_str(),
                &SeatRunnerEntry::new(dir_route(&dir_b)),
            )
            .unwrap();
        let obs = disjoint_seat_obs(&fx, s2.as_str(), &dir_b);

        let (home_c, writers_c, s2_c, dir_b_c) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_b,
        );
        let _hook = ArmedHook::arm(HookPoint::AfterDiscover, move || {
            let mut flipped = SeatRunnerEntry::new(dir_route(&dir_b_c));
            flipped.primary_done = true;
            writers_c
                .save_seat_runner(&home_c, &s2_c, &flipped)
                .unwrap();
        });
        assert!(matches!(
            fx.policy()
                .enroll(&[target(&rel_a)], &[], &StaticObserver(obs.clone())),
            EnrollOutcome::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert!(!fx.home.state_dir.join("cache-use").exists());

        assert!(matches!(
            fx.policy()
                .enroll(&[target(&rel_a)], &[], &StaticObserver(obs.clone())),
            EnrollOutcome::Enrolled { .. }
        ));
        assert_owner_drift_handoff_defers(&fx, &s2, (&rel_a, &dir_a), &obs);
    }

    fn assert_owner_drift_handoff_defers(
        fx: &Fixture,
        s2: &SeatId,
        (rel_a, dir_a): (&str, &Path),
        obs: &ObservedConsumers,
    ) {
        let (home_h, writers_h, s2_h, dir_a_h) = (
            fx.home.clone(),
            fx.writers.clone(),
            s2.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook_h = ArmedHook::arm(HookPoint::AfterDiscover, move || {
            writers_h
                .add_pending_cleanup_route(&home_h, &s2_h, &nested_dir_route(&dir_a_h))
                .unwrap();
        });
        let hreq = handoff_req(vec![target(rel_a)], "op-owner-drift-h");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs.clone()), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().pending(), []);
    }

    #[test]
    fn staged_owner_completion_at_final_handoff_plan_defers_and_retries() {
        let mut fx = Fixture::new(
            "cache-use-mem-final-settle",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        fx.end_seat(&s1);
        let rel = format!("telar/cargo-{}", s1.as_str());
        fx.create_tagged_dir("cache", &rel);
        fx.enroll_clean(&[target(&rel)]);

        let completion_path = fx
            .home
            .state_dir
            .join("completions")
            .join(format!("{}.json", s1.as_str()));
        let (home_c, s1_c) = (fx.home.clone(), s1.as_str().to_owned());
        let _hook = ArmedHook::arm(HookPoint::FinalHandoffPlan, move || {
            super::super::fixture_test::fixture::stage_ready_at(&home_c, &s1_c);
        });
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target(&rel)], "op-final-settle");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().pending(), []);
        assert!(completion_path.exists());

        fs::remove_file(&completion_path).unwrap();
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }
}
