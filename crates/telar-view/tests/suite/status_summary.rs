#[cfg(test)]
mod tests {
    use crate::both_ways::tests::{both_ways_status, layout_80, sample_status_inputs};
    use telar_core::world::TimestampMs;
    use telar_view::build::{StatusCaseKind, StatusInputs, status};
    use telar_view::doc::InstanceSelection;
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

    const GENERIC: &str = "next: telar case <id>";
    const GOLDEN_TWO_GROUPS: &str = "telar · host ok · 5.0.0 (cli 6.0.0) · guild v0.36.0 · 30s ago
  imports  aitoroses/telar-guild@v0.36.0
  disk  12.4 MiB / 50.0 GiB (share 2.1 MiB, state 10.3 MiB)
  pinned  c-000005 outcome open aaaaaaaaaaaa not moved yet
  rotated  builder c-000002 3 rotations
  held  reviewer c-000003 telar.std/surface/terminal/1

stuck       nothing
running     nothing
waiting     5 cases
  3 cases depend on c-000009 (idle) Idle 9  open · last step 4m ago
  2 cases depend on c-000010 (idle) Idle 10  open · last step 4m ago
idle        10 cases
details: telar status --all-cases

since 1d  opened 4 · closed 2 · cancelled 1

next: telar case <id>
";

    fn destination() -> StatusInputs {
        let mut inputs = fixture();
        let inst = &mut inputs.instances[0];
        inst.hint = None;
        inst.error = None;
        inst.checks = None;
        inst.unobservable.clear();
        inst.check_errors.clear();
        inst.seat_key_errors.clear();
        inst.runner_errors.clear();
        inst.cases
            .retain(|c| matches!(c.kind, StatusCaseKind::Idle));
        let template = inst.cases[0].clone();
        for n in 6..=14 {
            let mut idle = template.clone();
            idle.case = format!("c-0000{n:02}");
            idle.title = format!("Idle {n}");
            inst.cases.push(idle);
        }
        for (n, id) in ["c-000021", "c-000022", "c-000023"].into_iter().enumerate() {
            wait(&mut inputs, id, &["c-000009"]);
            assert!(n < 3);
        }
        inputs
    }

    fn qualified() -> StatusInputs {
        let mut inputs = destination();
        inputs.multi_instance = true;
        inputs
    }

    fn footer(inputs: &StatusInputs) -> String {
        summary(inputs).lines().last().unwrap().to_owned()
    }

    #[test]
    fn a_single_idle_destination_names_its_case_in_the_footer() {
        let local = destination();
        assert_eq!(footer(&local), "next: telar case c-000009");
        let text = summary(&local);
        assert!(
            text.contains("3 cases depend on c-000009 (idle) Idle 9"),
            "{text}"
        );
        assert!(text.contains("idle        10 cases"), "{text}");
        let doc = status(&local);
        let lines = render::status_summary(&doc, &layout_80(local.now));
        let sources: Vec<_> = lines
            .iter()
            .flatten()
            .filter(|s| s.style == render::Style::Id)
            .filter_map(|s| s.source.as_deref())
            .filter(|s| s.starts_with("/idle/") && s.ends_with("/case"))
            .collect();
        assert_eq!(sources, ["/idle/4/case", "/idle/4/case"], "{sources:?}");
        assert!(render::json(&doc).unwrap().contains("\"telar case <id>\""));
    }

    #[test]
    fn a_qualified_destination_names_its_instance_under_all() {
        let all = qualified();
        assert_eq!(footer(&all), "next: telar case telar/c-000009");
    }

    #[test]
    fn only_the_footer_differs_from_the_generic_footer() {
        let inputs = destination();
        let doc = status(&inputs);
        let mut generic = doc;
        generic.next = vec![String::from("telar case <id>"), String::from("x")];
        let eligible = summary(&inputs);
        let kept = render::plain(&render::status_summary(&generic, &layout_80(inputs.now)));
        assert_eq!(
            eligible.rsplit_once("\n\n").unwrap().0,
            kept.rsplit_once("\n\n").unwrap().0
        );
    }

