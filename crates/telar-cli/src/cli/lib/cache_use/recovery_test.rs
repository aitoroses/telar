#[cfg(test)]
mod tests {
    use super::super::super::home::files_for_dir;
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_shared, expect_admitted, handoff_req, shared_req, target,
    };
    use super::super::{
        CachePolicy, DeferReason, ExitProof, HandoffAction, HandoffRequest, ObservedConsumers,
        PolicyDecision, RetainedDescriptor, StaticObserver, SurvivingChild, WeakExitSignal,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;
    use telar_powers::files::{Anchor, Attempt, Reservations, Reserve};
    use telar_std::host::{RunnerState, SeatRunnerState};

    type PathSet = BTreeSet<(String, String)>;

    #[test]
    fn partial_proof_keeps_every_path_of_attempt_blocked_until_full_proof() {
        let mut fx = Fixture::new(
            "cache-use-partial-proof",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-multi",
            "launch-multi",
        );
        let permit = expect_admitted(
            fx.policy(Some(&res))
                .try_shared_use(&sreq, &StaticObserver(clean_consumers())),
        );
        permit.associate().unwrap();
        drop(permit);
        assert_partial_blocks_then_full_clears(&fx, &res);
    }

    fn assert_partial_blocks_then_full_clears(fx: &Fixture, res: &Reservations) {
        let root = fx.root_str("cache");
        let mut partial = clean_consumers();
        partial
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-multi"),
                launch_id: String::from("launch-multi"),
                paths: BTreeSet::from([(root.clone(), String::from("telar/a"))]),
            });
        for rel in ["telar/a", "telar/b"] {
            let hreq = handoff_req(
                vec![target(rel)],
                &format!("op-p-{}", rel.replace('/', "-")),
            );
            assert!(matches!(
                fx.policy(Some(res)).with_exclusive_handoff(
                    &hreq,
                    &StaticObserver(partial.clone()),
                    |_| (HandoffAction::Abort, ())
                ),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
        assert_eq!(res.observe().unwrap().uses().len(), 2);

        let mut full = clean_consumers();
        full.exit_proofs.push(ExitProof::GroupAndDescriptorsExited {
            attempt_id: String::from("att-multi"),
            launch_id: String::from("launch-multi"),
            paths: BTreeSet::from([
                (root.clone(), String::from("telar/a")),
                (root, String::from("telar/b")),
            ]),
        });
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-full-proof");
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(&hreq, &StaticObserver(full), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(res.observe().unwrap().uses(), []);
    }

    #[test]
    fn restart_with_surviving_child_and_lost_seat_state_preserves_coverage() {
        let mut fx = Fixture::new("cache-use-restart-child", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        let (res, anchor) = fx.enroll_clean(&[target("telar/shared")]);
        let sreq = shared_req(vec![target("telar/shared")], sid.as_str(), "att-r", "l-r");
        let permit = expect_admitted(
            fx.policy(Some(&res))
                .try_shared_use(&sreq, &StaticObserver(clean_consumers())),
        );
        permit.associate().unwrap();
        drop(permit);
        drop(res);

        let reopened = CachePolicy::reopen(&fx.home, &anchor).unwrap();
        let hreq = handoff_req(vec![target("telar/shared")], "op-restart");
        let mut proof_only = clean_consumers();
        proof_only
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-r"),
                launch_id: String::from("l-r"),
                paths: BTreeSet::from([(fx.root_str("cache"), String::from("telar/shared"))]),
            });
        let mut with_child = proof_only.clone();
        with_child.surviving_children.push(SurvivingChild {
            launch_id: String::from("l-r"),
            seat: Some(sid.as_str().to_owned()),
            paths: vec![dir],
        });
        assert!(matches!(
            fx.policy(Some(&reopened)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(with_child),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_lost_state_and_tampered_anchor(&fx, &reopened, &anchor, sid.as_str(), &proof_only);
    }

    fn assert_lost_state_and_tampered_anchor(
        fx: &Fixture,
        reopened: &Reservations,
        anchor: &Anchor,
        seat: &str,
        proof_only: &ObservedConsumers,
    ) {
        let hreq = handoff_req(vec![target("telar/shared")], "op-restart-2");
        let seat_json = fx.home.state_dir.join("seats").join(format!("{seat}.json"));
        fs::remove_file(&seat_json).unwrap();
        assert!(matches!(
            fx.policy(Some(reopened)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(proof_only.clone()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        write_seat_state(
            &fx.home,
            seat,
            &SeatRunnerState {
                last_state: RunnerState::Idle,
                ..SeatRunnerState::default()
            },
        )
        .unwrap();
        assert!(matches!(
            fx.policy(Some(reopened)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(proof_only.clone()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
        fs::write(fx.home.state_dir.join("reserve/control"), b"tampered").unwrap();
        assert!(CachePolicy::reopen(&fx.home, anchor).is_err());
    }

    #[test]
    fn retained_descriptor_and_weak_exit_signals_never_clear() {
        let mut fx = Fixture::new("cache-use-retained-weak", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);
        let sreq = shared_req(vec![target("telar/shared")], sid.as_str(), "att-w", "l-w");
        let permit = expect_admitted(
            fx.policy(Some(&res))
                .try_shared_use(&sreq, &StaticObserver(clean_consumers())),
        );
        permit.associate().unwrap();
        drop(permit);

        let hreq = handoff_req(vec![target("telar/shared")], "op-weak");
        assert_weak_signals_never_clear(&fx, &res, &hreq);
        assert_retained_blocks_then_nospawn_clears(&fx, &res, dir, &hreq);
    }

    fn assert_weak_signals_never_clear(fx: &Fixture, res: &Reservations, hreq: &HandoffRequest) {
        for signal in [
            WeakExitSignal::ElapsedTime,
            WeakExitSignal::ProcessListAbsent,
            WeakExitSignal::PidFileMissing,
            WeakExitSignal::ParentMissing,
            WeakExitSignal::FlockAvailable,
        ] {
            let mut weak = clean_consumers();
            weak.exit_proofs.push(ExitProof::UnverifiedSignal {
                attempt_id: String::from("att-w"),
                launch_id: String::from("l-w"),
                signal,
            });
            assert!(matches!(
                fx.policy(Some(res))
                    .with_exclusive_handoff(hreq, &StaticObserver(weak), |_| (
                        HandoffAction::Abort,
                        ()
                    )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
    }

    fn assert_retained_blocks_then_nospawn_clears(
        fx: &Fixture,
        res: &Reservations,
        dir: PathBuf,
        hreq: &HandoffRequest,
    ) {
        let root = fx.root_str("cache");
        let mut retained = clean_consumers();
        retained.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-fd-7"),
            launch_id: Some(String::from("l-w")),
            path: dir,
        });
        retained
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-w"),
                launch_id: String::from("l-w"),
                paths: BTreeSet::from([(root.clone(), String::from("telar/shared"))]),
            });
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(retained), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let mut clear_obs = clean_consumers();
        clear_obs.exit_proofs.push(ExitProof::NoSpawnProven {
            attempt_id: String::from("att-w"),
            launch_id: String::from("l-w"),
            paths: BTreeSet::from([(root, String::from("telar/shared"))]),
        });
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(clear_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn exit_proof_bound_to_own_attempt_cannot_clear_different_live_attempt() {
        let mut fx = Fixture::new(
            "cache-use-attempt-bound-proof",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let obs = StaticObserver(clean_consumers());

        let req_a = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-a",
            "launch-a",
        );
        let req_b = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-b",
            "launch-b",
        );
        let permit_a = expect_admitted(fx.policy(Some(&res)).try_shared_use(&req_a, &obs));
        assert_eq!(permit_a.evidence().attempt_id, "att-a");
        assert_eq!(permit_a.evidence().launch_id, "launch-a");
        permit_a.associate().unwrap();
        let reused_ev = serde_json::to_string(permit_a.evidence()).unwrap();
        drop(permit_a);

        let permit_b = expect_admitted(fx.policy(Some(&res)).try_shared_use(&req_b, &obs));
        assert_eq!(permit_b.evidence().attempt_id, "att-b");
        assert_eq!(permit_b.evidence().launch_id, "launch-b");
        permit_b.associate().unwrap();
        drop(permit_b);

        assert_cross_attempt_proof_blocked(&fx, &res, &reused_ev, sid.as_str());
    }

    fn assert_cross_attempt_proof_blocked(
        fx: &Fixture,
        res: &Reservations,
        reused_ev: &str,
        seat: &str,
    ) {
        let root = fx.root_str("cache");
        let both = BTreeSet::from([
            (root.clone(), String::from("telar/a")),
            (root, String::from("telar/b")),
        ]);
        let mut only_a = clean_consumers();
        only_a
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-a"),
                launch_id: String::from("launch-a"),
                paths: both.clone(),
            });
        for rel in ["telar/a", "telar/b"] {
            let hreq = handoff_req(
                vec![target(rel)],
                &format!("op-a-only-{}", rel.replace('/', "-")),
            );
            assert!(matches!(
                fx.policy(Some(res)).with_exclusive_handoff(
                    &hreq,
                    &StaticObserver(only_a.clone()),
                    |_| (HandoffAction::Abort, ())
                ),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
        assert_eq!(res.observe().unwrap().uses().len(), 2);

        let mut forged_proof = clean_consumers();
        forged_proof
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-b"),
                launch_id: String::from("launch-a"),
                paths: both.clone(),
            });
        let hreq_both = handoff_req(vec![target("telar/a"), target("telar/b")], "op-b-check");
        assert!(matches!(
            fx.policy(Some(res)).with_exclusive_handoff(
                &hreq_both,
                &StaticObserver(forged_proof),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(res.observe().unwrap().uses().len(), 2);

        assert_own_b_clears(fx, res, &both, &hreq_both);
        assert_forged_evidence_row_blocked(fx, res, reused_ev, seat, &both);
    }

    fn assert_own_b_clears(
        fx: &Fixture,
        res: &Reservations,
        both: &PathSet,
        hreq_both: &HandoffRequest,
    ) {
        let mut own_b = clean_consumers();
        own_b
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-b"),
                launch_id: String::from("launch-b"),
                paths: both.clone(),
            });
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq_both, &StaticObserver(own_b), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(res.observe().unwrap().uses(), []);
    }

    fn assert_forged_evidence_row_blocked(
        fx: &Fixture,
        res: &Reservations,
        reused_ev: &str,
        seat: &str,
        both: &PathSet,
    ) {
        let out = files_for_dir(&fx.roots.granted.join("cache")).unwrap();
        let raw_items = vec![Reserve {
            out,
            key: fx.declarations[0].key(),
            relative: String::from("telar/a"),
        }];
        let forged = res
            .try_use(
                &raw_items,
                &Attempt {
                    seat: seat.to_owned(),
                    purpose: String::from("worker"),
                    id: String::from("att-forged"),
                },
            )
            .unwrap();
        forged.associate(reused_ev).unwrap();
        drop(forged);

        let mut proof_a = clean_consumers();
        proof_a
            .exit_proofs
            .push(ExitProof::GroupAndDescriptorsExited {
                attempt_id: String::from("att-a"),
                launch_id: String::from("launch-a"),
                paths: both.clone(),
            });
        let hreq_a = handoff_req(vec![target("telar/a")], "op-forged-check");
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(&hreq_a, &StaticObserver(proof_a), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(res.observe().unwrap().uses().len(), 1);
    }
}
