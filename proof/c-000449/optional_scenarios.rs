#[cfg(test)]
mod tests {
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    fn run(raw: &str) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(raw, None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    #[test]
    fn proof_c000449_an_only_optional_step_lists_no_debt_and_its_answer_moves_the_case() {
        assert_eq!(
            run(include_str!("../fixtures/optional-only.scenario.json")),
            ScenarioOutcome::Passed { steps_run: 3 }
        );
    }

    #[test]
    fn proof_c000449_an_optional_step_beside_a_required_one_lists_only_the_required() {
        assert_eq!(
            run(include_str!(
                "../fixtures/optional-beside-required.scenario.json"
            )),
            ScenarioOutcome::Passed { steps_run: 3 }
        );
    }
}