    #[test]
    fn ambiguous_or_busy_summaries_keep_the_generic_footer() {
        let mut two_groups = destination();
        wait(&mut two_groups, "c-000024", &["c-000010"]);
        wait(&mut two_groups, "c-000025", &["c-000010"]);
        let mut roots = destination();
        wait(&mut roots, "c-000024", &["c-000009", "c-000010"]);
        let mut loose = destination();
        wait(&mut loose, "c-000024", &["c-000010"]);
        let mut not_idle = destination();
        set_state(&mut not_idle, "c-000009", "open");
        not_idle.instances[0].cases.retain(|c| c.case != "c-000009");
        let mut busy = destination();
        let mut running = busy.instances[0].cases[0].clone();
        running.case = String::from("c-000030");
        running.kind = StatusCaseKind::Running {
            roles: vec![String::from("worker")],
        };
        busy.instances[0].cases.push(running);
        let mut stuck = destination();
        let mut row = stuck.instances[0].cases[0].clone();
        row.case = String::from("c-000031");
        row.kind = StatusCaseKind::Stuck {
            role: None,
            reason: String::from("runner failed"),
            last_reply: None,
        };
        stuck.instances[0].cases.push(row);
        let mut turn = destination();
        let mut row = turn.instances[0].cases[0].clone();
        row.case = String::from("c-000032");
        row.kind = StatusCaseKind::YourTurn {
            roles: vec![String::from("lead")],
            question: String::from("Approve?"),
            link: None,
            link_label: None,
        };
        turn.instances[0].cases.push(row);
        let mut hinted = destination();
        hinted.instances[0].hint = Some(String::from("Start host"));
        for (name, inputs) in [
            ("two groups", two_groups),
            ("roots A+B", roots),
            ("loose wait", loose),
            ("root not idle", not_idle),
            ("running", busy),
            ("stuck", stuck),
            ("your turn", turn),
            ("hint", hinted),
        ] {
            assert_eq!(footer(&inputs), GENERIC, "{name}");
        }
    }

    #[test]
    fn the_same_local_id_in_two_instances_keeps_the_generic_footer() {
        let mut inputs = qualified();
        let mut other = inputs.instances[0].clone();
        other.name = String::from("other");
        for case in &mut other.cases {
            case.instance.clone_from(&other.name);
        }
        inputs.instances.push(other);
        assert_eq!(footer(&inputs), GENERIC);
        let mut partial = qualified();
        let mut other = partial.instances[0].clone();
        other.name = String::from("other");
        other.cases.retain(|c| c.case == "c-000009");
        for case in &mut other.cases {
            case.instance.clone_from(&other.name);
        }
        partial.instances.push(other);
        assert_eq!(footer(&partial), GENERIC);
    }

    #[test]
    fn all_cases_keeps_the_generic_footer() {
        let inputs = destination();
        let text = render::plain(&render::status(&status(&inputs), &layout_80(inputs.now)));
        assert_eq!(text.lines().last().unwrap(), GENERIC);
    }

    #[test]
    fn an_explicit_instance_or_check_mode_keeps_the_generic_footer() {
        let mut explicit = status(&destination());
        explicit.selection = InstanceSelection::Explicit;
        let lines = render::status_summary(&explicit, &layout_80(destination().now));
        assert_eq!(render::plain(&lines).lines().last().unwrap(), GENERIC);
        let mut qualified = status(&qualified());
        qualified.selection = InstanceSelection::Explicit;
        let lines = render::status_summary(&qualified, &layout_80(destination().now));
        assert_eq!(
            render::plain(&lines).lines().last().unwrap(),
            "next: telar case telar/c-000009"
        );
        let mut checked = destination();
        checked.instances[0].checks = Some(Vec::new());
        assert_eq!(footer(&checked), GENERIC);
    }

    #[test]
    fn a_two_group_summary_is_exactly_the_generic_text() {
        let mut inputs = destination();
        wait(&mut inputs, "c-000024", &["c-000010"]);
        wait(&mut inputs, "c-000025", &["c-000010"]);
        assert_eq!(summary(&inputs), GOLDEN_TWO_GROUPS);
    }
}
