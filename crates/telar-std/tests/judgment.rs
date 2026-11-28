#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{DataMap, EvaluatorId, parse_exact_json};
    use telar_core::world::{CheckEvaluator, EvaluatorRegistry};

    fn registry() -> EvaluatorRegistry {
        let mut registry = EvaluatorRegistry::new();
        telar_std::register_evaluators(&mut registry);
        registry
    }

    fn run(id: &str, args: &Value) -> Result<bool, String> {
        let parsed = parse_exact_json(&args.to_string()).map_err(|e| e.to_string())?;
        let map: DataMap = parsed
            .as_object()
            .cloned()
            .ok_or("args must be an object")?;
        let id = EvaluatorId::new(id).map_err(|e| e.to_string())?;
        let evaluation = registry().evaluate(&id, &map).map_err(|e| e.to_string())?;
        Ok(evaluation.holds())
    }

    #[test]
    fn compare_orders_numbers_and_strings_and_refuses_mixed_kinds() {
        let id = "telar.std/compare/1";
        let case = |left: Value, op: &str, right: Value| {
            run(id, &json!({"left": left, "op": op, "right": right}))
        };
        for (left, op, right, want) in [
            (json!(2), "gt", json!(1), true),
            (json!(2), "le", json!(1), false),
            (json!(1), "ge", json!(1.0), true),
            (json!(1), "lt", json!(2), true),
            (json!("a"), "lt", json!("b"), true),
            (json!("a"), "eq", json!("a"), true),
            (json!("a"), "ne", json!(1), true),
            (json!({"k": 1}), "eq", json!({"k": 1}), true),
        ] {
            assert_eq!(
                case(left.clone(), op, right.clone()),
                Ok(want),
                "{left} {op} {right}"
            );
        }
        assert!(case(json!("a"), "lt", json!(1)).is_err());
        assert!(case(json!(1), "between", json!(2)).is_err());
    }

    fn ladder(rung: u32, probability: f64, expect: &Value) -> Result<bool, String> {
        run(
            "telar.std/ladder/1",
            &json!({
                "answers": [{"option": "yes", "probability": probability}],
                "params": {"thresholds": [0.9, 0.8]},
                "rung": rung, "rungCount": 3, "expect": expect
            }),
        )
    }

    #[test]
    fn ladder_settles_at_or_above_the_threshold_and_always_at_the_last_rung() {
        let settle = json!({"kind": "settle", "outcome": "yes"});
        let carry_on = json!({"kind": "continue"});
        assert_eq!(ladder(0, 0.9, &settle), Ok(true));
        assert_eq!(ladder(0, 0.9, &carry_on), Ok(false));
        assert_eq!(ladder(0, 0.89, &carry_on), Ok(true));
        assert_eq!(ladder(0, 0.89, &settle), Ok(false));
        assert_eq!(ladder(1, 0.8, &settle), Ok(true));
        assert_eq!(ladder(2, 0.0, &settle), Ok(true));
        assert_eq!(ladder(2, 0.0, &carry_on), Ok(false));
    }

    #[test]
    fn ladder_distinguishes_an_outcome_named_continue_from_continuing() {
        let outcome = json!({"kind": "settle", "outcome": "continue"});
        assert_eq!(ladder(2, 0.5, &outcome), Ok(false));
        assert!(ladder(0, 0.5, &json!({"kind": "stop"})).is_err());
        assert!(ladder(0, 0.5, &json!({"kind": "settle"})).is_err());
    }

    fn admit(id: &str, literals: &Value) -> Result<(), String> {
        let parsed = parse_exact_json(&literals.to_string()).map_err(|e| e.to_string())?;
        let map: DataMap = parsed.as_object().cloned().ok_or("not an object")?;
        let id = EvaluatorId::new(id).map_err(|e| e.to_string())?;
        registry().admit_literals(&id, &map)
    }

    #[test]
    fn a_ladder_needs_one_threshold_per_non_final_rung_at_admission() {
        let id = "telar.std/ladder/1";
        let with = |count: u32, thresholds: Value| {
            admit(
                id,
                &json!({"rungCount": count, "params": {"thresholds": thresholds}}),
            )
        };
        assert_eq!(with(3, json!([0.9, 0.8])), Ok(()));
        assert_eq!(with(1, json!([])), Ok(()));
        let short = with(3, json!([0.9])).unwrap_err();
        assert!(short.contains("2 thresholds"), "{short}");
        assert!(with(3, json!([])).is_err());
        assert!(with(2, json!("x")).is_err());
        assert_eq!(admit(id, &json!({})), Ok(()));
        assert_eq!(admit("telar.std/compare/1", &json!({"op": "gt"})), Ok(()));
    }

    #[test]
    fn a_ladder_admits_only_numeric_thresholds_exactly_one_per_non_final_rung() {
        let id = "telar.std/ladder/1";
        let with = |thresholds: Value| {
            admit(
                id,
                &json!({"rungCount": 3, "params": {"thresholds": thresholds}}),
            )
        };
        let strings = with(json!(["x", "y"])).unwrap_err();
        assert!(strings.contains("numbers"), "{strings}");
        assert!(with(json!([0.9, "y"])).is_err());
        let extra = with(json!([0.9, 0.8, 0.7])).unwrap_err();
        assert!(extra.contains("needs 2 thresholds"), "{extra}");
        assert!(extra.contains("got 3"), "{extra}");
        let unknown_count = admit(id, &json!({"params": {"thresholds": ["x"]}}));
        assert!(unknown_count.is_err(), "{unknown_count:?}");
    }

    #[test]
    fn a_ladder_refuses_a_threshold_that_is_not_a_number_at_evaluation() {
        let args = |threshold: Value| {
            json!({
                "answers": [{"option": "no", "probability": 0.99}],
                "params": {"thresholds": [threshold, 0.8]},
                "rung": 0, "rungCount": 3, "expect": {"kind": "continue"}
            })
        };
        assert_eq!(run("telar.std/ladder/1", &args(json!(0.9))), Ok(false));
        assert!(run("telar.std/ladder/1", &args(json!("x"))).is_err());
    }
}
