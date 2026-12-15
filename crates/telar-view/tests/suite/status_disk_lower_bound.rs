#[cfg(test)]
mod tests {
    use crate::both_ways::tests::{both_ways_status, sample_status_inputs};
    use serde_json::{Value, json};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_core::world::TimestampMs;
    use telar_view::build::{DiskInput, DiskLowerBoundInput, DiskUsageInput, status};
    use telar_view::doc::LowerBoundOverBudget;
    use telar_view::layout::{Layout, Toggle};
    use telar_view::render;

    const STATUS_V2_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.status.v2.schema.json");

    fn render_lower_bound_case(lb: DiskLowerBoundInput, now: TimestampMs) -> (Value, String) {
        let lay = Layout {
            width: Some(120),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let mut inputs = sample_status_inputs(now);
        inputs.instances[0].disk = Some(DiskInput::LowerBound(lb));
        let doc = status(&inputs);
        let json_out = render::json(&doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_out).unwrap());
        assert!(errs.is_empty(), "{json_out}: {errs:?}");
        let lines = render::status(&doc, &lay);
        both_ways_status(&doc, &lines, now).unwrap();
        (
            serde_json::from_str(&json_out).unwrap(),
            render::plain(&lines),
        )
    }

    fn base_status_json_without_disk(now: TimestampMs) -> String {
        let mut inputs = sample_status_inputs(now);
        inputs.instances[0].disk = None;
        render::json(&status(&inputs)).unwrap()
    }

    #[test]
    fn status_doc_v2_over_budget_disk_holds_both_ways_and_schema() {
        let now = TimestampMs::new(1_796_800_000_000);
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut over_inputs = sample_status_inputs(now);
        over_inputs.instances[0].disk = Some(DiskInput::Complete(DiskUsageInput {
            total_bytes: 60_000_000_000,
            share_bytes: 10_000_000_000,
            state_bytes: 50_000_000_000,
            budget_bytes: 53_687_091_200,
            over_budget: true,
        }));
        let over_doc = status(&over_inputs);
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let over_json = render::json(&over_doc).unwrap();
        let over_errs = validate_json_schema(&schema, &[], &parse_exact_json(&over_json).unwrap());
        assert!(over_errs.is_empty(), "{over_json}: {over_errs:?}");
        let over_lines = render::status(&over_doc, &lay);
        both_ways_status(&over_doc, &over_lines, now).unwrap();
        let over_text = render::plain(&over_lines);
        assert!(over_text.contains("[over budget]"), "{over_text}");
    }

    #[test]
    fn status_doc_v2_disk_lower_bound_holds_both_ways_and_schema() {
        let now = TimestampMs::new(1_796_800_000_000);
        let (unknown_val, unknown_text) = render_lower_bound_case(
            DiskLowerBoundInput {
                total_bytes_at_least: 12_999_999,
                share_bytes: 2_202_009,
                state_bytes_at_least: 10_797_990,
                budget_bytes: 53_687_091_200,
                over_budget: LowerBoundOverBudget::Unknown,
                reason: String::from("seat temporary data unreadable"),
            },
            now,
        );
        assert!(unknown_val["instances"][0].get("disk").is_none());
        assert_eq!(
            unknown_val["instances"][0]["diskLowerBound"]["overBudget"],
            Value::Null
        );
        assert!(
            unknown_text.contains(
                "  disk  at least 12999999 B / 50.0 GiB (share 2.1 MiB, state at least 10797990 B) [incomplete] · seat temporary data unreadable"
            ),
            "{unknown_text}"
        );
        assert!(!unknown_text.contains("[over budget]"), "{unknown_text}");

        let (proven_val, proven_text) = render_lower_bound_case(
            DiskLowerBoundInput {
                total_bytes_at_least: 60_000_000_000,
                share_bytes: 10_000_000_000,
                state_bytes_at_least: 50_000_000_000,
                budget_bytes: 53_687_091_200,
                over_budget: LowerBoundOverBudget::Proven,
                reason: String::from("seat temporary data unreadable"),
            },
            now,
        );
        assert!(proven_val["instances"][0].get("disk").is_none());
        assert_eq!(
            proven_val["instances"][0]["diskLowerBound"]["overBudget"],
            Value::Bool(true)
        );
        assert!(
            proven_text.contains("[incomplete] · seat temporary data unreadable [over budget]"),
            "{proven_text}"
        );
    }

    #[test]
    fn status_v2_schema_enforces_disk_lower_bound_exclusivity_and_closed_fields() {
        let now = TimestampMs::new(1_796_800_000_000);
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let none_json = base_status_json_without_disk(now);
        let none_errs = validate_json_schema(&schema, &[], &parse_exact_json(&none_json).unwrap());
        assert!(none_errs.is_empty(), "{none_json}: {none_errs:?}");

        let valid_lb = json!({
            "totalBytesAtLeast": 80,
            "shareBytes": 30,
            "stateBytesAtLeast": 50,
            "budgetBytes": 200,
            "overBudget": null,
            "reason": "seat temporary data unreadable",
        });
        let mut both: Value = serde_json::from_str(&none_json).unwrap();
        both["instances"][0]["disk"] = json!({
            "totalBytes": 100,
            "shareBytes": 30,
            "stateBytes": 70,
            "budgetBytes": 200,
            "overBudget": false,
        });
        both["instances"][0]["diskLowerBound"] = valid_lb.clone();
        let both_raw = serde_json::to_string(&both).unwrap();
        assert!(
            !validate_json_schema(&schema, &[], &parse_exact_json(&both_raw).unwrap()).is_empty(),
            "schema must reject both disk and diskLowerBound"
        );

        let mut bad_false = valid_lb.clone();
        bad_false["overBudget"] = Value::Bool(false);
        let mut bad_reason = valid_lb.clone();
        bad_reason["reason"] = Value::String(String::from("other reason"));
        let mut bad_extra = valid_lb;
        bad_extra["extra"] = json!(1);
        for bad in [bad_false, bad_reason, bad_extra] {
            let mut doc: Value = serde_json::from_str(&none_json).unwrap();
            doc["instances"][0]["diskLowerBound"] = bad;
            let raw = serde_json::to_string(&doc).unwrap();
            assert!(
                !validate_json_schema(&schema, &[], &parse_exact_json(&raw).unwrap()).is_empty(),
                "schema must reject invalid diskLowerBound: {raw}"
            );
        }
    }
}
