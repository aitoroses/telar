#[cfg(test)]
mod tests {
    use crate::both_ways::tests::{both_ways_status, layout_80, sample_status_inputs};
    use telar_core::world::TimestampMs;
    use telar_view::build::{StatusCaseKind, StatusInputs, status};
    use telar_view::render;

    fn fixture() -> StatusInputs {
        let mut inputs = sample_status_inputs(TimestampMs::new(1_796_800_000_000));
        inputs.multi_instance = false;
        inputs
    }

    fn wait(inputs: &mut StatusInputs, id: &str, targets: &[&str]) {
        let cases = &mut inputs.instances[0].cases;
        let mut row = cases[3].clone();
        id.clone_into(&mut row.case);
        row.title = format!("Work {id}");
        row.kind = StatusCaseKind::Waiting {
            missing: format!("waiting on {}", targets.join(", ")),
            targets: targets.iter().map(|id| (*id).to_owned()).collect(),
        };
        cases.push(row);
    }

    fn set_state(inputs: &mut StatusInputs, id: &str, state: &str) {
        for case in &mut inputs.instances[0].cases {
            if case.case == id {
                state.clone_into(&mut case.state);
            }
        }
    }

    fn summary(inputs: &StatusInputs) -> String {
        render::plain(&render::status_summary(
            &status(inputs),
            &layout_80(inputs.now),
        ))
    }

