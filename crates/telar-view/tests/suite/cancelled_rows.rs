#[cfg(test)]
mod tests {
    use crate::both_ways::tests::{both_ways_cases, cases_doc_for, layout_80, world};
    use telar_view::build::{CasesFilter, PhaseFilter};
    use telar_view::layout::Toggle;
    use telar_view::render;

    const WHEN: &str = " ago (was open)";
    const WHY: &str = "reason: no longer needed";

    fn cancelled_row_at_80(fields: &[String], title: &str, omitted: &[&str]) -> (String, String) {
        let (w, now) = world("loop");
        let every = CasesFilter {
            phase: PhaseFilter::All,
            ..CasesFilter::default()
        };
        let mut doc = cases_doc_for(&w, now, &every);
        for row in &mut doc.rows {
            title.clone_into(&mut row.title);
        }
        let lines = render::cases(&doc, fields, Toggle::Off, &layout_80(now)).unwrap();
        both_ways_cases(&doc, &lines, now, Some(80), omitted).unwrap();
        let text = render::plain(&lines);
        assert!(text.lines().all(|l| l.chars().count() <= 80), "{text}");
        let mut lines = text.lines().skip_while(|l| !l.contains(" cancelled "));
        let row = lines.next().unwrap().to_owned();
        (row, lines.next().unwrap().trim().to_owned())
    }

    #[test]
    fn a_narrow_list_cuts_a_long_title_and_keeps_when_and_why_a_row_was_cancelled() {
        let (row, why) = cancelled_row_at_80(&[], &"a long title ".repeat(10), &[]);
        assert!(row.contains(WHEN) && row.ends_with('…'), "{row}");
        assert_eq!(why, WHY);
    }

    #[test]
    fn a_state_column_without_age_still_shows_when_a_row_was_cancelled() {
        let fields = ["case", "state", "title"].map(String::from);
        let omitted = ["/rows/*/ageMs", "/rows/*/waitingOn/*", "/rows/*/missing"];
        let (row, why) = cancelled_row_at_80(&fields, "short", &omitted);
        assert!(row.contains(WHEN), "{row}");
        assert_eq!(why, WHY);
    }
}
