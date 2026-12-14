#[cfg(test)]
mod tests {
    use super::super::disk::{
        MeasuredDisk, ReclaimCandidate, ReclaimClass, ReclaimPlan, ReclaimRefusal, plan_reclaim,
    };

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
        assert!(!usage(50, 0, 50 * GIB).usage().over_budget);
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
        assert_eq!(exact.total_bytes(), u64::MAX);
        let plan = plan_reclaim(&exact, vec![cand(ReclaimClass::EndedSeat, "seat", 1)]).unwrap();
        assert_eq!(keys(&plan), ["seat"]);
        assert_eq!(plan.required_bytes, u64::MAX - GIB);
        assert_eq!(plan.residual_bytes, u64::MAX - GIB - 1);
    }
}