    #[test]
    fn shared_paths_count_once_and_keep_actionable_rows() {
        let mut inputs = fixture();
        wait(&mut inputs, "c-000006", &["c-000003"]);
        wait(&mut inputs, "c-000007", &["c-000003"]);
        wait(&mut inputs, "c-000008", &["c-000007", "c-000006"]);
        wait(&mut inputs, "c-000009", &["c-000008", "c-000002"]);
        wait(&mut inputs, "c-000010", &["c-000009"]);
        wait(&mut inputs, "c-000011", &["c-000001"]);
        wait(&mut inputs, "c-000012", &["c-000011"]);
        let text = summary(&inputs);
        for expected in [
            "8 cases",
            "3 cases depend on c-000003",
            "2 cases depend on c-000002 + c-000003",
            "2 cases depend on c-000001 (your turn #1)",
            "waiting for slot build (2/2)",
            "Approve release for production?",
            "ended idle without acting",
            "Build feature",
            "Idle room",
            "details: telar status --all-cases",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert_eq!(text.matches("cases depend on").count(), 3);
        assert!(!text.contains("Work c-"));
        let doc = status(&inputs);
        let lines = render::status(&doc, &layout_80(inputs.now));
        both_ways_status(&doc, &lines, inputs.now).unwrap();
        assert_eq!(render::plain(&lines).matches("Work c-").count(), 7);
    }

    #[test]
    fn shared_idle_prerequisite_stays_named_when_other_idle_cases_are_counted() {
        let mut inputs = fixture();
        let mut idle = inputs.instances[0].cases[4].clone();
        idle.case = String::from("c-000008");
        idle.title = String::from("Separate follow-up");
        inputs.instances[0].cases.push(idle);
        wait(&mut inputs, "c-000006", &["c-000005"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        wait(&mut inputs, "c-000009", &["c-000008"]);
        let text = summary(&inputs);
        assert!(text.contains("2 cases depend on c-000005 (idle)"), "{text}");
        assert!(text.contains("Idle room"), "{text}");
        assert!(text.contains("Separate follow-up"), "{text}");
        assert!(text.contains("1 case depends on c-000008 (idle)"), "{text}");
        assert!(!text.contains("Work c-"));
        let doc = status(&inputs);
        assert!(
            render::plain(&render::status(&doc, &layout_80(inputs.now))).contains("Work c-000006")
        );
    }

    #[test]
    fn idle_prerequisites_with_equal_titles_show_their_own_recorded_state() {
        let mut inputs = fixture();
        let mut idle = inputs.instances[0].cases[4].clone();
        idle.case = String::from("c-000008");
        inputs.instances[0].cases.push(idle);
        wait(&mut inputs, "c-000006", &["c-000005"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        wait(&mut inputs, "c-000010", &["c-000005"]);
        wait(&mut inputs, "c-000009", &["c-000008"]);
        for (first, second) in [("talking", "observing"), ("observing", "talking")] {
            set_state(&mut inputs, "c-000005", first);
            set_state(&mut inputs, "c-000008", second);
            let doc = status(&inputs);
            let text = summary(&inputs);
            let lines = render::status_summary(&doc, &layout_80(inputs.now));
            assert!(
                text.contains(&format!(
                    "3 cases depend on c-000005 (idle) Idle room  {first}"
                )),
                "{text}"
            );
            assert!(
                text.contains(&format!(
                    "1 case depends on c-000008 (idle) Idle room  {second}"
                )),
                "{text}"
            );
            let sources: Vec<_> = lines
                .iter()
                .flat_map(|line| line.iter())
                .filter(|span| span.style == render::Style::State)
                .filter_map(|span| span.source.as_deref().map(|s| (s, span.text.as_str())))
                .collect();
            assert!(sources.contains(&("/idle/0/state", first)), "{sources:?}");
            assert!(sources.contains(&("/idle/1/state", second)), "{sources:?}");
        }
    }

    fn set_since(inputs: &mut StatusInputs, id: &str, age_ms: i64) {
        for case in &mut inputs.instances[0].cases {
            if case.case == id {
                case.since_ms = TimestampMs::new(inputs.now.as_i64().saturating_sub(age_ms));
            }
        }
    }

    fn idle_pair(first_age: i64, second_age: i64) -> StatusInputs {
        let mut inputs = fixture();
        let mut idle = inputs.instances[0].cases[4].clone();
        idle.case = String::from("c-000008");
        inputs.instances[0].cases.push(idle);
        wait(&mut inputs, "c-000006", &["c-000005"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        wait(&mut inputs, "c-000010", &["c-000005"]);
        wait(&mut inputs, "c-000009", &["c-000008"]);
        set_since(&mut inputs, "c-000005", first_age);
        set_since(&mut inputs, "c-000008", second_age);
        inputs
    }

    fn age_sources(inputs: &StatusInputs) -> Vec<(String, String)> {
        render::status_summary(&status(inputs), &layout_80(inputs.now))
            .iter()
            .flat_map(|line| line.iter())
            .filter(|span| span.style == render::Style::Dim)
            .filter_map(|span| {
                let source = span.source.as_deref()?;
                (source.starts_with("/idle/") && source.ends_with("/ageMs"))
                    .then(|| (source.to_owned(), span.text.clone()))
            })
            .collect()
    }

    const FOUR_MINUTES: i64 = 240_000;
    const TWO_DAYS_THREE_HOURS: i64 = (2 * 24 + 3) * 3_600_000;

    #[test]
    fn idle_destinations_with_equal_titles_show_their_own_last_step_age() {
        let recent_first = idle_pair(FOUR_MINUTES, TWO_DAYS_THREE_HOURS);
        let text = summary(&recent_first);
        assert!(
            text.contains("3 cases depend on c-000005 (idle) Idle room  open · last step 4m ago"),
            "{text}"
        );
        assert!(
            text.contains("1 case depends on c-000008 (idle) Idle room  open · last step 2d3h ago"),
            "{text}"
        );
        assert_eq!(
            age_sources(&recent_first),
            [
                (String::from("/idle/0/ageMs"), String::from("4m")),
                (String::from("/idle/1/ageMs"), String::from("2d3h")),
            ]
        );
        let swapped = idle_pair(TWO_DAYS_THREE_HOURS, FOUR_MINUTES);
        assert_eq!(
            age_sources(&swapped),
            [
                (String::from("/idle/0/ageMs"), String::from("2d3h")),
                (String::from("/idle/1/ageMs"), String::from("4m")),
            ]
        );
        let ages = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|line| line.contains("depend"))
                .map(|line| line.split(" · last step ").collect::<Vec<_>>().join("|"))
                .collect()
        };
        let swapped_text = summary(&swapped);
        assert_eq!(
            ages(&text)
                .iter()
                .map(|l| l
                    .replace("4m ago", "\u{1}")
                    .replace("2d3h ago", "4m ago")
                    .replace('\u{1}', "2d3h ago"))
                .collect::<Vec<_>>(),
            ages(&swapped_text)
        );
    }

    #[test]
    fn only_the_age_span_differs_between_ages() {
        let near = idle_pair(FOUR_MINUTES, FOUR_MINUTES);
        let far = idle_pair(FOUR_MINUTES, TWO_DAYS_THREE_HOURS);
        let strip = |text: String| {
            text.replace(" · last step 4m ago", "")
                .replace(" · last step 2d3h ago", "")
        };
        assert_eq!(strip(summary(&near)), strip(summary(&far)));
    }

    #[test]
    fn an_idle_destination_in_a_joined_group_keeps_its_age_before_the_separator() {
        let mut inputs = fixture();
        let mut running = inputs.instances[0].cases[2].clone();
        running.case = String::from("c-000008");
        inputs.instances[0].cases.push(running);
        wait(&mut inputs, "c-000006", &["c-000005", "c-000008"]);
        wait(&mut inputs, "c-000007", &["c-000005", "c-000008"]);
        set_since(&mut inputs, "c-000005", FOUR_MINUTES);
        let text = summary(&inputs);
        assert!(
            text.contains(
                "2 cases depend on c-000005 (idle) Idle room  open · last step 4m ago + c-000008"
            ),
            "{text}"
        );
        assert_eq!(
            age_sources(&inputs),
            [
                (String::from("/idle/0/ageMs"), String::from("4m")),
                (String::from("/idle/0/ageMs"), String::from("4m")),
            ]
        );
    }

    #[test]
    fn the_same_idle_id_in_two_instances_shows_each_instances_age() {
        let mut inputs = fixture();
        inputs.multi_instance = true;
        wait(&mut inputs, "c-000006", &["c-000005"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        let mut other = inputs.instances[0].clone();
        other.name = String::from("other");
        for case in &mut other.cases {
            case.instance.clone_from(&other.name);
            if case.case == "c-000005" {
                case.since_ms =
                    TimestampMs::new(inputs.now.as_i64().saturating_sub(TWO_DAYS_THREE_HOURS));
            }
        }
        inputs.instances.push(other);
        set_since(&mut inputs, "c-000005", FOUR_MINUTES);
        let text = summary(&inputs);
        assert!(
            text.contains("other/c-000005 (idle) Idle room  open · last step 2d3h ago"),
            "{text}"
        );
        assert!(
            text.contains("telar/c-000005 (idle) Idle room  open · last step 4m ago"),
            "{text}"
        );
        assert_eq!(
            age_sources(&inputs),
            [
                (String::from("/idle/0/ageMs"), String::from("2d3h")),
                (String::from("/idle/1/ageMs"), String::from("4m")),
            ]
        );
    }

    #[test]
    fn a_status_without_idle_destinations_shows_no_last_step() {
        let mut inputs = fixture();
        wait(&mut inputs, "c-000006", &["c-000003"]);
        wait(&mut inputs, "c-000007", &["c-000003"]);
        let text = summary(&inputs);
        assert!(text.contains("2 cases depend on c-000003"), "{text}");
        assert!(
            text.lines()
                .filter(|line| line.contains("depend"))
                .all(|line| !line.contains("last step")),
            "{text}"
        );
    }

    #[test]
    fn a_waiting_prerequisite_stays_visible_with_its_dependents_counted_once() {
        let mut inputs = fixture();
        wait(&mut inputs, "c-000006", &["c-000004"]);
        wait(&mut inputs, "c-000007", &["c-000004", "c-000006"]);
        let text = summary(&inputs);
        assert!(text.contains("2 cases depend on c-000004"), "{text}");
        assert!(text.contains("waiting for slot build (2/2)"), "{text}");
        assert!(!text.contains("Work c-"));
    }

    #[test]
    fn cycles_unknowns_partial_resolution_and_singletons_stay_detailed() {
        let mut inputs = fixture();
        wait(&mut inputs, "c-000006", &["c-000007"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        wait(&mut inputs, "c-000008", &["c-000007", "c-000003"]);
        wait(&mut inputs, "c-000009", &["c-000003", "c-000099"]);
        wait(&mut inputs, "c-000010", &["c-000003"]);
        wait(&mut inputs, "c-000011", &["c-000005"]);
        wait(&mut inputs, "c-000012", &["c-000004"]);
        let text = summary(&inputs);
        assert_eq!(
            text,
            render::plain(&render::status(&status(&inputs), &layout_80(inputs.now)))
        );
        assert_eq!(text.matches("Work c-").count(), 7);
    }

    #[test]
    fn a_wide_group_keeps_every_wait_instead_of_truncating_prerequisites() {
        let mut inputs = fixture();
        let cases = &mut inputs.instances[0].cases;
        for id in ["c-000006", "c-000007"] {
            let mut active = cases[2].clone();
            id.clone_into(&mut active.case);
            cases.push(active);
        }
        let roots = ["c-000001", "c-000002", "c-000003", "c-000006", "c-000007"];
        wait(&mut inputs, "c-000008", &roots);
        wait(&mut inputs, "c-000009", &["c-000008"]);
        let text = summary(&inputs);
        assert_eq!(text.matches("Work c-").count(), 2);
        assert!(!text.contains("cases depend on"));
    }

    #[test]
    fn independent_instances_do_not_share_roots_or_counts() {
        let mut inputs = fixture();
        inputs.multi_instance = true;
        wait(&mut inputs, "c-000006", &["c-000003"]);
        wait(&mut inputs, "c-000007", &["c-000006"]);
        let mut other = inputs.instances[0].clone();
        other.name = String::from("other");
        for case in &mut other.cases {
            case.instance.clone_from(&other.name);
        }
        inputs.instances.push(other);
        let text = summary(&inputs);
        assert!(text.contains("2 cases depend on other/c-000003"), "{text}");
        assert_eq!(text.matches("2 cases depend on").count(), 2);
        assert!(text.contains("idle        2 cases"));
        assert!(text.contains("details: telar status --all --all-cases"));
        inputs.instances[1].cases.remove(2);
        let partial = summary(&inputs);
        assert_eq!(partial.matches("2 cases depend on").count(), 1);
        assert_eq!(partial.matches("Work c-").count(), 2);
    }
}
