#[cfg(test)]
mod tests {
    use super::super::disk::{
        DiskInspect, MeasuredDisk, ReclaimCandidate, ReclaimClass, ReclaimPlan, ReclaimRefusal,
        SEAT_TEMP_UNREADABLE_REASON, is_managed_seat_temp_descendant, measure_disk_usage,
        overlap_disk, plan_reclaim,
    };
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use std::ffi::OsStr;
    use std::fs::{self, Permissions};
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_powers::files::DirSize;
    use telar_scratch::{Scratch, scratch};
    use telar_view::build::{DiskInput, DiskLowerBoundInput, DiskUsageInput};
    use telar_view::doc::LowerBoundOverBudget;

    const GIB: u64 = 1 << 30;

    fn usage(budget_gib: u64, share: u64, state: u64) -> MeasuredDisk {
        MeasuredDisk::new(share, state, budget_gib.checked_mul(GIB).unwrap()).unwrap()
    }

    fn cand(class: ReclaimClass, key: &str, bytes: u64) -> ReclaimCandidate {
        ReclaimCandidate {
            class,
            key: key.to_owned(),
            bytes,
        }
    }

    fn keys(plan: &ReclaimPlan) -> Vec<&str> {
        plan.selected.iter().map(|c| c.key.as_str()).collect()
    }

    #[test]
    fn ended_seat_output_alone_covers_an_eight_gib_overage() {
        let plan = plan_reclaim(
            &usage(50, GIB, 57 * GIB),
            vec![
                cand(ReclaimClass::IdleShared, "shared", 16 * GIB),
                cand(ReclaimClass::EndedSeat, "seat", 12 * GIB),
            ],
        )
        .unwrap();
        assert_eq!(keys(&plan), ["seat"]);
        assert_eq!(plan.required_bytes, 8 * GIB);
        assert_eq!(plan.proposed_bytes, 12 * GIB);
        assert_eq!(plan.protected_bytes, 30 * GIB);
        assert_eq!(plan.headroom_bytes, 20 * GIB);
        assert_eq!(plan.residual_bytes, 0);
    }

    #[test]
    fn too_little_disposable_output_reports_the_residual() {
        let plan = plan_reclaim(
            &usage(50, 0, 63 * GIB),
            vec![cand(ReclaimClass::IdleShared, "shared", 8 * GIB)],
        )
        .unwrap();
        assert_eq!(keys(&plan), ["shared"]);
        assert_eq!(plan.required_bytes, 13 * GIB);
        assert_eq!(plan.residual_bytes, 5 * GIB);
        assert_eq!(plan.protected_bytes, 55 * GIB);
        assert_eq!(plan.headroom_bytes, 0);
    }

    #[test]
    fn protected_growth_beyond_the_budget_leaves_zero_headroom() {
        let plan = plan_reclaim(
            &usage(50, 10 * GIB, 50 * GIB),
            vec![cand(ReclaimClass::EndedSeat, "seat", 4 * GIB)],
        )
        .unwrap();
        assert_eq!(plan.protected_bytes, 56 * GIB);
        assert_eq!(plan.headroom_bytes, 0);
        assert_eq!(keys(&plan), ["seat"]);
        assert_eq!(plan.residual_bytes, 6 * GIB);
    }

    #[test]
    fn several_caches_crossing_one_cap_take_the_shortest_stable_prefix() {
        let plan = plan_reclaim(
            &usage(50, 0, 70 * GIB),
            vec![
                cand(ReclaimClass::IdleShared, "shared-b", 6 * GIB),
                cand(ReclaimClass::IdleShared, "shared-a", 6 * GIB),
                cand(ReclaimClass::IdleShared, "shared-big", 9 * GIB),
                cand(ReclaimClass::EndedSeat, "seat-small", 2 * GIB),
                cand(ReclaimClass::EndedSeat, "seat-big", 5 * GIB),
                cand(ReclaimClass::EndedSeat, "seat-empty", 0),
            ],
        )
        .unwrap();
        assert_eq!(
            keys(&plan),
            ["seat-big", "seat-small", "shared-big", "shared-a"]
        );
        assert_eq!(plan.proposed_bytes, 22 * GIB);
        assert_eq!(plan.residual_bytes, 0);
    }

