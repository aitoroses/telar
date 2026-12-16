#[cfg(test)]
mod tests {
    use crate::both_ways::tests::{layout_80, world};
    use telar_core::case::{BoundUsage, NeedStatus, NextNeed, NextStep};
    use telar_core::protocol::{CaseId, StateName, StepName};
    use telar_view::{build, render};

    #[test]
    fn the_case_explains_counts_and_unmet_conditions_in_text_and_json() {
        let (world, now) = world("loop");
        let mut inputs =
            build::case_inputs(&world, &CaseId::new("c-000001").unwrap(), now).unwrap();
        inputs.next_steps = vec![
            NextStep {
                step: StepName::new("retry").unwrap(),
                to: StateName::new("open").unwrap(),
                blocked_by_bound: true,
                bound: Some(BoundUsage { used: 2, limit: 2 }),
                needs: vec![],
            },
            NextStep {
                step: StepName::new("extend").unwrap(),
                to: StateName::new("open").unwrap(),
                blocked_by_bound: false,
                bound: None,
                needs: vec![NextNeed {
                    kind: "check",
                    detail: "compare ok".into(),
                    status: NeedStatus::Failed,
                    advisory: false,
                    guide: Some("Extension used in f-000017".into()),
                }],
            },
        ];
        let doc = build::case(&inputs);
        let json = serde_json::to_value(&doc).unwrap();
        let steps = &json["nextSteps"];
        assert_eq!(steps[0]["bound"]["limit"], 2);
        assert_eq!(steps[0]["bound"]["used"], 2);
        assert!(steps[1].get("bound").is_none());
        assert_eq!(steps[1]["needs"][0]["guide"], "Extension used in f-000017");
        let text = render::plain(&render::case(&doc, &layout_80(now)).unwrap());
        assert!(text.contains("blocked 2 used, limit 2"), "{text}");
        assert!(text.contains("Extension used in f-000017"), "{text}");
    }
}
