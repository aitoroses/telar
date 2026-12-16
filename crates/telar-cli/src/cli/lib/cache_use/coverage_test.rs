#[cfg(test)]
mod tests {
    use super::super::super::config::{ProfileConfig, SharedCacheConfig};
    use super::super::fixture_test::fixture::{
        ControlledObserver, Fixture, abs_output, decl_shared, expect_admitted, handoff_req,
        proof_exited, shared_req, target,
    };
    use super::super::{
        BaselineStatus, Confinement, DeferReason, DenyReason, EnrollOutcome, HandoffAction,
        HandoffRequest, Mediation, ObservedConsumers, PluginAccess, PolicyDecision, PolicyObserver,
        PublisherEntry, PublisherParticipation, PublisherState, TargetSpec, WorkerOutput,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use telar_core::protocol::FilesGrantMode;

    #[test]
    fn old_binding_from_replaced_profile_shares_path_until_prior_user_clears() {
        let mut fx = Fixture::new(
            "cache-use-old-binding-profiles",
            &[decl_shared("telar/shared"), decl_shared("telar/alt")],
        );
        let old_seat = fx.add_active_seat();
        let new_seat = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.create_tagged_dir("cache", "telar/alt");
        fx.enroll_clean(&[target("telar/shared"), target("telar/alt")]);
        let obs = fx.observer(fx.clean_consumers());

        let old_req = shared_req(
            vec![target("telar/shared")],
            old_seat.as_str(),
            "att-old-prof",
            "launch-old-prof",
        );
        let old_permit = expect_admitted(fx.policy().try_shared_use(&old_req, &obs));
        let old_grant = old_permit.grant().to_owned();
        let assoc = old_permit.associate().unwrap();
        drop(assoc);

        fx.config.seating.roles.get_mut("worker").unwrap().profiles = vec![ProfileConfig {
            runtime: String::from("telar.std/runtime/acp/1"),
            account: String::from("acct-b"),
            group: None,
            cfg: BTreeMap::new(),
        }];

        let narrow = shared_req(vec![target("telar/alt")], old_seat.as_str(), "att-n", "l-n");
        let obs_after = fx.observer(fx.clean_consumers());
        assert!(matches!(
            fx.policy().try_shared_use(&narrow, &obs_after),
            PolicyDecision::Deferred(DeferReason::IncompleteRouteCoverage(_))
        ));
        assert_union_new_and_clear_profile(&fx, (old_seat.as_str(), new_seat.as_str()), &old_grant);
    }

    fn assert_union_new_and_clear_profile(
        fx: &Fixture,
        (old_seat, new_seat): (&str, &str),
        old_grant: &str,
    ) {
        let obs = fx.observer(fx.clean_consumers());
        let union = shared_req(
            vec![target("telar/shared"), target("telar/alt")],
            old_seat,
            "att-u",
            "l-u",
        );
        expect_admitted(fx.policy().try_shared_use(&union, &obs))
            .cancel_before_exposure()
            .unwrap();
        let new_req = shared_req(vec![target("telar/shared")], new_seat, "att-b", "l-b");
        expect_admitted(fx.policy().try_shared_use(&new_req, &obs))
            .cancel_before_exposure()
            .unwrap();

        let hreq = handoff_req(vec![target("telar/shared")], "op-after-profile-change");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let mut cleared = fx.clean_consumers();
        cleared.exit_proofs.push(proof_exited(
            "att-old-prof",
            "launch-old-prof",
            old_grant,
            vec![((fx.root_str("cache"), String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(cleared), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn old_binding_changed_route_child_does_not_cover_parent_path() {
        let mut fx = Fixture::new("cache-use-child-not-parent", &[decl_shared("telar/parent")]);
        let sid = fx.add_active_seat();
        let parent_dir = fx.create_tagged_dir("cache", "telar/parent");
        fs::create_dir_all(parent_dir.join("child")).unwrap();
        fx.enroll_clean(&[target("telar/parent")]);
        let obs = fx.observer(fx.clean_consumers());

        let parent_req = shared_req(
            vec![target("telar/parent")],
            sid.as_str(),
            "att-parent",
            "launch-parent",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&parent_req, &obs));
        let assoc = permit.associate().unwrap();
        drop(assoc);

        fx.set_declarations(&[decl_shared("telar/parent/child")]);
        let obs_reloaded = fx.observer(fx.clean_consumers());
        let child_req = shared_req(
            vec![target("telar/parent/child")],
            sid.as_str(),
            "att-child-only",
            "launch-child-only",
        );
        assert!(matches!(
            fx.policy().try_shared_use(&child_req, &obs_reloaded),
            PolicyDecision::Deferred(DeferReason::IncompleteRouteCoverage(_))
        ));
    }

    #[test]
    fn revoked_grant_and_reload_to_empty_preserve_prior_coverage() {
        let mut fx = Fixture::new("cache-use-revoked-reload", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let sreq = shared_req(
            vec![target("telar/shared")],
            sid.as_str(),
            "att-rev",
            "l-rev",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let rev_grant = permit.grant().to_owned();
        let assoc = permit.associate().unwrap();
        drop(assoc);

        fx.revoke_guild_cache_grant();
        assert_eq!(fx.observe_ready().uses().len(), 1);
        assert_reload_to_empty_transition(&fx, &rev_grant);
    }

    fn assert_reload_to_empty_transition(fx: &Fixture, rev_grant: &str) {
        let obs = fx.observer(fx.clean_consumers());
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::Deferred(DeferReason::PriorObligationsRemain(1))
        ));
        let hreq = handoff_req(vec![target("telar/shared")], "op-empty-reload");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::PriorObligationsRemain(1))
        ));
        let mut clear_obs = fx.clean_consumers();
        clear_obs.exit_proofs.push(proof_exited(
            "att-rev",
            "l-rev",
            rev_grant,
            vec![((fx.root_str("cache"), String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy().reconcile(&[], &fx.observer(clear_obs)),
            PolicyDecision::Admitted(_)
        ));
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::EmptyPass
        ));
    }

    #[test]
    fn generation_change_rejects_stale_expected_generation() {
        let mut fx = Fixture::new("cache-use-generation", &[decl_shared("telar/gen")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/gen");
        fx.enroll_clean(&[target("telar/gen")]);
        let obs = fx.observer(fx.clean_consumers());

        let transfer = handoff_req(
            vec![TargetSpec {
                expected_generation: Some(0),
                ..target("telar/gen")
            }],
            "op-transfer-0",
        );
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&transfer, &obs, |_| (HandoffAction::Transfer, ())),
            PolicyDecision::Admitted(())
        ));
        fx.create_tagged_dir("cache", "telar/gen");

        let stale = shared_req(
            vec![TargetSpec {
                expected_generation: Some(0),
                ..target("telar/gen")
            }],
            sid.as_str(),
            "att-stale-gen",
            "launch-gen",
        );
        assert!(matches!(
            fx.policy().try_shared_use(&stale, &obs),
            PolicyDecision::Denied(DenyReason::GenerationMismatch {
                expected: 0,
                actual: 1,
                ..
            })
        ));
        assert_eq!(fx.observe_ready().uses(), []);

        let fresh = shared_req(
            vec![TargetSpec {
                expected_generation: Some(1),
                ..target("telar/gen")
            }],
            sid.as_str(),
            "att-fresh-gen",
            "launch-gen",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&fresh, &obs));
        assert_eq!(permit.paths()[0].generation, 1);
        permit.cancel_before_exposure().unwrap();
    }

    #[test]
    fn overlap_plugin_process_and_unknown_baseline_denied() {
        let mut fx = Fixture::new(
            "cache-use-overlap-plugin",
            &[decl_shared("telar/shared"), decl_shared("telar/future-out")],
        );
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");

        let mut unknown = fx.clean_consumers();
        unknown.baseline = Some(BaselineStatus::Unknown(String::from("pre-existing")));
        assert!(matches!(
            fx.policy()
                .enroll(&[target("telar/shared")], &[], &fx.observer(unknown)),
            EnrollOutcome::Denied(DenyReason::UnknownBaseline(_))
        ));

        fx.enroll_clean(&[target("telar/shared"), target("telar/future-out")]);
        let future_req = shared_req(
            vec![target("telar/future-out")],
            sid.as_str(),
            "att-f",
            "l-f",
        );
        let obs = fx.observer(fx.clean_consumers());
        let future_permit = expect_admitted(fx.policy().try_shared_use(&future_req, &obs));
        assert!(!fx.granted_dir().join("cache/telar/future-out").exists());
        future_permit.cancel_before_exposure().unwrap();

        let listed = expect_admitted(fx.policy().enumerate_consumers(
            &[target("telar/shared")],
            &[],
            &fx.observer(fx.clean_consumers()),
        ));
        assert!(
            listed
                .iter()
                .any(|c| { c.actor == "worker" && c.route == "seating" && c.paths.contains(&dir) })
        );
        assert_plugin_and_process_overlaps(&mut fx);
        assert_publisher_worker_and_host_overlaps(&mut fx, &dir);
    }

    fn assert_plugin_and_process_overlaps(fx: &mut Fixture) {
        let hreq = handoff_req(vec![target("telar/shared")], "op-overlap");
        let mut unmediated = fx.clean_consumers();
        unmediated.plugin_accesses.push(PluginAccess {
            piece: String::from("other/action/a/1"),
            grantee: String::from("other"),
            root: String::from("cache"),
            mediated: Mediation::Unmediated,
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(unmediated), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::OverlappingPluginAccess(_))
        ));
        let mut mediated = fx.clean_consumers();
        mediated.plugin_accesses.push(PluginAccess {
            piece: String::from("other/action/a/1"),
            grantee: String::from("other"),
            root: String::from("cache"),
            mediated: Mediation::Mediated,
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(mediated), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_files_and_process_grants(fx, &hreq);
    }

    fn assert_files_and_process_grants(fx: &mut Fixture, hreq: &HandoffRequest) {
        fx.add_other_grantee_files("reader", "cache", FilesGrantMode::Read);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::OverlappingFilesGrant { .. })
        ));
        fx.grants_json.remove("reader");
        fx.rebuild_spec();
        fx.add_process_grant("guild", "/usr/bin/env");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::UnconfinedProcessAccess { .. })
        ));
        let mut confined = fx.clean_consumers();
        confined.process_confinement = Confinement::ProvenConfined;
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &fx.observer(confined), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        fx.grants_json
            .get_mut("guild")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("process");
        fx.rebuild_spec();
    }

    fn assert_publisher_worker_and_host_overlaps(fx: &mut Fixture, dir: &Path) {
        let hreq = handoff_req(vec![target("telar/shared")], "op-pub-host");
        let mut non_pub = fx.clean_consumers();
        non_pub.publishers.push(PublisherEntry {
            id: String::from("ext-pub"),
            participation: PublisherParticipation::CannotParticipate,
            state: PublisherState::Active,
            reachable_paths: vec![dir.to_path_buf()],
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(non_pub), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::NonParticipatingPublisher(_))
        ));

        let mut bad_out = hreq.clone();
        bad_out.worker_outputs.push(abs_output(
            "CARGO_TARGET_DIR",
            fx.home.state_dir.join("outside-target"),
        ));
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &bad_out,
                &fx.observer(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        let mut rel_no_base = hreq.clone();
        rel_no_base.worker_outputs.push(WorkerOutput {
            label: String::from("CARGO_TARGET_DIR"),
            path: PathBuf::from("nested/out"),
            base: None,
        });
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &rel_no_base,
                &fx.observer(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        assert_covered_worker_and_legacy_overlap(fx, dir, hreq);
    }

    fn assert_covered_worker_and_legacy_overlap(
        fx: &mut Fixture,
        dir: &Path,
        mut good_out: HandoffRequest,
    ) {
        good_out
            .worker_outputs
            .push(abs_output("CARGO_TARGET_DIR", dir.join("debug")));
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &good_out,
                &fx.observer(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));

        let shared_cache_dir = fx.home.state_dir.join("shared-caches").join("cargo");
        fs::create_dir_all(&shared_cache_dir).unwrap();
        fx.config.shared_caches.insert(
            String::from("cargo"),
            SharedCacheConfig { max_bytes: 1_024 },
        );
        let link_target = fx.granted_dir().join("cache/telar/future-out");
        symlink(&shared_cache_dir, &link_target).unwrap();
        let legacy = handoff_req(vec![target("telar/future-out")], "op-legacy");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&legacy, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::UnmediatedHostOverlap(_))
        ));
        fs::remove_file(&link_target).unwrap();
    }

    #[test]
    fn worker_output_case_mismatch_denied_while_real_child_admitted() {
        let mut fx = Fixture::new("cache-use-case-containment", &[decl_shared("telar/shared")]);
        let _sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let mut good = handoff_req(vec![target("telar/shared")], "op-real-child");
        good.worker_outputs
            .push(abs_output("CARGO_TARGET_DIR", dir.join("debug")));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&good, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));

        let mut wrong_case = handoff_req(vec![target("telar/shared")], "op-case-alias");
        wrong_case.worker_outputs.push(abs_output(
            "CARGO_TARGET_DIR",
            fx.granted_dir().join("cache/telar/SHARED/debug"),
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&wrong_case, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
    }

    #[test]
    fn worker_output_symlink_escape_and_post_acquire_swap_denied() {
        let mut fx = Fixture::new(
            "cache-use-symlink-containment",
            &[decl_shared("telar/shared")],
        );
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        let outside = fx.home.state_dir.join("outside-escape");
        fs::create_dir_all(&outside).unwrap();
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let escape_link = dir.join("escape");
        symlink(&outside, &escape_link).unwrap();
        for (idx, escaped) in [escape_link.clone(), escape_link.join("sub")]
            .into_iter()
            .enumerate()
        {
            let mut sreq = shared_req(
                vec![target("telar/shared")],
                sid.as_str(),
                &format!("att-sym-{idx}"),
                &format!("l-sym-{idx}"),
            );
            sreq.worker_outputs
                .push(abs_output("CARGO_TARGET_DIR", escaped));
            assert!(matches!(
                fx.policy().try_shared_use(&sreq, &obs),
                PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
            ));
        }
        fs::remove_file(&escape_link).unwrap();
        assert_symlink_swap_caught_under_protection(&fx, (&dir, &outside), sid.as_str());
    }

    #[test]
    fn hard_linked_worker_output_denied_while_single_link_control_admitted() {
        let mut fx = Fixture::new(
            "cache-use-hardlink-containment",
            &[decl_shared("telar/shared")],
        );
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        let outside = fx.home.state_dir.join("outside-hardlink.bin");
        fs::write(&outside, b"outside-secret").unwrap();
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let hardlink_leaf = dir.join("debug");
        fs::hard_link(&outside, &hardlink_leaf).unwrap();
        let mut linked_req = shared_req(
            vec![target("telar/shared")],
            sid.as_str(),
            "att-hardlink",
            "l-hardlink",
        );
        linked_req
            .worker_outputs
            .push(abs_output("CARGO_TARGET_DIR", hardlink_leaf.clone()));
        assert!(matches!(
            fx.policy().try_shared_use(&linked_req, &obs),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);

        fs::remove_file(&hardlink_leaf).unwrap();
        fs::write(&hardlink_leaf, b"single-link-control").unwrap();
        let mut single_req = shared_req(
            vec![target("telar/shared")],
            sid.as_str(),
            "att-single-link",
            "l-single-link",
        );
        single_req
            .worker_outputs
            .push(abs_output("CARGO_TARGET_DIR", hardlink_leaf));
        let permit = expect_admitted(fx.policy().try_shared_use(&single_req, &obs));
        permit.cancel_before_exposure().unwrap();
    }

    struct SwapObserver {
        calls: AtomicUsize,
        handle: ControlledObserver,
        link_path: PathBuf,
        outside: PathBuf,
    }

    impl PolicyObserver for SwapObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 2 && !self.link_path.exists() {
                symlink(&self.outside, &self.link_path)
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
            }
            self.handle.snapshot()
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    fn assert_symlink_swap_caught_under_protection(
        fx: &Fixture,
        (dir, outside): (&Path, &Path),
        seat: &str,
    ) {
        let link_path = dir.join("late-sub");
        let swap_obs = SwapObserver {
            calls: AtomicUsize::new(0),
            handle: fx.clean_observer(),
            link_path: link_path.clone(),
            outside: outside.to_path_buf(),
        };
        let mut late_req = shared_req(
            vec![target("telar/shared")],
            seat,
            "att-late-symlink",
            "l-late-symlink",
        );
        late_req
            .worker_outputs
            .push(abs_output("CARGO_TARGET_DIR", link_path.join("debug")));
        assert!(matches!(
            fx.policy().try_shared_use(&late_req, &swap_obs),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }
}