    #[test]
    fn usage_equal_to_the_budget_needs_nothing() {
        let plan = plan_reclaim(
            &usage(50, 0, 50 * GIB),
            vec![cand(ReclaimClass::EndedSeat, "seat", GIB)],
        )
        .unwrap();
        assert_eq!(
            usage(50, 0, 50 * GIB).report(),
            DiskInput::Complete(DiskUsageInput {
                total_bytes: 50 * GIB,
                share_bytes: 0,
                state_bytes: 50 * GIB,
                budget_bytes: 50 * GIB,
                over_budget: false,
            })
        );
        assert_eq!(plan.required_bytes, 0);
        assert_eq!(keys(&plan), Vec::<&str>::new());
        assert_eq!(plan.headroom_bytes, GIB);
        let over = plan_reclaim(
            &usage(50, 1, 50 * GIB),
            vec![cand(ReclaimClass::EndedSeat, "seat", GIB)],
        )
        .unwrap();
        assert_eq!(over.required_bytes, 1);
        assert_eq!(keys(&over), ["seat"]);
    }

    #[test]
    fn inconsistent_inventories_never_produce_a_plan() {
        let base = usage(50, GIB, 60 * GIB);
        assert_eq!(
            plan_reclaim(
                &base,
                vec![
                    cand(ReclaimClass::EndedSeat, "same", GIB),
                    cand(ReclaimClass::IdleShared, "same", GIB),
                ],
            ),
            Err(ReclaimRefusal::DuplicateKey(String::from("same")))
        );
        assert_eq!(
            plan_reclaim(&base, vec![cand(ReclaimClass::EndedSeat, "seat", 61 * GIB)]),
            Err(ReclaimRefusal::InconsistentInventory {
                disposable_bytes: 61 * GIB,
                state_bytes: 60 * GIB,
            })
        );
        assert_eq!(
            plan_reclaim(
                &base,
                vec![
                    cand(ReclaimClass::EndedSeat, "a", u64::MAX),
                    cand(ReclaimClass::EndedSeat, "b", 1),
                ],
            ),
            Err(ReclaimRefusal::Overflow)
        );
    }

    #[test]
    fn unverifiable_measurements_never_reach_a_plan() {
        for (share, state) in [(0, u64::MAX), (u64::MAX, 0)] {
            let refused = MeasuredDisk::new(share, state, GIB).unwrap_err();
            assert!(refused.contains("cannot be verified"), "{refused}");
        }
        let overflow = MeasuredDisk::new(u64::MAX - 1, 2, GIB).unwrap_err();
        assert!(overflow.contains("overflows"), "{overflow}");
        let exact = MeasuredDisk::new(u64::MAX - 1, 1, GIB).unwrap();
        assert_eq!(exact.exact_total_bytes(), Some(u64::MAX));
        let plan = plan_reclaim(&exact, vec![cand(ReclaimClass::EndedSeat, "seat", 1)]).unwrap();
        assert_eq!(keys(&plan), ["seat"]);
        assert_eq!(plan.required_bytes, u64::MAX - GIB);
        assert_eq!(plan.residual_bytes, u64::MAX - GIB - 1);
    }

    struct PermGuard(Vec<PathBuf>);

    impl PermGuard {
        fn lock(&mut self, path: &Path, mode: u32) {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            self.0.push(path.to_path_buf());
        }

        fn restore_all(&mut self) {
            for path in self.0.drain(..).rev() {
                drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
            }
        }
    }

    impl Drop for PermGuard {
        fn drop(&mut self) {
            self.restore_all();
        }
    }

    fn isolated_home(tag: &str) -> (Scratch, InstallationHome) {
        let root = scratch(tag).unwrap();
        let env = CliEnv {
            xdg_config_home: Some(root.join("xdg-config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("xdg-data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("xdg-state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        };
        let home = InstallationHome::resolve("demo", &env).unwrap();
        fs::create_dir_all(&home.share_dir).unwrap();
        fs::create_dir_all(&home.state_dir).unwrap();
        (root, home)
    }

    fn seed_order_fixture(home: &InstallationHome) -> (PathBuf, PermGuard) {
        let locked = home.state_dir.join("seat-roots/s-000001/tmp/locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(home.share_dir.join("trail.bin"), vec![0_u8; 30]).unwrap();
        fs::write(
            home.state_dir.join("seat-roots/s-000001/tmp/open.bin"),
            vec![1_u8; 50],
        )
        .unwrap();
        fs::write(locked.join("hidden.bin"), vec![2_u8; 40]).unwrap();
        let mut guard = PermGuard(Vec::new());
        guard.lock(&locked, 0o300);
        assert!(fs::read_dir(&locked).is_err());
        (locked, guard)
    }

    #[test]
    fn disk_incomplete_predicate_accepts_only_canonical_seat_temp_descendants() {
        assert!(is_managed_seat_temp_descendant(Path::new(
            "seat-roots/s-000001/tmp/a"
        )));
        assert!(is_managed_seat_temp_descendant(Path::new(
            "seat-roots/s-000001/tmp/a/b/c"
        )));
        #[cfg(unix)]
        {
            let non_utf8 = Path::new("seat-roots/s-000001/tmp").join(OsStr::from_bytes(&[0xff]));
            assert!(is_managed_seat_temp_descendant(&non_utf8));
        }
        for rejected in [
            "",
            "seat-roots",
            "seat-roots/s-000001",
            "seat-roots/s-000001/tmp",
            "seat-roots/s-000001/work/a",
            "seat-roots/s-000001/cache/a",
            "seat-roots/s-000001/tmp2/a",
            "seat-roots/s-000001/TMP/a",
            "seat-roots/s-1/tmp/a",
            "seat-roots/s-0000001/tmp/a",
            "seat-roots/S-000001/tmp/a",
            "seat-roots/other/tmp/a",
            "seat-roots-2/s-000001/tmp/a",
            "x/seat-roots/s-000001/tmp/a",
            "/seat-roots/s-000001/tmp/a",
            "seat-roots/s-000001/tmp/..",
            "seat-roots/s-000001/tmp/.",
            "seat-roots/s-000001/tmp/a/../b",
        ] {
            assert!(
                !is_managed_seat_temp_descendant(Path::new(rejected)),
                "must reject {rejected:?}"
            );
        }
    }

    fn assert_incomplete_refuses_all_inventories(measured: &MeasuredDisk, state: u64) {
        for inventory in [
            Vec::new(),
            vec![cand(ReclaimClass::EndedSeat, "seat", 50)],
            vec![
                cand(ReclaimClass::EndedSeat, "dup", 10),
                cand(ReclaimClass::IdleShared, "dup", 10),
            ],
            vec![
                cand(ReclaimClass::EndedSeat, "max", u64::MAX),
                cand(ReclaimClass::IdleShared, "one", 1),
            ],
            vec![cand(
                ReclaimClass::EndedSeat,
                "too-big",
                state.saturating_add(1),
            )],
        ] {
            assert_eq!(
                plan_reclaim(measured, inventory),
                Err(ReclaimRefusal::IncompleteMeasurement)
            );
        }
    }

    #[test]
    fn disk_incomplete_measurements_refuse_planning_before_arithmetic_and_reject_overflow() {
        for (share, state) in [(0, u64::MAX), (u64::MAX, 0), (u64::MAX - 1, 2)] {
            let err = MeasuredDisk::from_scan(
                share,
                DirSize {
                    bytes: state,
                    incomplete: true,
                },
                100,
            )
            .unwrap_err();
            assert!(err.contains("overflows"), "{err}");
        }
        for (share, state, budget, expected_over) in [
            (30, 50, 100, LowerBoundOverBudget::Unknown),
            (30, 70, 100, LowerBoundOverBudget::Unknown),
            (30, 90, 100, LowerBoundOverBudget::Proven),
        ] {
            let measured = MeasuredDisk::from_scan(
                share,
                DirSize {
                    bytes: state,
                    incomplete: true,
                },
                budget,
            )
            .unwrap();
            assert!(!measured.is_complete());
            assert_eq!(measured.exact_total_bytes(), None);
            assert_eq!(
                measured.report(),
                DiskInput::LowerBound(DiskLowerBoundInput {
                    total_bytes_at_least: share + state,
                    share_bytes: share,
                    state_bytes_at_least: state,
                    budget_bytes: budget,
                    over_budget: expected_over,
                    reason: String::from(SEAT_TEMP_UNREADABLE_REASON),
                })
            );
            assert_incomplete_refuses_all_inventories(&measured, state);
        }
    }

    fn assert_exact_over_budget_120(measured: &MeasuredDisk) {
        assert!(measured.is_complete());
        assert_eq!(measured.exact_total_bytes(), Some(120));
        assert_eq!(
            measured.report(),
            DiskInput::Complete(DiskUsageInput {
                total_bytes: 120,
                share_bytes: 30,
                state_bytes: 90,
                budget_bytes: 100,
                over_budget: true,
            })
        );
        let plan = plan_reclaim(measured, vec![cand(ReclaimClass::EndedSeat, "seat", 30)]).unwrap();
        assert_eq!(plan.required_bytes, 20);
    }

    #[test]
    fn disk_incomplete_order_a_measure_then_restore() {
        let (_root, home) = isolated_home("disk-order-a");
        let (locked, mut guard) = seed_order_fixture(&home);
        let mut trace = Vec::new();
        let first = measure_disk_usage(&home, 100).unwrap();
        trace.push("scan_denied");
        assert!(!first.is_complete());
        assert_eq!(first.exact_total_bytes(), None);
        assert_eq!(
            first.report(),
            DiskInput::LowerBound(DiskLowerBoundInput {
                total_bytes_at_least: 80,
                share_bytes: 30,
                state_bytes_at_least: 50,
                budget_bytes: 100,
                over_budget: LowerBoundOverBudget::Unknown,
                reason: String::from(SEAT_TEMP_UNREADABLE_REASON),
            })
        );
        assert_eq!(
            plan_reclaim(&first, vec![cand(ReclaimClass::EndedSeat, "seat", 20)]),
            Err(ReclaimRefusal::IncompleteMeasurement)
        );
        guard.restore_all();
        assert!(fs::read_dir(&locked).is_ok());
        trace.push("restored");
        let second = measure_disk_usage(&home, 100).unwrap();
        trace.push("scan_exact");
        assert_exact_over_budget_120(&second);
        assert_eq!(trace, vec!["scan_denied", "restored", "scan_exact"]);
    }

    #[test]
    fn disk_incomplete_order_b_restore_then_measure() {
        let (_root, home) = isolated_home("disk-order-b");
        let (locked, mut guard) = seed_order_fixture(&home);
        let mut trace = Vec::new();
        guard.restore_all();
        assert!(fs::read_dir(&locked).is_ok());
        trace.push("restored");
        let first = measure_disk_usage(&home, 100).unwrap();
        trace.push("scan_exact");
        assert_exact_over_budget_120(&first);
        assert_eq!(trace, vec!["restored", "scan_exact"]);
    }

    #[test]
    fn disk_0400_on_tmp_root_with_nested_entry_fails_hard_while_0400_on_child_is_lower_bound() {
        let (_root, home) = isolated_home("disk-0400-boundary");
        fs::create_dir_all(&home.share_dir).unwrap();
        fs::write(home.share_dir.join("share.bin"), vec![0_u8; 10]).unwrap();
        let tmp = home.state_dir.join("seat-roots/s-000001/tmp");
        let child = tmp.join("c1");
        fs::create_dir_all(child.join("n")).unwrap();
        fs::write(child.join("n/hidden.bin"), vec![1_u8; 40]).unwrap();
        fs::write(tmp.join("open.bin"), vec![2_u8; 20]).unwrap();

        let mut guard = PermGuard(Vec::new());
        guard.lock(&tmp, 0o400);
        let err = measure_disk_usage(&home, 100).unwrap_err();
        assert!(err.contains("state directory"), "{err}");
        guard.restore_all();

        guard.lock(&child, 0o400);
        let partial = measure_disk_usage(&home, 100).unwrap();
        assert!(!partial.is_complete());
        assert_eq!(
            partial.report(),
            DiskInput::LowerBound(DiskLowerBoundInput {
                total_bytes_at_least: 30,
                share_bytes: 10,
                state_bytes_at_least: 20,
                budget_bytes: 100,
                over_budget: LowerBoundOverBudget::Unknown,
                reason: String::from(SEAT_TEMP_UNREADABLE_REASON),
            })
        );
    }

    fn measured_total(disk: &DiskInspect) -> u64 {
        match disk {
            DiskInspect::Measured(DiskInput::Complete(d)) => d.total_bytes,
            DiskInspect::Measured(DiskInput::LowerBound(_))
            | DiskInspect::Unverified(_)
            | DiskInspect::Unreadable(_) => u64::MAX,
        }
    }

    #[test]
    fn disk_scan_launched_after_a_state_write_counts_that_write() {
        let (_root, home) = isolated_home("disk-overlap-started");
        let ((), (disk, err)) = overlap_disk(&home, Some(1000), |launch| {
            fs::write(home.state_dir.join("turn.json"), vec![0_u8; 70]).unwrap();
            launch.start();
        });
        assert!(err.is_none());
        assert_eq!(measured_total(&disk), 70);
    }

    #[test]
    fn disk_scan_never_launched_runs_after_the_caller_and_counts_its_writes() {
        let (_root, home) = isolated_home("disk-overlap-unlaunched");
        let ((), (disk, err)) = overlap_disk(&home, Some(1000), |_| {
            fs::write(home.state_dir.join("turn.json"), vec![0_u8; 70]).unwrap();
        });
        assert!(err.is_none());
        assert_eq!(measured_total(&disk), 70);
    }

    #[test]
    fn disk_without_a_budget_is_unverified_even_when_launched() {
        let (_root, home) = isolated_home("disk-overlap-no-budget");
        let ((), (disk, err)) = overlap_disk(&home, None, |launch| {
            launch.start();
            launch.start();
        });
        assert!(err.is_none());
        assert!(matches!(disk, DiskInspect::Unverified(_)));
    }
}
