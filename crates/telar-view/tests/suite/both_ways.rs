#[cfg(test)]
mod tests {
    use serde_json::{Number, Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use telar_core::case::{Engine, MissingNeed, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesSpec, FieldName, NonEmptyString, ProtocolName, RoleName, SlotLimit, SlotName,
        ValidatorRegistry, parse_exact_json, validate_json_schema,
    };
    use telar_core::seat::{SeatId, SeatKey, SeatLabels, SeatRecord, ValidatedSeatKey};
    use telar_core::trail::{
        Entry, Fact, MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore, WaitTarget,
    };
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scenario::fixture::write_trail;
    use telar_store::sqlite::SqliteTrailStore;
    use telar_view::build::{
        CaseInputs, CasesFilter, CasesInputs, DataMode, DiskUsageInput, InstanceCases,
        InstanceViewRows, InstanceVocab, ListLayout, PhaseFilter, ShowInputs, ShowMode,
        StatusCaseInput, StatusCaseKind, StatusInputs, StatusInstanceInput, StatusSinceInput,
        StoryMode, ViewFilter, ViewInputs, case, case_inputs, case_inputs_scoped, case_with_data,
        cases, format_missing_need_scoped, iso, missing_need_reason, show, status, story, view,
    };
    use telar_view::doc::{
        CaseDoc, CaseStatusDoc, CasesDoc, CasesScope, ColumnRole, CostDoc, Link, ScalarColumnRole,
        ShowBriefFieldDoc, ShowDoc, ShowOptionalStepDoc, ShowWaitingDoc, StateTime, StatusCheckDoc,
        StatusCheckErrorDoc, StatusDoc, StatusErrorDoc, StatusHeldDoc, StatusInboxItemDoc,
        StatusPinnedDoc, StatusRotatedDoc, StatusRunnerErrorDoc, StatusSeatKeyErrorDoc,
        StatusUnobservableDoc, StoryDoc, ViewArgMeta, ViewDoc, ViewMeta,
    };
    use telar_view::layout::{Layout, Toggle};
    use telar_view::render::{
        self, Line, Span, Style, aligned_rows, duration, format_age, render_table, shown,
        verify_view_both_ways,
    };

    const SHOW: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-cli/tests/fixtures/show"
    );
    const OWN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    const SCHEMA: &str = include_str!("../../../../docs/design/telar.case.v1.schema.json");
    const STORY_SCHEMA: &str = include_str!("../../../../docs/design/telar.story.v1.schema.json");
    const CASES_SCHEMA: &str = include_str!("../../../../docs/design/telar.cases.v1.schema.json");
    const VIEW_SCHEMA: &str = include_str!("../../../../docs/design/telar.view.v1.schema.json");
    const SHOW_V2_SCHEMA: &str = include_str!("../../../../docs/design/telar.show.v2.schema.json");
    const STATUS_V2_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.status.v2.schema.json");

    fn world(name: &str) -> (ReplayedWorld, TimestampMs) {
        let dir = telar_scratch::scratch(name).unwrap();
        let dir_of = if name == "loop" { OWN } else { SHOW };
        let scenario = format!("{dir_of}/{name}.scenario.json");
        write_trail(Path::new(&scenario), &dir.join("trail.sqlite"), &[]).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(db).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let last = world.entries().last().unwrap().at().as_i64();
        (world, TimestampMs::new(last.saturating_add(90_000)))
    }

    fn inputs(world: &ReplayedWorld, id: &str, now: TimestampMs) -> CaseInputs {
        case_inputs(world, &CaseId::new(id).unwrap(), now).unwrap()
    }

    fn lines(doc: &CaseDoc, now: TimestampMs) -> Vec<Line> {
        let layout = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        render::case(doc, &layout).unwrap()
    }

    fn leaves(value: &Value, at: &str, out: &mut Vec<String>) {
        match value {
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    leaves(item, &format!("{at}/{index}"), out);
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    leaves(item, &format!("{at}/{escaped}"), out);
                }
            }
            Value::Null => {}
            Value::String(_) | Value::Number(_) | Value::Bool(_) => out.push(at.to_owned()),
        }
    }

    fn json_only_in(pointer: &str, list: &[&str]) -> bool {
        list.iter().any(|pattern| {
            let (a, b): (Vec<_>, Vec<_>) =
                (pattern.split('/').collect(), pointer.split('/').collect());
            a.len() == b.len() && a.iter().zip(&b).all(|(p, s)| *p == "*" || p == s)
        })
    }

    type SectionMap = BTreeMap<String, Vec<Line>>;
    type PartitionedLines = (Vec<Line>, SectionMap);
    type PrefixExtractor = fn(&str) -> Option<String>;

    fn partition_section_lines(lines: &[Line], extract: PrefixExtractor) -> PartitionedLines {
        let mut main = Vec::new();
        let mut secs: SectionMap = BTreeMap::new();
        let mut active_prefix: Option<String> = None;
        for line in lines {
            if let Some(prefix) = line_section_prefix(line, extract) {
                active_prefix = Some(prefix.clone());
                secs.entry(prefix.clone())
                    .or_default()
                    .push(strip_prefix_line(line, &prefix));
                continue;
            }
            let has_source = line.iter().any(|s| s.source.is_some());
            if let Some(prefix) = &active_prefix
                && !has_source
                && !line.is_empty()
            {
                secs.entry(prefix.clone()).or_default().push(line.clone());
                continue;
            }
            active_prefix = None;
            main.push(line.clone());
        }
        (main, secs)
    }

    fn line_section_prefix(line: &Line, extract: PrefixExtractor) -> Option<String> {
        for span in line {
            if let Some(src) = span.source.as_deref()
                && let Some(prefix) = extract(src)
            {
                return Some(prefix);
            }
        }
        None
    }

    fn strip_prefix_line(line: &Line, prefix: &str) -> Line {
        line.iter()
            .cloned()
            .map(|mut span| {
                if let Some(src) = &span.source
                    && let Some(rest) = src.strip_prefix(prefix)
                {
                    span.source = Some(rest.to_owned());
                }
                span
            })
            .collect()
    }

    fn extract_case_section_prefix(ptr: &str) -> Option<String> {
        let segs: Vec<&str> = ptr.split('/').collect();
        if segs.len() >= 3 && segs.get(1) == Some(&"sections") {
            let idx = segs.get(2)?;
            return Some(format!("/sections/{idx}"));
        }
        None
    }

    fn extract_show_section_prefix(ptr: &str) -> Option<String> {
        let segs: Vec<&str> = ptr.split('/').collect();
        if segs.len() >= 6 && segs.get(1) == Some(&"debts") && segs.get(3) == Some(&"sections") {
            let d = segs.get(2)?;
            let s = segs.get(4)?;
            return Some(format!("/debts/{d}/sections/{s}"));
        }
        None
    }

    fn both_ways(doc: &CaseDoc, lines: &[Line], now: TimestampMs) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let (main_lines, sec_map) = partition_section_lines(lines, extract_case_section_prefix);
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        for (idx, sec) in doc.sections.iter().enumerate() {
            let prefix = format!("/sections/{idx}");
            let empty = Vec::new();
            let sec_lines = sec_map.get(&prefix).unwrap_or(&empty);
            verify_view_both_ways(sec, sec_lines, &lay)?;
        }
        let spans: Vec<&Span> = main_lines.iter().flatten().collect();
        check_case_spans_a(doc, &value, &spans, now)?;
        every_case_leaf_is_shown(doc, &value, &spans, CaseDoc::JSON_ONLY)?;
        labels_are_in_the_vocabulary(&spans, CaseDoc::LABELS)
    }

    fn folded_link_index(pointer: &str) -> Option<usize> {
        let segs: Vec<&str> = pointer.split('/').collect();
        match segs.as_slice() {
            ["", "links", idx] => idx.parse().ok(),
            _ => None,
        }
    }

    fn folded_time_index(pointer: &str) -> Option<usize> {
        let segs: Vec<&str> = pointer.split('/').collect();
        match segs.as_slice() {
            ["", "time", idx] => idx.parse().ok(),
            _ => None,
        }
    }

    fn time_duration_index(pointer: &str) -> Option<usize> {
        let segs: Vec<&str> = pointer.split('/').collect();
        match segs.as_slice() {
            ["", "time", idx, "durationMs"] => idx.parse().ok(),
            _ => None,
        }
    }

    fn check_folded_spec_moves_span(
        doc: &CaseDoc,
        text: &str,
        seen: &BTreeSet<&str>,
    ) -> Result<(), String> {
        let claimed: usize = text
            .parse()
            .map_err(|e| format!("(a) /spec/moves count {text:?} invalid: {e}"))?;
        let actual = doc.spec.moves.len();
        if claimed == 0 || claimed != actual {
            return Err(format!(
                "(a) /spec/moves claims {claimed} moves, want {actual}"
            ));
        }
        if !seen.contains("/spec/version") {
            return Err(String::from("(a) /spec/moves missing /spec/version"));
        }
        Ok(())
    }

    fn check_folded_time_span(
        doc: &CaseDoc,
        pointer: &str,
        first: usize,
        text: &str,
        seen: &BTreeSet<&str>,
    ) -> Result<(), String> {
        let claimed: usize = text
            .parse()
            .map_err(|e| format!("(a) {pointer} count {text:?} invalid: {e}"))?;
        let state = doc
            .time
            .get(first)
            .map(|t| t.state.as_str())
            .ok_or_else(|| format!("(a) {pointer} out of range"))?;
        let actual = doc.time.iter().filter(|t| t.state == state).count();
        if claimed <= 1 || claimed != actual {
            return Err(format!(
                "(a) {pointer} claims {claimed} visits for {state}, want {actual}"
            ));
        }
        let state_ptr = format!("/time/{first}/state");
        let dur_ptr = format!("/time/{first}/durationMs");
        if !seen.contains(state_ptr.as_str()) || !seen.contains(dur_ptr.as_str()) {
            return Err(format!(
                "(a) {pointer} missing primary spans {state_ptr} / {dur_ptr}"
            ));
        }
        Ok(())
    }

    fn check_folded_time_duration_span(
        doc: &CaseDoc,
        pointer: &str,
        first: usize,
        text: &str,
    ) -> Result<(), String> {
        let state = doc
            .time
            .get(first)
            .map(|t| t.state.as_str())
            .ok_or_else(|| format!("(a) {pointer} out of range"))?;
        let total = doc
            .time
            .iter()
            .filter(|t| t.state == state)
            .fold(0_i64, |acc, t| acc.saturating_add(t.duration_ms));
        let want = duration(total);
        if text != want {
            return Err(format!(
                "(a) {pointer} shows {text:?}, folded duration renders {want:?}"
            ));
        }
        Ok(())
    }

    fn check_folded_link_span(
        doc: &CaseDoc,
        pointer: &str,
        primary: usize,
        text: &str,
        seen: &BTreeSet<&str>,
    ) -> Result<(), String> {
        let claimed: usize = text
            .parse()
            .map_err(|e| format!("(a) {pointer} count {text:?} invalid: {e}"))?;
        let check = doc
            .links
            .get(primary)
            .map(|l| l.check.as_str())
            .ok_or_else(|| format!("(a) {pointer} out of range"))?;
        let actual = doc.links.iter().filter(|l| l.check == check).count();
        if claimed <= 1 || claimed != actual {
            return Err(format!(
                "(a) {pointer} claims {claimed} runs for {check}, want {actual}"
            ));
        }
        let check_ptr = format!("/links/{primary}/check");
        if !seen.contains(check_ptr.as_str()) {
            return Err(format!("(a) {pointer} missing primary span {check_ptr}"));
        }
        Ok(())
    }

    fn check_case_spans_a(
        doc: &CaseDoc,
        value: &Value,
        spans: &[&Span],
        now: TimestampMs,
    ) -> Result<(), String> {
        let seen: BTreeSet<&str> = spans.iter().filter_map(|s| s.source.as_deref()).collect();
        for span in spans {
            let Some(pointer) = &span.source else {
                continue;
            };
            if pointer == "/spec/moves" {
                check_folded_spec_moves_span(doc, &span.text, &seen)?;
                continue;
            }
            if let Some(primary) = folded_link_index(pointer) {
                check_folded_link_span(doc, pointer, primary, &span.text, &seen)?;
                continue;
            }
            if let Some(first) = folded_time_index(pointer) {
                check_folded_time_span(doc, pointer, first, &span.text, &seen)?;
                continue;
            }
            if let Some(first) = time_duration_index(pointer)
                && seen.contains(format!("/time/{first}").as_str())
            {
                check_folded_time_duration_span(doc, pointer, first, &span.text)?;
                continue;
            }
            let want = shown(pointer, value.pointer(pointer).unwrap_or(&Value::Null), now);
            if span.text != want {
                return Err(format!(
                    "(a) {pointer} shows {:?}, its value renders {want:?}",
                    span.text
                ));
            }
        }
        Ok(())
    }

    fn every_case_leaf_is_shown(
        doc: &CaseDoc,
        value: &Value,
        spans: &[&Span],
        allowed_only: &[&str],
    ) -> Result<(), String> {
        let seen: BTreeSet<&str> = spans.iter().filter_map(|s| s.source.as_deref()).collect();
        let folded_links: BTreeMap<&str, usize> = seen
            .iter()
            .filter_map(|ptr| {
                let primary = folded_link_index(ptr)?;
                Some((doc.links.get(primary)?.check.as_str(), primary))
            })
            .collect();
        let folded_times: BTreeMap<&str, usize> = seen
            .iter()
            .filter_map(|ptr| {
                let first = folded_time_index(ptr)?;
                Some((doc.time.get(first)?.state.as_str(), first))
            })
            .collect();
        let shown_results = shown_link_results(doc, &seen);
        let mut all = Vec::new();
        leaves(value, "", &mut all);
        for pointer in all {
            if pointer.starts_with("/sections/")
                || seen.contains(pointer.as_str())
                || json_only_in(&pointer, allowed_only)
                || folded_link_leaf_covered(&pointer, doc, &folded_links, &shown_results)
                || folded_time_leaf_covered(&pointer, doc, &folded_times)
            {
                continue;
            }
            return Err(format!("(b) {pointer} is in the JSON and not in the text"));
        }
        Ok(())
    }

    fn shown_link_results<'a>(doc: &'a CaseDoc, seen: &BTreeSet<&str>) -> BTreeSet<&'a str> {
        seen.iter()
            .filter_map(|ptr| {
                let segs: Vec<&str> = ptr.split('/').collect();
                match segs.as_slice() {
                    ["", "links", idx, "result"] => {
                        let i: usize = idx.parse().ok()?;
                        Some(doc.links.get(i)?.check.as_str())
                    }
                    _ => None,
                }
            })
            .collect()
    }

    fn folded_time_leaf_covered(
        pointer: &str,
        doc: &CaseDoc,
        folded_times: &BTreeMap<&str, usize>,
    ) -> bool {
        let segs: Vec<&str> = pointer.split('/').collect();
        let ["", "time", idx_str, _field] = segs.as_slice() else {
            return false;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            return false;
        };
        let Some(entry) = doc.time.get(idx) else {
            return false;
        };
        folded_times
            .get(entry.state.as_str())
            .is_some_and(|&first| idx != first)
    }

    fn folded_link_leaf_covered(
        pointer: &str,
        doc: &CaseDoc,
        folded_links: &BTreeMap<&str, usize>,
        shown_results: &BTreeSet<&str>,
    ) -> bool {
        let segs: Vec<&str> = pointer.split('/').collect();
        let ["", "links", idx_str, field] = segs.as_slice() else {
            return false;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            return false;
        };
        let Some(link) = doc.links.get(idx) else {
            return false;
        };
        let Some(&primary) = folded_links.get(link.check.as_str()) else {
            return false;
        };
        idx != primary || (*field == "result" && shown_results.contains(link.check.as_str()))
    }

    fn both_ways_story(doc: &StoryDoc, lines: &[Line], now: TimestampMs) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let spans: Vec<&Span> = lines.iter().flatten().collect();
        sources_render_their_values(&value, &spans, now)?;
        every_leaf_is_shown(&value, &spans, StoryDoc::JSON_ONLY)?;
        labels_are_in_the_vocabulary(&spans, StoryDoc::LABELS)
    }

    fn sources_render_their_values(
        value: &Value,
        spans: &[&Span],
        now: TimestampMs,
    ) -> Result<(), String> {
        for span in spans {
            let Some(pointer) = &span.source else {
                continue;
            };
            let want = shown(pointer, value.pointer(pointer).unwrap_or(&Value::Null), now);
            if span.text != want {
                return Err(format!(
                    "(a) {pointer} shows {:?}, its value renders {want:?}",
                    span.text
                ));
            }
        }
        Ok(())
    }

    fn every_leaf_is_shown(
        value: &Value,
        spans: &[&Span],
        allowed_only: &[&str],
    ) -> Result<(), String> {
        let mut all = Vec::new();
        leaves(value, "", &mut all);
        for pointer in all {
            let seen = spans
                .iter()
                .any(|span| span.source.as_deref() == Some(pointer.as_str()));
            if !seen && !json_only_in(&pointer, allowed_only) {
                return Err(format!("(b) {pointer} is in the JSON and not in the text"));
            }
        }
        Ok(())
    }

    fn labels_are_in_the_vocabulary(spans: &[&Span], vocab: &[&str]) -> Result<(), String> {
        for span in spans.iter().filter(|span| span.source.is_none()) {
            let text = span.text.trim();
            if !text.is_empty() && !vocab.contains(&text) {
                return Err(format!("(c) label {text:?} is not in the vocabulary"));
            }
        }
        Ok(())
    }

    fn truth(doc: &CaseDoc, world: &ReplayedWorld, id: &CaseId) -> Result<(), String> {
        let engine_state = world.cases()[id].state().as_str();
        let batches: BTreeSet<_> = (world.entries().iter())
            .filter(|e| {
                matches!(e.fact(), Fact::StepTaken { case_id, from, to, .. } if case_id == id && from != to)
            })
            .map(|e| e.batch_id().clone())
            .collect();
        let shown_state = doc.time.last().map(|row| row.state.as_str());
        if doc.state != engine_state || shown_state != Some(engine_state) {
            return Err(format!(
                "state {shown_state:?} is not the engine's {engine_state}"
            ));
        }
        if doc.time.len() != batches.len().saturating_add(1) {
            return Err(format!(
                "{} states shown for {} state-changing batches on the trail",
                doc.time.len(),
                batches.len()
            ));
        }
        Ok(())
    }

    #[test]
    fn every_case_of_every_world_holds_both_ways_truth_and_the_schema_keys() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let required: BTreeSet<&str> = (schema["required"].as_array().unwrap().iter())
            .map(|key| key.as_str().unwrap())
            .collect();
        for name in ["base", "checked", "loop"] {
            let (world, now) = world(name);
            for id in world.cases().keys() {
                let doc = case(&inputs(&world, id.as_str(), now));
                let value = serde_json::to_value(&doc).unwrap();
                let keys: BTreeSet<&str> = value
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect();
                assert_eq!(keys, required, "telar.case/1 keys drift from its schema");
                both_ways(&doc, &lines(&doc, now), now).unwrap();
                truth(&doc, &world, id).unwrap();
            }
        }
    }

    #[test]
    fn mutant_that_drops_a_span_fails_b() {
        let (world, now) = world("checked");
        let doc = case(&inputs(&world, "c-000001", now));
        let mut lines = lines(&doc, now);
        lines[0].retain(|span| span.source.as_deref() != Some("/case"));
        let err = both_ways(&doc, &lines, now).unwrap_err();
        assert!(err.starts_with("(b) /case"), "{err}");
    }

    #[test]
    fn mutant_that_misrenders_a_value_fails_a() {
        let (world, now) = world("checked");
        let doc = case(&inputs(&world, "c-000001", now));
        let mut lines = lines(&doc, now);
        let span = lines[0]
            .iter_mut()
            .find(|span| span.source.as_deref() == Some("/state"))
            .unwrap();
        span.text = String::from("open");
        let err = both_ways(&doc, &lines, now).unwrap_err();
        assert!(err.starts_with("(a) /state"), "{err}");
    }

    #[test]
    fn mutant_that_skips_a_batch_fails_truth() {
        let (world, now) = world("checked");
        let mut inputs = inputs(&world, "c-000001", now);
        let batch = (inputs.entries.iter())
            .find(|e| matches!(e.fact(), Fact::StepTaken { .. }))
            .map(|e| e.batch_id().clone())
            .unwrap();
        inputs.entries.retain(|e| *e.batch_id() != batch);
        let doc = case(&inputs);
        both_ways(&doc, &lines(&doc, now), now).unwrap();
        let err = truth(&doc, &world, &CaseId::new("c-000001").unwrap()).unwrap_err();
        assert!(
            err.contains("states shown for 1 state-changing batches"),
            "{err}"
        );
    }

    fn check_story_both_ways(
        inp: &CaseInputs,
        lay: &Layout,
        required: &BTreeSet<&str>,
        now: TimestampMs,
    ) {
        for mode in [StoryMode::Folded, StoryMode::All] {
            let sdoc = story(inp, mode);
            let val = serde_json::to_value(&sdoc).unwrap();
            let keys: BTreeSet<&str> = val
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, *required, "telar.story/1 keys drift");
            let slines = render::story(&sdoc, lay).unwrap();
            both_ways_story(&sdoc, &slines, now).unwrap();
        }
    }

    #[test]
    fn story_doc_and_data_mode_hold_both_ways_and_schema_keys() {
        let schema: Value = serde_json::from_str(STORY_SCHEMA).unwrap();
        let required: BTreeSet<&str> = (schema["required"].as_array().unwrap().iter())
            .map(|k| k.as_str().unwrap())
            .collect();
        for name in ["base", "checked", "loop"] {
            let (world, now) = world(name);
            let lay = Layout {
                width: Some(80),
                color: Toggle::Off,
                links: Toggle::Off,
                now,
            };
            for id in world.cases().keys() {
                let inp = inputs(&world, id.as_str(), now);
                let with_data = case_with_data(&inp, DataMode::WithData);
                assert!(with_data.data.is_some());
                both_ways(&with_data, &render::case(&with_data, &lay).unwrap(), now).unwrap();
                check_story_both_ways(&inp, &lay, &required, now);
            }
        }
    }

    fn work_entry(seq: u64, seat: &str, start: &str, end: &str, evidence: &Value) -> Entry {
        let payload = json!({
            "seat_id": seat,
            "work_id": format!("w-{seq}"),
            "started_at": start,
            "ended_at": end,
            "evidence": evidence,
        });
        let offset = i64::try_from(seq).unwrap().saturating_mul(1000);
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms: 1_700_000_000_000_i64.saturating_add(offset),
            spec_version: "a".repeat(64),
            case_id: None,
            provenance: StoredProvenance {
                source: String::from("runner"),
                r#ref: None,
                method: String::from("work"),
            },
            kind: String::from("work-recorded"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    #[test]
    fn cost_enforces_d23_f5_and_f6_truth_rules() {
        let (world, now) = world("base");
        let mut inp = inputs(&world, "c-000002", now);
        let case_seat = "s-000002";
        inp.trail.push(work_entry(
            900,
            case_seat,
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:01:00Z",
            &json!({ "readingsScope": "turn", "readings": { "usd": 1.25 } }),
        ));
        let doc = case(&inp);
        assert!(doc.cost.known, "{:?}", doc.cost);
        assert_eq!(doc.cost.turns, 1);
        assert_eq!(doc.cost.usd.as_ref().and_then(Number::as_f64), Some(1.25));
        both_ways(&doc, &lines(&doc, now), now).unwrap();

        inp.trail.push(work_entry(
            901,
            case_seat,
            "2026-01-01T00:02:00Z",
            "2026-01-01T00:03:00Z",
            &json!({ "readings": { "usd": 9.99 } }),
        ));
        let partial = case(&inp);
        assert!(!partial.cost.known && partial.cost.unknown_turns == 1);
        assert_eq!(partial.cost.usd, Number::from_f64(1.25));
        both_ways(&partial, &lines(&partial, now), now).unwrap();
        let mut u_inp = inputs(&world, "c-000002", now);
        u_inp.trail.push(work_entry(
            903,
            case_seat,
            "2026-01-01T00:02:00Z",
            "2026-01-01T00:03:00Z",
            &json!({ "readings": { "usd": 9.99 } }),
        ));
        let unknown = case(&u_inp);
        assert!(!unknown.cost.known && unknown.cost.usd.is_none());
        both_ways(&unknown, &lines(&unknown, now), now).unwrap();

        let mut s_inp = inputs(&world, "c-000001", now);
        s_inp.trail.push(work_entry(
            902,
            "s-000001",
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:01:00Z",
            &json!({ "readingsScope": "turn", "readings": { "usd": 5.0 } }),
        ));
        let ignored = case(&s_inp);
        assert_eq!(ignored.cost.turns, 0);
        assert!(ignored.cost.usd.is_none());
    }

    #[test]
    fn fields_selection_filters_json_and_text_and_suggests_typos() {
        let (world, now) = world("checked");
        let doc = case(&inputs(&world, "c-000001", now));
        let picked =
            render::json_fields(&doc, &[String::from("case"), String::from("state")]).unwrap();
        let val: Value = serde_json::from_str(&picked).unwrap();
        assert_eq!(val, json!({ "case": "c-000001", "state": "checked" }));
        let err = render::json_fields(&doc, &[String::from("stat")]).unwrap_err();
        assert_eq!(err.field, "stat");
        assert_eq!(err.suggestion.as_deref(), Some("state"));
        let raw_lines = lines(&doc, now);
        let doc_val = serde_json::to_value(&doc).unwrap();
        let filtered = render::filter_lines(&doc_val, raw_lines, &[String::from("state")]).unwrap();
        let text = render::plain(&filtered);
        assert!(
            text.contains("checked") && !text.contains("waiting on"),
            "{text}"
        );
    }

    fn answer_entry(seq: u64, case_id: &str, seat: &str, at_ms: i64) -> Entry {
        let payload = json!({
            "case_id": case_id,
            "seat_id": seat,
            "role": "lead",
            "shape": "decision",
            "payload": { "ok": true },
        });
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms,
            spec_version: "a".repeat(64),
            case_id: Some(case_id.to_owned()),
            provenance: StoredProvenance {
                source: String::from("seat"),
                r#ref: None,
                method: String::from("answer"),
            },
            kind: String::from("answer-recorded"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    fn assert_case_cost_view(inp: &CaseInputs, now: TimestampMs, want_usd: f64, want_text: &str) {
        let doc = case(inp);
        assert!(doc.cost.known && doc.cost.usd.as_ref().and_then(Number::as_f64) == Some(want_usd));
        let text = render::plain(&lines(&doc, now));
        assert!(
            text.contains(want_text) && !text.contains("c-000003"),
            "{text}"
        );
        both_ways(&doc, &lines(&doc, now), now).unwrap();
    }

    #[test]
    fn shared_turns_show_in_text_and_respect_invisible_answers() {
        let (world, now) = world("base");
        let cid = CaseId::new("c-000002").unwrap();
        let vis = BTreeSet::from([cid.clone()]);
        let mut inp = case_inputs_scoped(&world, &cid, Some((&vis, None)), now).unwrap();
        assert_eq!(inp.trail.len(), world.entries().len());
        let at_ms = 1_767_225_610_000_i64;
        let turn_usd = |v: f64| json!({ "readingsScope": "turn", "readings": { "usd": v } });
        let work = |seq, s, a, b, ev| work_entry(seq, s, a, b, &ev);
        inp.trail.extend([
            answer_entry(910, "c-000002", "s-000001", at_ms),
            answer_entry(911, "c-000003", "s-000001", at_ms),
            work(
                912,
                "s-000001",
                "2026-01-01T00:00:00Z",
                "2026-01-01T00:01:00Z",
                turn_usd(4.5),
            ),
        ]);
        let split_note = "1 shared turns split across cases";
        assert_case_cost_view(&inp, now, 2.25, split_note);
        inp.trail.push(work(
            913,
            "s-000002",
            "2026-01-01T00:02:00Z",
            "2026-01-01T00:03:00Z",
            turn_usd(1.25),
        ));
        assert_case_cost_view(&inp, now, 3.5, "$3.50");
        inp.trail.push(work(
            914,
            "s-000002",
            "2026-01-01T00:04:00Z",
            "2026-01-01T00:05:00Z",
            json!({ "readings": { "usd": 9.0 } }),
        ));
        let mixed = case(&inp);
        assert_eq!(
            mixed.cost.reason.as_deref(),
            Some("1 turns without per-turn readings; 1 shared turns split across cases")
        );
        both_ways(&mixed, &lines(&mixed, now), now).unwrap();
    }

    fn work_entry_with_cases(
        seq: u64,
        seat: &str,
        (start, end): (&str, &str),
        evidence: &Value,
        cases: &[&str],
    ) -> Entry {
        let mut payload = json!({
            "seat_id": seat,
            "work_id": format!("w-{seq}"),
            "started_at": start,
            "ended_at": end,
            "evidence": evidence,
        });
        if !cases.is_empty() {
            payload["cases"] = json!(cases);
        }
        let offset = i64::try_from(seq).unwrap().saturating_mul(1000);
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms: 1_700_000_000_000_i64.saturating_add(offset),
            spec_version: "a".repeat(64),
            case_id: None,
            provenance: StoredProvenance {
                source: String::from("runner"),
                r#ref: None,
                method: String::from("work"),
            },
            kind: String::from("work-recorded"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    fn seat_fact_entry(
        (seq, at_ms): (u64, i64),
        case_id: &str,
        kind: &str,
        provenance: StoredProvenance,
        payload: &Value,
    ) -> Entry {
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms,
            spec_version: "a".repeat(64),
            case_id: Some(case_id.to_owned()),
            provenance,
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    #[test]
    fn shared_turn_usd_splits_evenly_and_conserves_total() {
        let (world, now) = world("base");
        let turn = work_entry_with_cases(
            930,
            "s-000001",
            ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z"),
            &json!({ "readingsScope": "turn", "readings": { "usd": 3.0 } }),
            &["c-000001", "c-000002", "c-000003"],
        );
        let mut sum = 0.0_f64;
        for cid in ["c-000001", "c-000002", "c-000003"] {
            let mut inp = inputs(&world, cid, now);
            inp.trail.push(turn.clone());
            let doc = case(&inp);
            assert!(doc.cost.known, "{cid}: {:?}", doc.cost);
            assert_eq!(
                (
                    doc.cost.turns,
                    doc.cost.shared_turns,
                    doc.cost.unknown_turns
                ),
                (1, 1, 0)
            );
            let share = doc.cost.usd.as_ref().and_then(Number::as_f64).unwrap();
            assert!((share - 1.0).abs() < 1e-9, "{cid}: {share}");
            assert_eq!(
                doc.cost.reason.as_deref(),
                Some("1 shared turns split across cases")
            );
            both_ways(&doc, &lines(&doc, now), now).unwrap();
            sum += share;
        }
        assert!((sum - 3.0).abs() < 1e-9, "sum={sum}");
    }

    fn add_seat(
        seats: &mut BTreeMap<SeatId, SeatRecord>,
        spec: &CasesSpec,
        id: &str,
        role: &str,
        key: SeatKey,
    ) {
        let role_name = RoleName::new(role).unwrap();
        let validated = ValidatedSeatKey::new(&role_name, key, SeatLabels::new(), spec).unwrap();
        let sid = SeatId::new(id).unwrap();
        seats.insert(sid.clone(), SeatRecord::new(sid, role_name, validated));
    }

    fn legacy_prov(src: &str, rf: Option<&str>, m: &str) -> StoredProvenance {
        StoredProvenance {
            source: src.to_owned(),
            r#ref: rf.map(ToOwned::to_owned),
            method: m.to_owned(),
        }
    }

    fn legacy_act_entries() -> Vec<Entry> {
        let eng = legacy_prov("engine", None, "act");
        let seat = legacy_prov("seat", Some("s-000001"), "open");
        let at = |m: i64| 1_767_225_610_000_i64.saturating_add(m.saturating_mul(60_000));
        let mut out = vec![
            seat_fact_entry(
                (940, at(0)),
                "c-000002",
                "message-recorded",
                eng.clone(),
                &json!({ "case_id": "c-000002", "origin": { "kind": "direct-seat", "from_seat": "s-000001" }, "from_role": "lead", "to_role": "reader", "message_kind": "brief", "payload": { "text": "hi" }, "rendered": "hi" }),
            ),
            seat_fact_entry(
                (942, at(5)),
                "c-000003",
                "case-wait-recorded",
                eng.clone(),
                &json!({ "case_id": "c-000003", "by_seat": "s-000001", "by_role": "lead", "targets": [{ "kind": "case", "case_id": "c-000002" }] }),
            ),
            seat_fact_entry(
                (944, at(10)),
                "c-000002",
                "case-withdrawn",
                eng.clone(),
                &json!({ "case_id": "c-000002", "by_seat": "s-000001", "by_role": "lead", "reason": "superseded" }),
            ),
        ];
        out.extend(legacy_receipt_and_open_entries(&eng, &seat, at));
        out
    }

    fn legacy_receipt_and_open_entries(
        eng: &StoredProvenance,
        seat: &StoredProvenance,
        at: impl Fn(i64) -> i64,
    ) -> Vec<Entry> {
        vec![
            seat_fact_entry(
                (946, at(15)),
                "c-000003",
                "message-read",
                eng.clone(),
                &json!({ "case_id": "c-000003", "message": "f-000940", "seat_id": "s-000001" }),
            ),
            seat_fact_entry(
                (948, at(20)),
                "c-000003",
                "message-acked",
                eng.clone(),
                &json!({ "case_id": "c-000003", "message": "f-000940", "seat_id": "s-000001", "role": "lead", "payload": {} }),
            ),
            seat_fact_entry(
                (950, at(25)),
                "c-000001",
                "case-opened",
                seat.clone(),
                &json!({ "case_id": "c-000001", "protocol": "outcome", "origin": { "kind": "external" }, "data": {} }),
            ),
        ]
    }

    fn legacy_work_entries() -> Vec<Entry> {
        let usd = |v: f64| json!({ "readingsScope": "turn", "readings": { "usd": v } });
        let w = |seq: u64, seat: &str, m: u8, v: f64| {
            let a = format!("2026-01-01T00:{m:02}:00Z");
            let b = format!("2026-01-01T00:{:02}:00Z", m.saturating_add(1));
            work_entry(seq, seat, &a, &b, &usd(v))
        };
        vec![
            w(941, "s-000001", 0, 0.5),
            w(943, "s-000001", 5, 0.75),
            w(945, "s-000001", 10, 1.25),
            w(947, "s-000001", 15, 0.25),
            w(949, "s-000001", 20, 0.5),
            w(951, "s-000001", 25, 0.5),
            w(952, "s-000010", 30, 2.0),
        ]
    }

    #[test]
    fn legacy_unbound_turns_attribute_from_seat_acts_and_ancestor() {
        let (world, now) = world("base");
        let base_inp = inputs(&world, "c-000001", now);
        let spec = base_inp.spec.as_ref().unwrap().clone();
        let mut seats = base_inp.seats;
        add_seat(
            &mut seats,
            &spec,
            "s-000010",
            "lead",
            SeatKey::Ancestor {
                protocol: ProtocolName::new("outcome").unwrap(),
                case_id: CaseId::new("c-000001").unwrap(),
            },
        );
        let mut trail = base_inp.trail;
        trail.extend(legacy_act_entries());
        trail.extend(legacy_work_entries());
        let snapshot_before = trail.clone();
        let cost_of = |cid: &str| {
            let mut inp = inputs(&world, cid, now);
            inp.seats = seats.clone();
            inp.trail = trail.clone();
            case(&inp).cost
        };
        let c1 = cost_of("c-000001");
        let c2 = cost_of("c-000002");
        let c3 = cost_of("c-000003");
        assert!(c1.known && c1.usd.as_ref().and_then(Number::as_f64) == Some(2.5));
        assert!(c2.known && c2.usd.as_ref().and_then(Number::as_f64) == Some(1.75));
        assert!(c3.known && c3.usd.as_ref().and_then(Number::as_f64) == Some(1.5));
        assert_eq!(trail, snapshot_before);
    }

    #[test]
    fn explicit_cases_win_and_case_bound_seat_owns_every_turn() {
        let (world, now) = world("base");
        let at_ms = 1_767_225_610_000_i64;
        let extra = vec![
            answer_entry(950, "c-000002", "s-000001", at_ms),
            work_entry_with_cases(
                951,
                "s-000001",
                ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z"),
                &json!({ "readingsScope": "turn", "readings": { "usd": 1.5 } }),
                &["c-000001"],
            ),
            work_entry_with_cases(
                952,
                "s-000002",
                ("2026-01-01T00:02:00Z", "2026-01-01T00:03:00Z"),
                &json!({ "readingsScope": "turn", "readings": { "usd": 2.5 } }),
                &["c-000003"],
            ),
        ];
        let cost_of = |cid: &str| {
            let mut inp = inputs(&world, cid, now);
            inp.trail.extend(extra.clone());
            case(&inp).cost
        };
        let c1 = cost_of("c-000001");
        let c2 = cost_of("c-000002");
        let c3 = cost_of("c-000003");
        assert!(c1.known && c1.usd.as_ref().and_then(Number::as_f64) == Some(1.5));
        assert!(c2.known && c2.usd.as_ref().and_then(Number::as_f64) == Some(2.5));
        assert!(!c3.known && c3.turns == 0 && c3.usd.is_none());
    }

    #[test]
    fn nonexistent_work_cases_do_not_absorb_shared_usd() {
        let (world, now) = world("base");
        let turn = work_entry_with_cases(
            960,
            "s-000001",
            ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z"),
            &json!({ "readingsScope": "turn", "readings": { "usd": 2.0 } }),
            &["c-000001", "c-999999"],
        );
        let mut inp = inputs(&world, "c-000001", now);
        inp.trail.push(turn);
        let doc = case(&inp);
        assert!(doc.cost.known && doc.cost.shared_turns == 0 && doc.cost.turns == 1);
        assert_eq!(doc.cost.usd.as_ref().and_then(Number::as_f64), Some(2.0));
        both_ways(&doc, &lines(&doc, now), now).unwrap();
    }

    #[test]
    fn nested_data_satisfies_both_ways_and_does_not_leak_into_fields() {
        let (world, now) = world("base");
        let mut doc = case_with_data(&inputs(&world, "c-000001", now), DataMode::WithData);
        doc.data = Some(
            json!({
                "title": "nested case",
                "meta": { "owner": "lead", "depth": 2 },
                "plan": [{ "title": "S2a", "estLines": 850 }],
                "after": []
            })
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        );
        let rendered = lines(&doc, now);
        both_ways(&doc, &rendered, now).unwrap();
        let plain = render::plain(&rendered);
        assert!(plain.contains("meta.owner: lead") && plain.contains("plan.0.title: S2a"));

        let doc_val = serde_json::to_value(&doc).unwrap();
        let only_fields =
            render::filter_lines(&doc_val, rendered, &[String::from("fields")]).unwrap();
        let fields_text = render::plain(&only_fields);
        assert!(
            fields_text.contains("fields") && !fields_text.contains("plan.0.title"),
            "{fields_text}"
        );
    }

    fn parent_entry(seq: u64, batch: &str, kind: &str, payload: &Value) -> Entry {
        let offset = i64::try_from(seq).unwrap().saturating_mul(1000);
        StoredEntry {
            seq: Some(seq),
            batch_id: batch.to_owned(),
            id: format!("f-{seq:06}"),
            at_ms: 1_767_225_700_000_i64.saturating_add(offset),
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("step"),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    fn blind_parent_events() -> Vec<Entry> {
        vec![
            parent_entry(
                920,
                "b-000920",
                "child-ended",
                &json!({ "parent_case_id": "c-000001", "child_case_id": "c-000003", "protocol": "reading", "outcome": "closed" }),
            ),
            parent_entry(
                921,
                "b-000921",
                "child-ended",
                &json!({ "parent_case_id": "c-000001", "child_case_id": "c-000002", "protocol": "reading", "outcome": "closed" }),
            ),
            parent_entry(
                922,
                "b-000922",
                "message-recorded",
                &json!({ "case_id": "c-000001", "origin": { "kind": "direct-seat", "from_seat": "s-000001" }, "from_role": "lead", "to_role": "lead", "message_kind": "secret-ping", "payload": {}, "rendered": "secret" }),
            ),
            parent_entry(
                923,
                "b-000922",
                "message-delivered",
                &json!({ "case_id": "c-000001", "message": "f-000922", "seat_id": "s-000001", "attempt": 1 }),
            ),
            parent_entry(
                924,
                "b-000924",
                "message-recorded",
                &json!({ "case_id": "c-000001", "origin": { "kind": "direct-seat", "from_seat": "s-000001" }, "from_role": "lead", "to_role": "reader", "message_kind": "own-ping", "payload": {}, "rendered": "own" }),
            ),
            parent_entry(
                925,
                "b-000924",
                "message-delivered",
                &json!({ "case_id": "c-000001", "message": "f-000924", "seat_id": "s-000002", "attempt": 1 }),
            ),
        ]
    }

    #[test]
    fn blind_seat_story_hides_out_of_view_child_ended_and_other_seats_messages() {
        let (world, now) = world("base");
        let vis = BTreeSet::from([
            CaseId::new("c-000001").unwrap(),
            CaseId::new("c-000002").unwrap(),
        ]);
        let viewer = SeatId::new("s-000002").unwrap();
        let mut seat_inp = case_inputs_scoped(
            &world,
            &CaseId::new("c-000001").unwrap(),
            Some((&vis, Some(&viewer))),
            now,
        )
        .unwrap();
        let mut host_inp = inputs(&world, "c-000001", now);
        let extra = blind_parent_events();
        seat_inp.trail.extend(extra.clone());
        host_inp.trail.extend(extra);

        for mode in [StoryMode::Folded, StoryMode::All] {
            let seat_doc = story(&seat_inp, mode);
            let seat_json = serde_json::to_string(&seat_doc).unwrap();
            assert!(
                !seat_json.contains("c-000003") && !seat_json.contains("b-000920"),
                "{seat_json}"
            );
            assert!(!seat_json.contains("b-000922"), "{seat_json}");
            assert!(
                seat_json.contains("c-000002") && seat_json.contains("b-000924"),
                "{seat_json}"
            );

            let host_doc = story(&host_inp, mode);
            let host_json = serde_json::to_string(&host_doc).unwrap();
            assert!(
                host_json.contains("c-000003") && host_json.contains("b-000922"),
                "{host_json}"
            );
        }
    }

    type PtrSpans<'a> = BTreeMap<&'a str, Vec<(&'a Span, bool)>>;

    fn check_pointer_spans(
        value: &Value,
        lines: &[Line],
        now: TimestampMs,
        width: Option<u16>,
    ) -> Result<(), String> {
        let mut by_ptr: PtrSpans<'_> = BTreeMap::new();
        for (line, (idx, span)) in lines
            .iter()
            .flat_map(|line| line.iter().enumerate().map(move |pair| (line, pair)))
        {
            if let Some(pointer) = span.source.as_deref() {
                let spaced = line
                    .get(idx.saturating_add(1))
                    .is_some_and(|s| s.text == " ")
                    && line
                        .get(idx.saturating_add(2))
                        .is_some_and(|s| s.text == "\\");
                by_ptr.entry(pointer).or_default().push((span, spaced));
            }
        }
        for (pointer, group) in &by_ptr {
            let want = shown(pointer, value.pointer(pointer).unwrap_or(&Value::Null), now);
            check_one_pointer(pointer, group, &want, width)?;
        }
        Ok(())
    }

    fn check_one_pointer(
        pointer: &str,
        group: &[(&Span, bool)],
        want: &str,
        width: Option<u16>,
    ) -> Result<(), String> {
        if group.len() == 1 {
            let text = group[0].0.text.as_str();
            let cut_ok = width.is_some()
                && text
                    .strip_suffix('…')
                    .is_some_and(|p| want.starts_with(p) && p.len() < want.len());
            if text != want && !cut_ok {
                return Err(format!("(a) {pointer} shows {text:?}, want {want:?}"));
            }
            return Ok(());
        }
        if width.is_none() {
            return Err(format!("(a) unexpected multi-span {pointer} without width"));
        }
        let mut joined = String::new();
        for (i, (span, spaced)) in group.iter().enumerate() {
            joined.push_str(&span.text);
            if i.saturating_add(1) < group.len() && *spaced {
                joined.push(' ');
            }
        }
        if joined != want && joined.replace("''", "") != want {
            return Err(format!(
                "(a) wrapped {pointer} shows {joined:?}, want {want:?}"
            ));
        }
        Ok(())
    }

    fn both_ways_cases(
        doc: &CasesDoc,
        lines: &[Line],
        now: TimestampMs,
        width: Option<u16>,
        extra_omitted: &[&str],
    ) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let spans: Vec<&Span> = lines.iter().flatten().collect();
        check_pointer_spans(&value, lines, now, width)?;
        let mut all = Vec::new();
        leaves(&value, "", &mut all);
        for pointer in all {
            let seen = spans
                .iter()
                .any(|span| span.source.as_deref() == Some(pointer.as_str()));
            let is_data = pointer.starts_with("/rows/") && pointer.contains("/data/");
            if !seen
                && !is_data
                && !json_only_in(&pointer, CasesDoc::JSON_ONLY)
                && !json_only_in(&pointer, extra_omitted)
            {
                return Err(format!("(b) {pointer} is in JSON and not in text"));
            }
        }
        for span in spans.iter().filter(|span| span.source.is_none()) {
            let text = span.text.trim();
            let width_ok = width.is_some_and(|w| text == w.to_string());
            if !text.is_empty() && !CasesDoc::LABELS.contains(&text) && !width_ok {
                return Err(format!("(c) label {text:?} is not in CasesDoc::LABELS"));
            }
        }
        Ok(())
    }

    fn cases_world_from(
        w: &ReplayedWorld,
        _now: TimestampMs,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        let mut store = MemoryTrailStore::new();
        let specs: Vec<_> = w.specs().values().cloned().collect();
        for (hash, spec) in w.specs() {
            store
                .put_spec_artifact(hash, spec.canonical_cases_json(), TimestampMs::new(0))
                .unwrap();
        }
        for batch in w.entries().chunk_by(|a, b| a.batch_id() == b.batch_id()) {
            store.append_batch(batch).unwrap();
        }
        Engine::open_existing_with_specs(
            store,
            ManualClock::new(TimestampMs::new(0)),
            ValidatorRegistry::new(),
            &specs,
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn instance_cases_for<'a>(
        instance: &str,
        world: &'a Engine<MemoryTrailStore, ManualClock>,
    ) -> InstanceCases<'a> {
        InstanceCases {
            instance: instance.to_owned(),
            world,
            visible: None,
            viewer_seat: None,
            stuck: None,
            gate_broken: None,
            running_turns: None,
            vocab: InstanceVocab::default(),
        }
    }

    fn cases_doc_for(world: &ReplayedWorld, now: TimestampMs, filter: &CasesFilter) -> CasesDoc {
        let cw = cases_world_from(world, now);
        let inputs = CasesInputs {
            instances: vec![instance_cases_for("acme", &cw)],
            scope: CasesScope::Single,
            skipped: Vec::new(),
            now,
        };
        cases(&inputs, filter).unwrap()
    }

    fn obj_keys(val: &Value) -> BTreeSet<&str> {
        val.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn str_set(val: &Value) -> BTreeSet<&str> {
        val.as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap())
            .collect()
    }

    #[test]
    fn cases_doc_holds_both_ways_and_schema_keys_in_default_mode() {
        let schema: Value = serde_json::from_str(CASES_SCHEMA).unwrap();
        let required = str_set(&schema["required"]);
        let row_req = str_set(&schema["properties"]["rows"]["items"]["required"]);
        let row_props = obj_keys(&schema["properties"]["rows"]["items"]["properties"]);
        for name in ["base", "checked", "loop"] {
            let (w, now) = world(name);
            let doc = cases_doc_for(&w, now, &CasesFilter::default());
            let val = serde_json::to_value(&doc).unwrap();
            assert_eq!(obj_keys(&val), required, "telar.cases/1 keys drift");
            if let Some(first) = val["rows"].as_array().unwrap().first() {
                let rkeys = obj_keys(first);
                assert!(
                    row_req.is_subset(&rkeys) && rkeys.is_subset(&row_props),
                    "CasesRow keys drift: {rkeys:?}"
                );
            }
            let lay = Layout {
                width: None,
                color: Toggle::Off,
                links: Toggle::Off,
                now,
            };
            let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
            both_ways_cases(&doc, &rendered, now, None, &[]).unwrap();
            if name == "checked" {
                let mut dropped = rendered;
                dropped[1].retain(|s| s.source.as_deref() != Some("/rows/0/case"));
                let err = both_ways_cases(&doc, &dropped, now, None, &[]).unwrap_err();
                assert!(err.starts_with("(b) /rows/0/case"), "{err}");
            }
        }
    }

    #[test]
    fn cases_doc_gate_broken_keeps_waiting_on_roles_and_renders_label() {
        let (w, now) = world("checked");
        let cid = CaseId::new("c-000001").unwrap();
        let broken = BTreeSet::from([cid]);
        let cw = cases_world_from(&w, now);
        let mut inst = instance_cases_for("acme", &cw);
        inst.gate_broken = Some(&broken);
        let inputs = CasesInputs {
            instances: vec![inst],
            scope: CasesScope::Single,
            skipped: Vec::new(),
            now,
        };
        let doc = cases(&inputs, &CasesFilter::default()).unwrap();
        let val = serde_json::to_value(&doc).unwrap();
        let row = &val["rows"][0];
        assert_eq!(row["gateBroken"], json!(true), "{val}");
        assert!(
            row["waitingOn"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r != &json!("[gate broken]")),
            "{val}"
        );
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
        both_ways_cases(&doc, &rendered, now, None, &[]).unwrap();
        assert!(render::plain(&rendered).contains("[gate broken]"));
    }

    fn assert_empty_cases_fields(w: &ReplayedWorld, now: TimestampMs, lay: &Layout) {
        let empty = cases_doc_for(
            w,
            now,
            &CasesFilter {
                since: Some((
                    TimestampMs::new(now.as_i64().saturating_add(86_400_000)),
                    String::from("2999-01-01"),
                )),
                ..CasesFilter::default()
            },
        );
        assert_eq!(empty.rows.len(), 0);
        assert!(
            empty.known_fields.contains("head"),
            "{:?}",
            empty.known_fields
        );
        let empty_fields = vec![String::from("case"), String::from("head")];
        let empty_text =
            render::plain(&render::cases(&empty, &empty_fields, Toggle::Off, lay).unwrap());
        assert_eq!(empty_text.trim(), "No matching cases.");
        let empty_json: Value =
            serde_json::from_str(&render::cases_json_fields(&empty, &empty_fields).unwrap())
                .unwrap();
        assert_eq!(
            empty_json,
            json!({ "fields": ["case", "head"], "rows": [] })
        );
    }

    #[test]
    fn cases_doc_fields_mode_selects_columns_and_json_and_suggests_typos() {
        let (w, now) = world("checked");
        let doc = cases_doc_for(&w, now, &CasesFilter::default());
        let fields = vec![String::from("case"), String::from("title")];
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&doc, &fields, Toggle::Off, &lay).unwrap();
        let hidden = [
            "/rows/*/state",
            "/rows/*/ageMs",
            "/rows/*/waitingOn/*",
            "/rows/*/missing",
        ];
        both_ways_cases(&doc, &rendered, now, None, &hidden).unwrap();
        let text = render::plain(&rendered);
        assert!(text.lines().next().unwrap().contains("CASE"));
        assert!(!text.lines().next().unwrap().contains("STATE"));

        let json_out = render::cases_json_fields(&doc, &fields).unwrap();
        let parsed: Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(
            obj_keys(&parsed),
            BTreeSet::from(["fields", "rows"]),
            "{json_out}"
        );
        assert_eq!(parsed["fields"], json!(["case", "title"]));
        let row_obj = parsed["rows"][0].as_object().unwrap();
        assert_eq!(row_obj.len(), 2);
        assert!(row_obj.contains_key("case") && row_obj.contains_key("title"));

        let err = render::cases(&doc, &[String::from("titlex")], Toggle::Off, &lay).unwrap_err();
        assert_eq!(err.suggestion.as_deref(), Some("title"));
        assert_empty_cases_fields(&w, now, &lay);
    }

    #[test]
    fn cases_doc_narrow_80_columns_fits_width_and_marks_hidden_columns() {
        let (w, now) = world("base");
        let fields = vec![
            String::from("case"),
            String::from("protocol"),
            String::from("state"),
            String::from("age"),
            String::from("cost"),
            String::from("title"),
        ];
        let mut doc = cases_doc_for(
            &w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                fields: fields.clone(),
                ..CasesFilter::default()
            },
        );
        doc.rows[0].title = "a".repeat(120);
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&doc, &fields, Toggle::Off, &lay).unwrap();
        let text = render::plain(&rendered);
        assert!(text.contains("hidden at 80 columns:"), "{text}");
        assert!(text.contains("COST"), "{text}");
        assert!(text.contains("PROTOCOL"), "{text}");
        assert!(
            text.contains("-i acme") && text.contains("--all") && text.contains("--wide"),
            "{text}"
        );
        for line in text.lines() {
            assert!(
                line.len() <= 80,
                "line exceeds 80 bytes ({}): {line}",
                line.len()
            );
        }
        both_ways_cases(
            &doc,
            &rendered,
            now,
            Some(80),
            &["/rows/*/waitingOn/*", "/rows/*/missing", "/rows/*/ageMs"],
        )
        .unwrap();
    }

    #[test]
    fn cases_doc_pipe_mode_has_no_width_cuts_and_table_helpers_work() {
        let (w, now) = world("base");
        let mut doc = cases_doc_for(&w, now, &CasesFilter::default());
        let long = "x".repeat(120);
        doc.rows[0].title = long.clone();
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
        let text = render::plain(&rendered);
        assert!(text.contains(&long), "{text}");
        assert!(!text.contains("hidden at"), "{text}");
        assert!(!text.contains('…'), "{text}");
        both_ways_cases(&doc, &rendered, now, None, &[]).unwrap();

        let table = render_table(
            &["INSTANCE", "HOST"],
            &[
                vec![String::from("alpha"), String::from("running")],
                vec![String::from("b"), String::from("paused")],
            ],
        );
        assert_eq!(table, "INSTANCE  HOST\nalpha     running\nb         paused");
        assert_eq!(
            aligned_rows(&[vec![String::from("a"), String::from("b")]]),
            vec!["a  b"]
        );
        assert_eq!(format_age(10_000, 5_000), "5s ago");
        assert_eq!(format_age(200_000, 20_000), "3m ago");
    }

    #[test]
    fn cases_doc_cost_matches_case_doc_d23_rules() {
        let (w, now) = world("base");
        let doc = cases_doc_for(
            &w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                ..CasesFilter::default()
            },
        );
        for row in &doc.rows {
            let cdoc = case(&inputs(&w, &row.case, now));
            assert_eq!(row.cost, cdoc.cost, "cost mismatch on {}", row.case);
        }
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let fields = vec![
            String::from("case"),
            String::from("title"),
            String::from("cost"),
        ];
        let rendered = render::cases(&doc, &fields, Toggle::Off, &lay).unwrap();
        both_ways_cases(
            &doc,
            &rendered,
            now,
            None,
            &[
                "/rows/*/state",
                "/rows/*/ageMs",
                "/rows/*/waitingOn/*",
                "/rows/*/missing",
            ],
        )
        .unwrap();
    }

    #[test]
    fn cases_doc_multi_instance_holds_both_ways_and_refuses_ambiguous_under() {
        let (w, now) = world("base");
        let cw = cases_world_from(&w, now);
        let inputs = CasesInputs {
            instances: vec![
                instance_cases_for("alpha", &cw),
                instance_cases_for("beta", &cw),
            ],
            scope: CasesScope::Multi,
            skipped: Vec::new(),
            now,
        };
        let doc = cases(&inputs, &CasesFilter::default()).unwrap();
        assert_eq!(doc.instances.len(), 2);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
        both_ways_cases(&doc, &rendered, now, None, &[]).unwrap();

        let err = cases(
            &inputs,
            &CasesFilter {
                under: Some(String::from("c-000001")),
                ..CasesFilter::default()
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "AMBIGUOUS_CASE");
        assert!(err.message.contains("alpha/c-000001") && err.message.contains("beta/c-000001"));
        assert_eq!(err.fix, "telar cases --under alpha/c-000001");
    }

    #[test]
    fn cases_doc_narrow_80_columns_wraps_long_overflow_command_runnably() {
        let (w, now) = world("base");
        let mut doc = cases_doc_for(
            &w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                limit: Some(1),
                ..CasesFilter::default()
            },
        );
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let cmds = [
            String::from(
                "telar cases -i acme --all --protocol outcome --match outcome --match outcome --match outcome --limit 0",
            ),
            format!(
                "telar cases -i acme --protocol {} --limit 0",
                "reconciliation-ledger-".repeat(5)
            ),
        ];
        for cmd in &cmds {
            doc.overflow.as_mut().unwrap().command = cmd.clone();
            let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
            let text = render::plain(&rendered);
            assert!(!text.contains("hidden at 80 columns:"), "{text}");
            assert!(
                text.contains("--limit 0") && text.contains("-i acme"),
                "{text}"
            );
            assert!(text.lines().all(|l| l.len() <= 80), "{text}");
            assert!(
                !text
                    .lines()
                    .any(|l| l.trim_start().starts_with("telar") && l.contains('…')),
                "{text}"
            );
            both_ways_cases(&doc, &rendered, now, Some(80), &[]).unwrap();
        }
        let pipe = Layout { width: None, ..lay };
        let pipe_text = render::plain(&render::cases(&doc, &[], Toggle::Off, &pipe).unwrap());
        assert!(pipe_text.contains(&cmds[1]), "{pipe_text}");
    }

    #[test]
    fn cases_doc_tabbed_match_normalizes_whitespace_and_fits_80_columns() {
        let (w, now) = world("base");
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let tabbed = vec!["reading"; 20].join("\t");
        let tdoc = cases_doc_for(
            &w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                limit: Some(1),
                match_words: vec![tabbed],
                ..CasesFilter::default()
            },
        );
        let trendered = render::cases(&tdoc, &[], Toggle::Off, &lay).unwrap();
        let ttext = render::plain(&trendered);
        assert!(
            !ttext.contains('\t'),
            "tab leaked into rendered escape:\n{ttext}"
        );
        assert!(ttext.lines().all(|l| l.len() <= 80), "{ttext}");
        both_ways_cases(&tdoc, &trendered, now, Some(80), &[]).unwrap();
    }

    fn sample_view_meta() -> ViewMeta {
        let s = |r| ColumnRole::Scalar(r);
        let columns = BTreeMap::from([
            (String::from("id"), s(ScalarColumnRole::Id)),
            (String::from("title"), s(ScalarColumnRole::Title)),
            (String::from("at"), s(ScalarColumnRole::Time)),
            (String::from("cost"), s(ScalarColumnRole::Money)),
            (String::from("raw"), s(ScalarColumnRole::Json)),
            (
                String::from("supersedes"),
                ColumnRole::Relation {
                    fact: String::from("replaces"),
                },
            ),
        ]);
        ViewMeta {
            name: String::from("decisions"),
            summary: String::from("Decisions recorded"),
            args: Vec::new(),
            columns,
            show: ["id", "title", "at", "cost"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            match_cols: vec![String::from("title")],
            limit: 50,
            empty: None,
            next: vec![String::from("telar cases")],
            examples: vec![String::from("telar query decisions")],
        }
    }

    fn sample_view_doc(now: TimestampMs) -> ViewDoc {
        let row = json!({
            "id": "f-000001", "title": "Use defineView everywhere",
            "at": "2026-12-06T10:00:00Z", "cost": 1.25,
            "raw": { "secret": true }, "supersedes": "f-000000"
        })
        .as_object()
        .unwrap()
        .clone();
        let inputs = ViewInputs {
            meta: sample_view_meta(),
            args: BTreeMap::new(),
            instances: vec![InstanceViewRows {
                instance: String::from("acme"),
                rows: vec![row],
            }],
            multi_instance: false,
            skipped: Vec::new(),
            now,
        };
        view(&inputs, &ViewFilter::default()).unwrap()
    }

    #[test]
    fn view_doc_holds_both_ways_and_schema_keys() {
        let schema: Value = serde_json::from_str(VIEW_SCHEMA).unwrap();
        let required: BTreeSet<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap())
            .collect();
        let now = TimestampMs::new(1_796_800_000_000);
        let doc = sample_view_doc(now);
        let val = serde_json::to_value(&doc).unwrap();
        let keys: BTreeSet<&str> = val
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, required, "telar.view/1 keys drift from schema");
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let lines = render::view(&doc, &lay);
        verify_view_both_ways(&doc, &lines, &lay).unwrap();
        let plain = render::plain(&lines);
        assert!(plain.contains("(replaces f-000000)"), "{plain}");
        assert!(!plain.contains("secret"), "{plain}");
    }

    #[test]
    fn mutant_view_drop_role_span_fails_b() {
        let now = TimestampMs::new(1_796_800_000_000);
        let doc = sample_view_doc(now);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut lines = render::view(&doc, &lay);
        for line in &mut lines {
            line.retain(|s| s.source.as_deref() != Some("/rows/0/cost"));
        }
        let err = verify_view_both_ways(&doc, &lines, &lay).unwrap_err();
        assert!(err.starts_with("(b) /rows/0/cost"), "{err}");
    }

    #[test]
    fn mutant_view_wrong_time_zone_fails_a() {
        let now = TimestampMs::new(1_796_800_000_000);
        let doc = sample_view_doc(now);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut lines = render::view(&doc, &lay);
        let span = lines
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/rows/0/at"))
            .unwrap();
        span.text = String::from("2026-12-06 12:00");
        let err = verify_view_both_ways(&doc, &lines, &lay).unwrap_err();
        assert!(err.starts_with("(a) /rows/0/at"), "{err}");
    }

    #[test]
    fn mutant_view_show_json_column_fails_c() {
        let now = TimestampMs::new(1_796_800_000_000);
        let doc = sample_view_doc(now);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut lines = render::view(&doc, &lay);
        lines.push(vec![Span {
            text: String::from("{\"secret\":true}"),
            style: Style::Plain,
            link: None,
            source: Some(String::from("/rows/0/raw")),
        }]);
        let err = verify_view_both_ways(&doc, &lines, &lay).unwrap_err();
        assert!(err.starts_with("(c)"), "{err}");
    }

    fn parameterized_view_inputs(now: TimestampMs) -> ViewInputs {
        let mut meta = sample_view_meta();
        meta.name = String::from("decisions");
        meta.columns.insert(
            String::from("body"),
            ColumnRole::Scalar(ScalarColumnRole::Text),
        );
        meta.args = vec![ViewArgMeta {
            name: String::from("case"),
            completes: None,
            description: None,
        }];
        let mut row = serde_json::Map::new();
        row.insert(String::from("id"), json!("f-1"));
        row.insert(String::from("title"), json!("Ship"));
        row.insert(String::from("body"), json!("x".repeat(200)));
        row.insert(String::from("at"), json!("2026-12-07T00:00:00Z"));
        ViewInputs {
            meta,
            args: BTreeMap::from([(String::from("case"), String::from("c-000001"))]),
            instances: vec![InstanceViewRows {
                instance: String::from("acme"),
                rows: vec![row],
            }],
            multi_instance: false,
            skipped: Vec::new(),
            now,
        }
    }

    #[test]
    fn parameterized_view_carries_positional_args_in_escape_and_fixes() {
        let now = TimestampMs::new(1_796_800_000_000);
        let inputs = parameterized_view_inputs(now);
        let doc = view(
            &inputs,
            &ViewFilter {
                fields: vec![String::from("id"), String::from("body")],
                ..ViewFilter::default()
            },
        )
        .unwrap();
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let lines = render::view(&doc, &lay);
        verify_view_both_ways(&doc, &lines, &lay).unwrap();
        let plain = render::plain(&lines);
        assert!(
            plain.contains("telar query decisions c-000001 --json"),
            "{plain}"
        );
        let field_err = view(
            &inputs,
            &ViewFilter {
                fields: vec![String::from("bdy")],
                ..ViewFilter::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            field_err.fix,
            "telar query decisions c-000001 --fields body"
        );
        let since_err = view(
            &inputs,
            &ViewFilter {
                since: Some(String::from("bad")),
                ..ViewFilter::default()
            },
        )
        .unwrap_err();
        assert_eq!(since_err.fix, "telar query decisions c-000001 --since 1d");
    }

    #[test]
    fn leading_dash_positional_puts_options_before_double_dash() {
        let now = TimestampMs::new(1_796_800_000_000);
        let mut inputs = parameterized_view_inputs(now);
        inputs.args = BTreeMap::from([(String::from("case"), String::from("-x"))]);
        let doc = view(
            &inputs,
            &ViewFilter {
                fields: vec![String::from("id"), String::from("body")],
                ..ViewFilter::default()
            },
        )
        .unwrap();
        assert_eq!(doc.escape_cmd(), "telar query decisions --json -- -x");
        assert_eq!(
            doc.cmd_with_options(&["--fields", "raw", "--json"]),
            "telar query decisions --fields raw --json -- -x"
        );
        let field_err = view(
            &inputs,
            &ViewFilter {
                fields: vec![String::from("bdy")],
                ..ViewFilter::default()
            },
        )
        .unwrap_err();
        assert_eq!(field_err.fix, "telar query decisions --fields body -- -x");
        let since_err = view(
            &inputs,
            &ViewFilter {
                since: Some(String::from("bad")),
                ..ViewFilter::default()
            },
        )
        .unwrap_err();
        assert_eq!(since_err.fix, "telar query decisions --since 1d -- -x");
    }

    #[test]
    fn cases_wide_command_preserves_explicit_limit_while_overflow_forces_zero() {
        let (w, now) = world("base");
        let explicit = cases_doc_for(
            &w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                limit: Some(1),
                ..CasesFilter::default()
            },
        );
        assert!(
            explicit.wide_command.contains("--limit 1") && explicit.wide_command.contains("--wide"),
            "{}",
            explicit.wide_command
        );
        assert!(
            explicit
                .overflow
                .as_ref()
                .unwrap()
                .command
                .contains("--limit 0"),
            "{:?}",
            explicit.overflow
        );
        let default_doc = cases_doc_for(&w, now, &CasesFilter::default());
        assert!(
            !default_doc.wide_command.contains("--limit"),
            "{}",
            default_doc.wide_command
        );
    }

    fn verify_show_both_ways(
        doc: &ShowDoc,
        lines: &[Line],
        layout: &Layout,
        mode: ShowMode,
    ) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let (main_lines, sec_map) = partition_section_lines(lines, extract_show_section_prefix);
        let main_spans: Vec<&Span> = main_lines.iter().flatten().collect();
        let overflow = collect_show_overflow(&main_spans)?;
        verify_show_sections(doc, &sec_map, &overflow, layout, mode)?;
        check_show_spans_a(doc, &value, &main_spans, layout.now, mode)?;
        check_show_leaves_b(doc, &value, &main_spans, &overflow, mode)?;
        check_show_labels_c(&main_spans)
    }

    fn verify_show_sections(
        doc: &ShowDoc,
        sec_map: &BTreeMap<String, Vec<Line>>,
        overflow: &BTreeMap<String, usize>,
        layout: &Layout,
        mode: ShowMode,
    ) -> Result<(), String> {
        for (d_idx, debt) in doc.debts.iter().enumerate() {
            let omitted = overflow
                .get(&format!("/debts/{d_idx}/sections"))
                .copied()
                .unwrap_or(0);
            if mode == ShowMode::Full && omitted > 0 {
                return Err(String::from(
                    "(a) unexpected sections overflow in Full mode",
                ));
            }
            verify_debt_sections(d_idx, &debt.sections, omitted, (sec_map, layout))?;
        }
        Ok(())
    }

    fn verify_debt_sections(
        d_idx: usize,
        sections: &[ViewDoc],
        omitted: usize,
        (sec_map, layout): (&SectionMap, &Layout),
    ) -> Result<(), String> {
        let shown_count = sections.len().saturating_sub(omitted);
        let empty = Vec::new();
        for (s_idx, sec) in sections.iter().enumerate() {
            let prefix = format!("/debts/{d_idx}/sections/{s_idx}");
            if s_idx >= shown_count && sec_map.contains_key(&prefix) {
                return Err(format!("(a) omitted section {prefix} still rendered"));
            }
            if s_idx >= shown_count {
                continue;
            }
            let sec_lines = sec_map.get(&prefix).unwrap_or(&empty);
            verify_view_both_ways(sec, sec_lines, layout)?;
        }
        Ok(())
    }

    fn collect_show_overflow(spans: &[&Span]) -> Result<BTreeMap<String, usize>, String> {
        let mut out = BTreeMap::new();
        for span in spans {
            let Some(ptr) = span.source.as_deref() else {
                continue;
            };
            if !is_debt_overflow_array(ptr) {
                continue;
            }
            let count: usize = span.text.parse().map_err(|err| {
                format!(
                    "(a) {ptr} overflow count {:?} is not a usize: {err}",
                    span.text
                )
            })?;
            if count == 0 {
                return Err(format!("(a) {ptr} overflow count must be positive"));
            }
            out.insert(ptr.to_owned(), count);
        }
        Ok(out)
    }

    fn check_show_spans_a(
        doc: &ShowDoc,
        value: &Value,
        spans: &[&Span],
        now: TimestampMs,
        mode: ShowMode,
    ) -> Result<(), String> {
        let seen: BTreeSet<&str> = spans.iter().filter_map(|s| s.source.as_deref()).collect();
        for span in spans {
            check_one_show_span(doc, value, span, (&seen, now), mode)?;
        }
        Ok(())
    }

    fn check_one_show_span(
        doc: &ShowDoc,
        value: &Value,
        span: &Span,
        (seen, now): (&BTreeSet<&str>, TimestampMs),
        mode: ShowMode,
    ) -> Result<(), String> {
        let Some(ptr) = span.source.as_deref() else {
            return Ok(());
        };
        let text = span.text.as_str();
        if let Some(rest) = ptr.strip_prefix("/seat/labels/") {
            let key = rest.replace("~1", "/").replace("~0", "~");
            let val = doc.seat.labels.get(&key).map_or("", String::as_str);
            let want = format!("{key}={val}");
            return (text == want)
                .then_some(())
                .ok_or_else(|| format!("(a) {ptr} shows {text:?}, want {want:?}"));
        }
        if is_debt_overflow_array(ptr) {
            return check_overflow_count_span(doc, ptr, text, value, (seen, mode));
        }
        if let Some(first_idx) = folded_optional_step_index(ptr) {
            return check_folded_optional_span(doc, ptr, first_idx, text, (seen, mode));
        }
        let target = value.pointer(ptr).unwrap_or(&Value::Null);
        if is_brief_field_value(ptr) || (is_debt_title(ptr) && mode == ShowMode::Compact) {
            return check_brief_value_span(ptr, text, target, mode);
        }
        if (is_unread_text(ptr) || is_compact_meta_ptr(ptr)) && mode == ShowMode::Compact {
            return check_truncated_text_span(ptr, text, target);
        }
        let want = shown(ptr, target, now);
        (text == want)
            .then_some(())
            .ok_or_else(|| format!("(a) {ptr} shows {text:?}, want {want:?}"))
    }

    fn folded_optional_step_index(ptr: &str) -> Option<usize> {
        let segs: Vec<&str> = ptr.split('/').collect();
        match segs.as_slice() {
            ["", "optionalSteps", idx] => idx.parse().ok(),
            _ => None,
        }
    }

    fn folded_optional_cases<'a>(doc: &'a ShowDoc, seen: &BTreeSet<&str>) -> BTreeSet<&'a str> {
        seen.iter()
            .filter_map(|ptr| {
                let first_idx = folded_optional_step_index(ptr)?;
                Some(doc.optional_steps.get(first_idx)?.case.as_str())
            })
            .collect()
    }

    fn check_folded_optional_span(
        doc: &ShowDoc,
        ptr: &str,
        first_idx: usize,
        text: &str,
        (seen, mode): (&BTreeSet<&str>, ShowMode),
    ) -> Result<(), String> {
        if mode != ShowMode::Compact {
            return Err(format!("(a) folded span {ptr} not allowed in Full mode"));
        }
        let claimed: usize = text
            .parse()
            .map_err(|e| format!("(a) {ptr} count {text:?} is not a number: {e}"))?;
        let case_id = doc
            .optional_steps
            .get(first_idx)
            .map(|s| s.case.as_str())
            .ok_or_else(|| format!("(a) {ptr} out of range"))?;
        let actual = doc
            .optional_steps
            .iter()
            .filter(|s| s.case == case_id)
            .count();
        if claimed <= 1 || claimed != actual {
            return Err(format!(
                "(a) {ptr} claims {claimed} optional steps for {case_id}, want {actual}"
            ));
        }
        let case_ptr = format!("/optionalSteps/{first_idx}/case");
        if !seen.contains(case_ptr.as_str()) {
            return Err(format!("(a) {ptr} missing case span {case_ptr}"));
        }
        Ok(())
    }

    fn check_overflow_count_span(
        doc: &ShowDoc,
        ptr: &str,
        text: &str,
        value: &Value,
        (seen, mode): (&BTreeSet<&str>, ShowMode),
    ) -> Result<(), String> {
        if mode != ShowMode::Compact {
            return Err(format!("(a) overflow span {ptr} not allowed in Full mode"));
        }
        let total = value
            .pointer(ptr)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let claimed: usize = text
            .parse()
            .map_err(|err| format!("(a) {ptr} overflow {text:?} is not a number: {err}"))?;
        if ptr.ends_with("/sections") {
            return (claimed > 0 && claimed <= total)
                .then_some(())
                .ok_or_else(|| format!("(a) {ptr} claimed {claimed} omitted of {total}"));
        }
        let shown_count = if ptr == "/optionalSteps" {
            shown_optional_step_indices(doc, seen).len()
        } else {
            count_shown_indices(ptr, total, seen)
        };
        let expected = total.saturating_sub(shown_count);
        (claimed == expected)
            .then_some(())
            .ok_or_else(|| format!("(a) {ptr} claims {claimed} omitted, want {expected}"))
    }

    fn shown_optional_step_indices(doc: &ShowDoc, seen: &BTreeSet<&str>) -> BTreeSet<usize> {
        let folded = folded_optional_cases(doc, seen);
        doc.optional_steps
            .iter()
            .enumerate()
            .filter(|(idx, step)| {
                let exact = format!("/optionalSteps/{idx}");
                let nested = format!("/optionalSteps/{idx}/");
                folded.contains(step.case.as_str())
                    || seen.contains(exact.as_str())
                    || seen.iter().any(|s| s.starts_with(&nested))
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    fn count_shown_indices(array_ptr: &str, total: usize, seen: &BTreeSet<&str>) -> usize {
        let prefix = format!("{array_ptr}/");
        (0..total)
            .filter(|idx| {
                let exact = format!("{prefix}{idx}");
                let nested = format!("{prefix}{idx}/");
                seen.contains(exact.as_str()) || seen.iter().any(|s| s.starts_with(&nested))
            })
            .count()
    }

    fn check_brief_value_span(
        ptr: &str,
        text: &str,
        target: &Value,
        mode: ShowMode,
    ) -> Result<(), String> {
        let raw = match target {
            Value::String(s) => s.clone(),
            Value::Null => String::from("-"),
            Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
                target.to_string()
            }
        };
        if mode == ShowMode::Full {
            if text != raw {
                return Err(format!("(a) {ptr} shows {text:?}, want {raw:?}"));
            }
            return Ok(());
        }
        let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if text == clean {
            return Ok(());
        }
        let ok = text.split_once("… (").is_some_and(|(head, tail)| {
            clean.starts_with(head) && tail.contains("chars, telar case ")
        });
        if !ok {
            return Err(format!(
                "(a) {ptr} shows {text:?}, not a valid preview of {clean:?}"
            ));
        }
        Ok(())
    }

    fn check_truncated_text_span(ptr: &str, text: &str, target: &Value) -> Result<(), String> {
        let raw = target.as_str().unwrap_or("");
        let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if text == clean {
            return Ok(());
        }
        let ok = text.split_once("… (").is_some_and(|(head, tail)| {
            clean.starts_with(head) && tail.contains("telar show --full")
        });
        if !ok {
            return Err(format!(
                "(a) {ptr} shows {text:?}, not a valid preview of {clean:?}"
            ));
        }
        Ok(())
    }

    fn check_show_leaves_b(
        doc: &ShowDoc,
        value: &Value,
        spans: &[&Span],
        overflow: &BTreeMap<String, usize>,
        mode: ShowMode,
    ) -> Result<(), String> {
        let seen: BTreeSet<&str> = spans.iter().filter_map(|s| s.source.as_deref()).collect();
        let folded_opt = folded_optional_cases(doc, &seen);
        let shown_opt = shown_optional_step_indices(doc, &seen);
        let is_empty_compact =
            doc.debts.is_empty() && doc.unread.is_empty() && mode == ShowMode::Compact;
        let mut all = Vec::new();
        collect_show_leaves(value, "", &mut all);
        for ptr in all {
            let is_sec = ptr.starts_with("/debts/") && ptr.contains("/sections/");
            if seen.contains(ptr.as_str())
                || json_only_in(&ptr, ShowDoc::JSON_ONLY)
                || is_sec
                || (is_empty_compact
                    && (ptr.starts_with("/seat/binding/") || ptr.starts_with("/seat/labels/")))
                || (mode == ShowMode::Compact
                    && (is_folded_optional_leaf(&ptr, doc, &folded_opt)
                        || is_counted_debt_overflow(&ptr, value, overflow, &shown_opt)))
            {
                continue;
            }
            return Err(format!("(b) {ptr} is in the JSON and not in the text"));
        }
        Ok(())
    }

    fn is_folded_optional_leaf(ptr: &str, doc: &ShowDoc, folded_opt: &BTreeSet<&str>) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        let ["", "optionalSteps", idx_str, ..] = segs.as_slice() else {
            return false;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            return false;
        };
        doc.optional_steps
            .get(idx)
            .is_some_and(|s| folded_opt.contains(s.case.as_str()))
    }

    fn is_counted_debt_overflow(
        ptr: &str,
        value: &Value,
        overflow: &BTreeMap<String, usize>,
        shown_opt: &BTreeSet<usize>,
    ) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        if let ["", "optionalSteps", idx_str, ..] = segs.as_slice() {
            return overflow.contains_key("/optionalSteps")
                && idx_str
                    .parse::<usize>()
                    .is_ok_and(|idx| !shown_opt.contains(&idx));
        }
        let (array_ptr, idx_str) = match segs.as_slice() {
            ["", "waiting", idx, ..] => (String::from("/waiting"), *idx),
            [
                "",
                "debts",
                d,
                kind @ ("fields" | "children" | "variants" | "answerFields"),
                idx,
                ..,
            ] => (format!("/debts/{d}/{kind}"), *idx),
            ["", "debts", d, "seatLabel", "values", idx] => {
                (format!("/debts/{d}/seatLabel/values"), *idx)
            }
            _ => return false,
        };
        let Some(&omitted) = overflow.get(&array_ptr) else {
            return false;
        };
        let total = value
            .pointer(&array_ptr)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let cutoff = total.saturating_sub(omitted);
        idx_str.parse::<usize>().is_ok_and(|idx| idx >= cutoff)
    }

    fn is_debt_overflow_array(ptr: &str) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        matches!(
            segs.as_slice(),
            ["", "optionalSteps" | "waiting"]
                | [
                    "",
                    "debts",
                    _,
                    "fields" | "sections" | "children" | "variants" | "answerFields",
                ]
                | ["", "debts", _, "seatLabel", "values"]
        )
    }

    fn is_compact_meta_ptr(ptr: &str) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        matches!(
            segs.as_slice(),
            ["", "seat", "role"]
                | ["", "seat", "binding", "field" | "value" | "protocol"]
                | ["", "debts", _, "shape" | "state"]
                | ["", "debts", _, "variants" | "answerFields", _]
                | ["", "debts", _, "seatLabel", "key"]
                | ["", "debts", _, "seatLabel", "values", _]
                | ["", "debts", _, "fields", _, "name"]
                | [
                    "",
                    "debts",
                    _,
                    "children",
                    _,
                    "protocol" | "state" | "waiting"
                ]
                | ["", "waiting", _, "title" | "missing"]
                | ["", "optionalSteps", _, "role" | "step" | "what"]
                | ["", "unread", _, "kind"]
        )
    }

    fn collect_show_leaves(value: &Value, at: &str, out: &mut Vec<String>) {
        if is_brief_field_value(at) {
            if !value.is_null() {
                out.push(at.to_owned());
            }
            return;
        }
        match value {
            Value::Array(items) => {
                for (idx, item) in items.iter().enumerate() {
                    collect_show_leaves(item, &format!("{at}/{idx}"), out);
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    let esc = key.replace('~', "~0").replace('/', "~1");
                    collect_show_leaves(item, &format!("{at}/{esc}"), out);
                }
            }
            Value::Null => {}
            Value::String(_) | Value::Number(_) | Value::Bool(_) => out.push(at.to_owned()),
        }
    }

    fn check_show_labels_c(spans: &[&Span]) -> Result<(), String> {
        for span in spans.iter().filter(|s| s.source.is_none()) {
            let text = span.text.trim();
            if !text.is_empty() && !ShowDoc::LABELS.contains(&text) {
                return Err(format!("(c) label {text:?} is not in ShowDoc vocabulary"));
            }
        }
        Ok(())
    }

    fn is_debt_title(ptr: &str) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        segs.len() == 4 && segs.get(1) == Some(&"debts") && segs.get(3) == Some(&"title")
    }

    fn is_brief_field_value(ptr: &str) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        segs.len() == 6
            && segs.get(1) == Some(&"debts")
            && segs.get(3) == Some(&"fields")
            && segs.get(5) == Some(&"value")
    }

    fn is_unread_text(ptr: &str) -> bool {
        let segs: Vec<&str> = ptr.split('/').collect();
        segs.len() == 4 && segs.get(1) == Some(&"unread") && segs.get(3) == Some(&"text")
    }

    #[test]
    fn show_doc_holds_both_ways_schema_and_truncation() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let sec = view(&parameterized_view_inputs(now), &ViewFilter::default()).unwrap();
        let mut sections = BTreeMap::new();
        sections.insert(CaseId::new("c-000002").unwrap(), vec![sec]);
        let schema = parse_exact_json(SHOW_V2_SCHEMA).unwrap();
        for mode in [ShowMode::Compact, ShowMode::Full] {
            let mut doc = show(&ShowInputs {
                instance: String::from("fixture"),
                world: &w,
                seat_id: &seat_id,
                sections: sections.clone(),
                stranded: BTreeMap::new(),
                now,
                mode,
            })
            .unwrap();
            let big = format!("{} ENDMARK", "x".repeat(30_000));
            doc.debts[0].fields.push(ShowBriefFieldDoc {
                name: String::from("doneWhen"),
                value: Value::String(big),
                escape_command: String::from("telar case c-000002 --data"),
            });
            let json_text = render::json(&doc).unwrap();
            let errors = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
            assert!(errors.is_empty(), "{json_text}: {errors:?}");
            let lines = render::show(&doc, &lay, mode);
            verify_show_both_ways(&doc, &lines, &lay, mode).unwrap();
            let text = render::plain(&lines);
            if mode == ShowMode::Compact {
                assert!(text.len() <= 8192, "compact show {} bytes", text.len());
                assert!(!text.contains("ENDMARK"), "{text}");
                assert!(text.contains("telar case c-000002 --data"), "{text}");
            } else {
                assert!(text.contains("ENDMARK"), "{text}");
            }
        }
    }

    #[test]
    fn show_doc_empty_state_and_optional_steps_hold_both_ways() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut empty_doc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        empty_doc.debts.clear();
        empty_doc.unread.clear();
        empty_doc.optional_steps.clear();
        let mut empty_lines = render::show(&empty_doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&empty_doc, &empty_lines, &lay, ShowMode::Compact).unwrap();
        let empty_text = render::plain(&empty_lines);
        assert!(empty_text.len() <= 1024, "{empty_text}");
        assert!(
            empty_text.contains("nothing waits on reader s-000002 in fixture"),
            "{empty_text}"
        );
        empty_lines[0].retain(|s| s.source.as_deref() != Some("/instance"));
        let err =
            verify_show_both_ways(&empty_doc, &empty_lines, &lay, ShowMode::Compact).unwrap_err();
        assert!(err.starts_with("(b) /instance"), "{err}");

        empty_doc.optional_steps.push(ShowOptionalStepDoc {
            role: String::from("reader"),
            case: String::from("c-000002"),
            protocol: String::from("reading"),
            state: String::from("asked"),
            step: String::from("withdraw"),
            to: None,
            what: String::from("withdraw reading case"),
            command: String::from("telar withdraw c-000002"),
        });
        let opt_lines = render::show(&empty_doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&empty_doc, &opt_lines, &lay, ShowMode::Compact).unwrap();
    }

    fn declared_display_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "display-demo",
            "schemas": {
                "work-data": {
                    "kind": "struct",
                    "fields": {
                        "summary": { "schema": { "kind": "string" } },
                        "project": { "schema": { "kind": "string" } },
                        "extra": { "schema": { "kind": "string" }, "optional": true }
                    }
                },
                "done": {
                    "kind": "struct",
                    "fields": { "note": { "schema": { "kind": "string" } } }
                }
            },
            "roles": {
                "lead": { "view": "all", "brief": { "work": { "fields": ["project", "summary"] } } }
            },
            "classes": {}, "checks": {}, "actions": {}, "messages": {},
            "roster": { "seating": {}, "caps": {}, "grants": {} },
            "root": "work",
            "protocols": {
                "work": {
                    "data": "work-data",
                    "display": { "title": "Ship {{project}} ({{summary}})", "fields": ["project", "summary"] },
                    "states": ["open", "closed"], "start": "open", "final": ["closed"],
                    "children": [],
                    "steps": [{
                        "name": "finish", "from": "open", "to": "closed",
                        "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "done" }],
                        "then": []
                    }]
                }
            }
        })
    }

    fn declared_display_world() -> (ReplayedWorld, TimestampMs) {
        let dir = telar_scratch::scratch("declared-display").unwrap();
        let spec_path = dir.join("spec.json");
        let scen_path = dir.join("scen.scenario.json");
        let raw_scen = json!({
            "format": "telar.scenario/1",
            "id": "display/case",
            "title": "Declared display case",
            "spec": "spec.json",
            "steps": [{
                "input": {
                    "kind": "open",
                    "protocol": "work",
                    "data": { "summary": "go", "project": "alpha", "extra": "z" },
                    "as": "w"
                }
            }]
        });
        fs::write(&spec_path, declared_display_spec().to_string()).unwrap();
        fs::write(&scen_path, raw_scen.to_string()).unwrap();
        write_trail(&scen_path, &dir.join("trail.sqlite"), &[]).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(db).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let last = world.entries().last().unwrap().at().as_i64();
        (world, TimestampMs::new(last.saturating_add(90_000)))
    }

    #[test]
    fn case_doc_declared_display_title_fields_and_sections_hold_both_ways() {
        let (w, now) = declared_display_world();
        let sec = view(&parameterized_view_inputs(now), &ViewFilter::default()).unwrap();
        let mut inp = inputs(&w, "c-000001", now);
        inp.sections = vec![sec];
        let doc = case_with_data(&inp, DataMode::WithData);
        assert_eq!(doc.title, "Ship alpha (go)");
        assert_eq!(doc.title_source, "declared");
        assert_eq!(doc.fields, vec!["project", "summary", "extra"]);
        assert_eq!(doc.sections.len(), 1);
        let schema = parse_exact_json(SCHEMA).unwrap();
        let json_text = render::json(&doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
        assert!(errs.is_empty(), "{json_text}: {errs:?}");
        let mut rendered = lines(&doc, now);
        both_ways(&doc, &rendered, now).unwrap();
        let plain = render::plain(&rendered);
        assert!(plain.contains("Ship alpha (go)"), "{plain}");
        assert!(plain.contains("decisions"), "{plain}");
        for line in &mut rendered {
            line.retain(|s| s.source.as_deref() != Some("/sections/0/rows/0/id"));
        }
        let err = both_ways(&doc, &rendered, now).unwrap_err();
        assert!(err.starts_with("(b) /rows/0/id"), "{err}");
    }

    fn big_view_section(now: TimestampMs, rows_count: usize) -> ViewDoc {
        let mut meta = sample_view_meta();
        meta.limit = rows_count;
        let rows: Vec<_> = (0..rows_count)
            .map(|i| {
                json!({
                    "id": format!("f-{i:06}"),
                    "title": format!("Decision row {i} with enough text to exceed the compact budget"),
                    "at": "2026-12-06T10:00:00Z",
                    "cost": 1.25,
                    "raw": { "n": i },
                    "supersedes": null
                })
                .as_object()
                .unwrap()
                .clone()
            })
            .collect();
        let inputs = ViewInputs {
            meta,
            args: BTreeMap::new(),
            instances: vec![InstanceViewRows {
                instance: String::from("acme"),
                rows,
            }],
            multi_instance: false,
            skipped: Vec::new(),
            now,
        };
        view(&inputs, &ViewFilter::default()).unwrap()
    }

    #[test]
    fn show_compact_preserves_answer_and_guide_and_marks_overflow_over_8kb() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut doc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        doc.debts[0].guide_bytes = 512;
        doc.debts[0].sections = vec![big_view_section(now, 80), big_view_section(now, 80)];
        let lines = render::show(&doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&doc, &lines, &lay, ShowMode::Compact).unwrap();
        let text = render::plain(&lines);
        assert!(text.len() <= 8192, "compact show {} bytes", text.len());
        assert!(text.contains("owe"), "{text}");
        assert!(text.contains(&doc.debts[0].command), "{text}");
        assert!(text.contains(&doc.debts[0].dry_run_command), "{text}");
        assert!(text.contains("512 bytes · telar show --full"), "{text}");
        assert!(
            text.contains("omitted:")
                && text.contains("sections")
                && text.contains("telar show --json"),
            "{text}"
        );
    }

    #[test]
    fn show_compact_caps_long_state_name_below_8kb() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let long_state = "s".repeat(9_000);
        for mode in [ShowMode::Compact, ShowMode::Full] {
            let mut doc = show(&ShowInputs {
                instance: String::from("fixture"),
                world: &w,
                seat_id: &seat_id,
                sections: BTreeMap::new(),
                stranded: BTreeMap::new(),
                now,
                mode,
            })
            .unwrap();
            doc.debts[0].state = long_state.clone();
            let lines = render::show(&doc, &lay, mode);
            verify_show_both_ways(&doc, &lines, &lay, mode).unwrap();
            let text = render::plain(&lines);
            if mode == ShowMode::Compact {
                assert!(text.len() <= 8192, "compact show {} bytes", text.len());
                assert!(text.contains("9000 chars, telar show --full"), "{text}");
                assert!(text.contains(&doc.debts[0].command), "{text}");
            } else {
                assert!(text.contains(&long_state), "full mode must keep state");
            }
        }
    }

    #[test]
    fn show_compact_120_brief_fields_marks_exact_overflow() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut doc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        doc.debts[0].guide_bytes = 256;
        doc.debts[0].fields = (0..120)
            .map(|i| ShowBriefFieldDoc {
                name: format!("field_{i:03}"),
                value: Value::String(format!("value-{i:03}-{}", "v".repeat(60))),
                escape_command: String::from("telar case c-000002 --data"),
            })
            .collect();
        let mut lines = render::show(&doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&doc, &lines, &lay, ShowMode::Compact).unwrap();
        let text = render::plain(&lines);
        assert!(text.len() <= 8192, "compact show {} bytes", text.len());
        assert!(text.contains(&doc.debts[0].command), "{text}");
        assert!(text.contains(&doc.debts[0].dry_run_command), "{text}");
        assert!(text.contains("256 bytes · telar show --full"), "{text}");
        assert!(
            text.contains("omitted:")
                && text.contains("fields")
                && text.contains("telar show --json"),
            "{text}"
        );
        lines.retain(|line| {
            !line
                .iter()
                .any(|s| s.source.as_deref() == Some("/debts/0/fields"))
        });
        let err = verify_show_both_ways(&doc, &lines, &lay, ShowMode::Compact).unwrap_err();
        assert!(err.starts_with("(b) /debts/0/fields/"), "{err}");
    }

    fn unicode_meta_spec() -> Value {
        let prefix = "😀".repeat(80);
        let mut variants = serde_json::Map::new();
        let mut steps = Vec::new();
        for i in 0..24 {
            let vname = format!("{prefix}v{i:02}");
            let mut fields = serde_json::Map::new();
            fields.insert(
                format!("{prefix}{i:02}"),
                json!({ "schema": { "kind": "string" } }),
            );
            variants.insert(vname.clone(), json!({ "kind": "struct", "fields": fields }));
            steps.push(json!({
                "name": format!("finish-{i:02}"), "from": "open", "to": "closed",
                "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "big-union", "variants": [vname] }],
                "then": []
            }));
        }
        json!({
            "format": "telar.spec/1", "name": "unicode-meta",
            "schemas": {
                "work-data": { "kind": "struct", "fields": {} },
                "big-union": { "kind": "union", "tag": "_tag", "variants": variants }
            },
            "roles": { "lead": { "view": "all" } },
            "classes": {}, "checks": {}, "actions": {}, "messages": {},
            "roster": { "seating": {}, "caps": {}, "grants": {} }, "root": "work",
            "protocols": { "work": {
                "data": "work-data", "states": ["open", "closed"], "start": "open", "final": ["closed"],
                "children": [], "steps": steps
            }}
        })
    }

    fn unicode_meta_world() -> (ReplayedWorld, TimestampMs) {
        let dir = telar_scratch::scratch("unicode-meta").unwrap();
        let spec_path = dir.join("spec.json");
        let scen_path = dir.join("scen.scenario.json");
        let raw_scen = json!({
            "format": "telar.scenario/1", "id": "unicode/meta", "title": "24 unicode variants and fields",
            "spec": "spec.json",
            "steps": [
                { "input": { "kind": "open", "protocol": "work", "data": {}, "as": "w" } },
                { "input": { "kind": "bind-seat", "binding": "case", "case": "$w", "role": "lead", "as": "l" } }
            ]
        });
        fs::write(&spec_path, unicode_meta_spec().to_string()).unwrap();
        fs::write(&scen_path, raw_scen.to_string()).unwrap();
        write_trail(&scen_path, &dir.join("trail.sqlite"), &[]).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(db).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let last = world.entries().last().unwrap().at().as_i64();
        (world, TimestampMs::new(last.saturating_add(90_000)))
    }

    #[test]
    fn show_compact_budgets_24_unicode_variants_and_answer_fields_on_admitted_spec() {
        let (w, now) = unicode_meta_world();
        let seat_id = SeatId::new("s-000001").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        for mode in [ShowMode::Compact, ShowMode::Full] {
            let doc = show(&ShowInputs {
                instance: String::from("unicode-meta"),
                world: &w,
                seat_id: &seat_id,
                sections: BTreeMap::new(),
                stranded: BTreeMap::new(),
                now,
                mode,
            })
            .unwrap();
            assert_eq!(doc.debts[0].variants.as_ref().unwrap().len(), 24);
            assert_eq!(doc.debts[0].answer_fields.len(), 24);
            let lines = render::show(&doc, &lay, mode);
            verify_show_both_ways(&doc, &lines, &lay, mode).unwrap();
            let text = render::plain(&lines);
            if mode == ShowMode::Compact {
                assert!(text.len() <= 8192, "compact show {} bytes", text.len());
                assert!(text.contains(&doc.debts[0].command), "{text}");
                assert!(text.contains(&doc.debts[0].dry_run_command), "{text}");
                assert!(text.contains("telar show --json"), "{text}");
            }
        }
    }

    #[test]
    fn show_compact_optional_steps_overflow_counts_hidden_steps() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut doc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        doc.optional_steps = (0..15)
            .map(|i| ShowOptionalStepDoc {
                role: String::from("reader"),
                case: format!("c-{i:06}"),
                protocol: String::from("reading"),
                state: String::from("asked"),
                step: String::from("withdraw"),
                to: None,
                what: String::from("withdraw reading case"),
                command: format!("telar withdraw c-{i:06}"),
            })
            .collect();
        let mut lines = render::show(&doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&doc, &lines, &lay, ShowMode::Compact).unwrap();
        let text = render::plain(&lines);
        assert!(
            text.contains("… 5 more optional steps: telar show --full"),
            "{text}"
        );
        lines.retain(|line| {
            !line
                .iter()
                .any(|s| s.source.as_deref() == Some("/optionalSteps"))
        });
        let err = verify_show_both_ways(&doc, &lines, &lay, ShowMode::Compact).unwrap_err();
        assert!(err.starts_with("(b) /optionalSteps/10/"), "{err}");
    }

    fn both_ways_status(doc: &StatusDoc, lines: &[Line], now: TimestampMs) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let spans: Vec<&Span> = lines.iter().flatten().collect();
        sources_render_their_values(&value, &spans, now)?;
        let mut all = Vec::new();
        leaves(&value, "", &mut all);
        for pointer in all {
            let is_args = pointer.contains("/unobservable/") && pointer.contains("/args/")
                || pointer.contains("/checkErrors/") && pointer.contains("/args/");
            let seen = spans
                .iter()
                .any(|span| span.source.as_deref() == Some(pointer.as_str()));
            if !seen && !is_args && !json_only_in(&pointer, StatusDoc::JSON_ONLY) {
                return Err(format!("(b) {pointer} is in the JSON and not in the text"));
            }
        }
        labels_are_in_the_vocabulary(&spans, StatusDoc::LABELS)
    }

    fn sample_case(
        (case, protocol, state, title): (&str, &str, &str, &str),
        since_ms: TimestampMs,
        kind: StatusCaseKind,
    ) -> StatusCaseInput {
        StatusCaseInput {
            case: case.to_owned(),
            instance: String::from("telar"),
            protocol: protocol.to_owned(),
            state: state.to_owned(),
            title: title.to_owned(),
            since_ms,
            running_turn_started_at: None,
            kind,
        }
    }

    fn sample_status_cases(now: TimestampMs) -> Vec<StatusCaseInput> {
        let ago = |ms: i64| TimestampMs::new(now.as_i64().saturating_sub(ms));
        vec![
            sample_case(
                ("c-000001", "brief", "open", "Approve release"),
                ago(120_000),
                StatusCaseKind::YourTurn {
                    roles: vec![String::from("user")],
                    question: String::from("Approve release for production?"),
                    link: Some(String::from("https://chat.example/t/release")),
                    link_label: Some(String::from("Release thread")),
                },
            ),
            sample_case(
                ("c-000002", "outcome", "building", "Ship P4"),
                ago(300_000),
                StatusCaseKind::Stuck {
                    role: Some(String::from("builder")),
                    reason: String::from("ended idle without acting"),
                    last_reply: Some(String::from("waiting on check")),
                },
            ),
            sample_case(
                ("c-000003", "outcome", "building", "Build feature"),
                ago(60_000),
                StatusCaseKind::Running {
                    roles: vec![String::from("builder")],
                },
            ),
            sample_case(
                ("c-000004", "outcome", "shaped", "Queued slice"),
                ago(180_000),
                StatusCaseKind::Waiting {
                    missing: String::from("waiting for slot build (2/2)"),
                },
            ),
            sample_case(
                ("c-000005", "chat", "open", "Idle room"),
                ago(240_000),
                StatusCaseKind::Idle,
            ),
        ]
    }

    fn sample_status_checks() -> Vec<StatusCheckDoc> {
        vec![
            StatusCheckDoc {
                name: String::from("trail"),
                ok: true,
                detail: None,
            },
            StatusCheckDoc {
                name: String::from("stuck"),
                ok: false,
                detail: Some(String::from("1 stuck")),
            },
        ]
    }

    fn sample_runner_errors(now: TimestampMs) -> Vec<StatusRunnerErrorDoc> {
        vec![StatusRunnerErrorDoc {
            role: String::from("worker"),
            operation: String::from("poll"),
            code: String::from("RUNNER_ERROR"),
            message: String::from("runner unreachable"),
            consecutive_failures: 3,
            since_ms: now.as_i64().saturating_sub(120_000),
            next_retry_at_ms: now.as_i64().saturating_add(20_000),
        }]
    }

    fn sample_disk_usage() -> DiskUsageInput {
        DiskUsageInput {
            total_bytes: 13_002_342,
            share_bytes: 2_202_009,
            state_bytes: 10_800_333,
            budget_bytes: 53_687_091_200,
            over_budget: false,
        }
    }

    fn sample_pinned() -> Vec<StatusPinnedDoc> {
        vec![StatusPinnedDoc {
            case: String::from("c-000005"),
            protocol: String::from("outcome"),
            state: String::from("open"),
            version: "a".repeat(64),
            why: String::from("not moved yet"),
        }]
    }

    fn sample_status_instance(now: TimestampMs) -> StatusInstanceInput {
        StatusInstanceInput {
            name: String::from("telar"),
            host: String::from("ok"),
            telar_version: Some(String::from("5.0.0")),
            cli_version: Some(String::from("6.0.0")),
            install_name: Some(String::from("guild")),
            install_version: Some(String::from("v0.36.0")),
            imports: vec![String::from("aitoroses/telar-guild@v0.36.0")],
            last_pass_at: Some(now.as_i64().saturating_sub(30_000)),
            hint: Some(String::from("Start host")),
            error: Some(StatusErrorDoc {
                code: String::from("HOST_WARN"),
                message: String::from("transient glitch"),
            }),
            unobservable: vec![StatusUnobservableDoc {
                check: String::from("github.merged"),
                args: json!({"repo": "api"}),
                why: String::from("no pull request"),
                since: now.as_i64().saturating_sub(60_000),
            }],
            check_errors: vec![StatusCheckErrorDoc {
                check: String::from("ci.green"),
                args: json!({"head": "abc"}),
                code: String::from("CHECK_ERROR"),
                message: String::from("timeout"),
                fix: String::from("retry"),
            }],
            seat_key_errors: vec![StatusSeatKeyErrorDoc {
                role: String::from("lead"),
                case: String::from("c-000001"),
                code: String::from("SEAT_KEY_UNRESOLVED"),
                message: String::from("missing field"),
                fix: String::from("set field"),
            }],
            runner_errors: sample_runner_errors(now),
            pinned: sample_pinned(),
            rotated_seats: vec![StatusRotatedDoc {
                role: String::from("builder"),
                case: Some(String::from("c-000002")),
                rotations: 3,
            }],
            held_seats: sample_held(),
            checks: Some(sample_status_checks()),
            disk: Some(sample_disk_usage()),
            inbox: Vec::new(),
            cases: sample_status_cases(now),
        }
    }

    fn sample_held() -> Vec<StatusHeldDoc> {
        vec![StatusHeldDoc {
            role: String::from("reviewer"),
            case: Some(String::from("c-000003")),
            surface: String::from("telar.std/surface/terminal/1"),
        }]
    }

    fn sample_status_inputs(now: TimestampMs) -> StatusInputs {
        StatusInputs {
            multi_instance: true,
            instances: vec![sample_status_instance(now)],
            since: Some(StatusSinceInput {
                raw: String::from("1d"),
                cutoff: TimestampMs::new(now.as_i64().saturating_sub(86_400_000)),
                opened: 4,
                closed: 2,
                cancelled: 1,
            }),
            now,
        }
    }

    fn assert_your_turn_rendering(
        doc: &StatusDoc,
        rendered: &[Line],
        text: &str,
        now: TimestampMs,
    ) {
        assert!(
            text.lines().any(|l| {
                l == "  Approve release for production?  https://chat.example/t/release"
            }),
            "your turn line mismatch:\n{text}"
        );
        let your_turn_line = text
            .lines()
            .skip_while(|l| *l != "your turn")
            .nth(1)
            .unwrap();
        for forbidden in ["c-000001", "s-0", "f-0", "open", "user", "2m", "brief"] {
            assert!(
                !your_turn_line.contains(forbidden),
                "unexpected {forbidden:?} in {your_turn_line:?}"
            );
        }
        for ptr in ["/yourTurn/0/question", "/yourTurn/0/link"] {
            let mut mutated = rendered.to_vec();
            for line in &mut mutated {
                line.retain(|s| s.source.as_deref() != Some(ptr));
            }
            assert!(
                both_ways_status(doc, &mutated, now)
                    .unwrap_err()
                    .starts_with(&format!("(b) {ptr}"))
            );
        }
        let tty_lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::On,
            now,
        };
        let tty_lines = render::status(doc, &tty_lay);
        let link_span = tty_lines
            .iter()
            .flatten()
            .find(|s| s.link.as_deref() == Some("https://chat.example/t/release"))
            .unwrap();
        assert_eq!(link_span.text, "Release thread");
    }

    #[test]
    fn status_doc_v2_holds_both_ways_and_schema() {
        let now = TimestampMs::new(1_796_800_000_000);
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let doc = status(&sample_status_inputs(now));
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let json_text = render::json(&doc).unwrap();
        let errors = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
        assert!(errors.is_empty(), "{json_text}: {errors:?}");
        let rendered = render::status(&doc, &lay);
        both_ways_status(&doc, &rendered, now).unwrap();
        let text = render::plain(&rendered);
        for heading in ["your turn", "stuck", "running", "waiting", "idle"] {
            assert!(
                text.lines().any(|l| l == heading),
                "missing heading {heading} in:\n{text}"
            );
        }
        assert!(
            text.contains("Idle room  idle · last step 4m ago"),
            "{text}"
        );
        assert!(text.contains("waiting for slot build (2/2)"), "{text}");
        assert!(
            text.contains("  disk  12.4 MiB / 50.0 GiB (share 2.1 MiB, state 10.3 MiB)"),
            "{text}"
        );
        assert!(!text.contains("[over budget]"), "{text}");
        assert!(text.contains("next: telar case <id>"), "{text}");
        assert_your_turn_rendering(&doc, &rendered, &text, now);
        assert_empty_status_doc(&lay, now);
    }

    fn assert_empty_status_doc(lay: &Layout, now: TimestampMs) {
        let empty = status(&StatusInputs {
            multi_instance: false,
            instances: Vec::new(),
            since: None,
            now,
        });
        let empty_lines = render::status(&empty, lay);
        both_ways_status(&empty, &empty_lines, now).unwrap();
        let empty_text = render::plain(&empty_lines);
        assert!(
            !empty_text.contains("your turn"),
            "empty your turn should be omitted:\n{empty_text}"
        );
        for heading in ["stuck", "running", "waiting"] {
            assert!(
                empty_text
                    .lines()
                    .any(|l| l.starts_with(heading) && l.ends_with("nothing")),
                "empty group {heading} missing in:\n{empty_text}"
            );
        }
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
        over_inputs.instances[0].disk = Some(DiskUsageInput {
            total_bytes: 60_000_000_000,
            share_bytes: 10_000_000_000,
            state_bytes: 50_000_000_000,
            budget_bytes: 53_687_091_200,
            over_budget: true,
        });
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
    fn status_doc_v2_inbox_holds_both_ways_and_schema() {
        let now = TimestampMs::new(1_796_800_000_000);
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut inputs = sample_status_inputs(now);
        inputs.instances[0].inbox = vec![StatusInboxItemDoc {
            id: String::from("f-000012"),
            seat: String::from("s-000001"),
            role: String::from("builder"),
            cases: vec![String::from("c-000001"), String::from("c-000002")],
            question: String::from("Which target branch?"),
            asked_at_ms: now.as_i64().saturating_sub(5_000),
        }];
        let doc = status(&inputs);
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let json_out = render::json(&doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_out).unwrap());
        assert!(errs.is_empty(), "{json_out}: {errs:?}");
        let lines = render::status(&doc, &lay);
        both_ways_status(&doc, &lines, now).unwrap();
        let text = render::plain(&lines);
        assert!(
            text.contains("inbox  builder c-000001, c-000002: Which target branch?"),
            "{text}"
        );
    }

    #[test]
    fn case_doc_stuck_holds_both_ways_and_schema() {
        let (w, now) = world("base");
        let mut inp = inputs(&w, "c-000001", now);
        inp.status = Some(CaseStatusDoc {
            kind: String::from("stuck"),
            roles: Vec::new(),
            missing: None,
            role: Some(String::from("builder")),
            seat: Some(String::from("s-000001")),
            thread: Some(String::from("thread-1")),
            reason: Some(String::from("ended idle without acting")),
            last_reply: Some(String::from("holding for CI")),
        });
        let cdoc = case(&inp);
        let cschema = parse_exact_json(SCHEMA).unwrap();
        let cjson = render::json(&cdoc).unwrap();
        let cerrs = validate_json_schema(&cschema, &[], &parse_exact_json(&cjson).unwrap());
        assert!(cerrs.is_empty(), "{cjson}: {cerrs:?}");
        let clines = lines(&cdoc, now);
        both_ways(&cdoc, &clines, now).unwrap();
        let ctext = render::plain(&clines);
        assert!(
            ctext.contains(
                "stuck on builder (s-000001, thread thread-1): ended idle without acting",
            ),
            "{ctext}"
        );
        assert!(ctext.contains("last reply: holding for CI"), "{ctext}");
        assert!(!ctext.contains("nobody owes"), "{ctext}");
    }

    #[test]
    fn case_doc_idle_holds_both_ways_and_schema() {
        let (w, now) = world("base");
        let mut inp = inputs(&w, "c-000001", now);
        inp.waiting.clear();
        inp.unread_messages.clear();
        inp.status = Some(CaseStatusDoc {
            kind: String::from("idle"),
            roles: Vec::new(),
            missing: None,
            role: None,
            seat: None,
            thread: None,
            reason: None,
            last_reply: None,
        });
        let cdoc = case(&inp);
        let cschema = parse_exact_json(SCHEMA).unwrap();
        let cjson = render::json(&cdoc).unwrap();
        let cerrs = validate_json_schema(&cschema, &[], &parse_exact_json(&cjson).unwrap());
        assert!(cerrs.is_empty(), "{cjson}: {cerrs:?}");
        let clines = lines(&cdoc, now);
        both_ways(&cdoc, &clines, now).unwrap();
        let ctext = render::plain(&clines);
        assert!(ctext.contains("waiting on   idle · last step "), "{ctext}");
        assert!(ctext.contains(" ago\n"), "{ctext}");
    }

    #[test]
    fn show_doc_waiting_holds_both_ways_and_preserves_digest() {
        let (w, now) = world("base");
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let seat_id = SeatId::new("s-000002").unwrap();
        let mut sdoc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        let before_digest = sdoc.digest.clone();
        sdoc.waiting = (0..12)
            .map(|i| ShowWaitingDoc {
                case: format!("c-{i:06}"),
                protocol: String::from("outcome"),
                state: String::from("building"),
                title: format!("Item {i}"),
                missing: String::from("waiting on c-000099 (open)"),
                stuck: false,
            })
            .collect();
        assert_eq!(sdoc.digest, before_digest);
        let sschema = parse_exact_json(SHOW_V2_SCHEMA).unwrap();
        let sjson = render::json(&sdoc).unwrap();
        let serrs = validate_json_schema(&sschema, &[], &parse_exact_json(&sjson).unwrap());
        assert!(serrs.is_empty(), "{sjson}: {serrs:?}");
        let slines = render::show(&sdoc, &lay, ShowMode::Compact);
        verify_show_both_ways(&sdoc, &slines, &lay, ShowMode::Compact).unwrap();
        let stext = render::plain(&slines);
        assert!(
            stext.contains("waiting (do nothing; you will be woken)"),
            "{stext}"
        );
        assert!(
            stext.contains("… 2 more waiting cases: telar show --full"),
            "{stext}"
        );
    }

    #[test]
    fn scoped_missing_need_omits_out_of_view_cases_and_stranded_case_holds_both_ways() {
        let (w, now) = world("base");
        let c1 = CaseId::new("c-000001").unwrap();
        let c2 = CaseId::new("c-000002").unwrap();
        let c3 = CaseId::new("c-000003").unwrap();
        let vis = BTreeSet::from([c1, c2.clone()]);

        let children = MissingNeed::Children {
            protocol: Some(ProtocolName::new("reading").unwrap()),
            open: vec![c2, c3.clone()],
        };
        let scoped_children = format_missing_need_scoped(&children, Some(&w), Some(&vis));
        assert!(scoped_children.contains("c-000002"), "{scoped_children}");
        assert!(!scoped_children.contains("c-000003"), "{scoped_children}");
        assert!(scoped_children.contains("+1 other"), "{scoped_children}");

        let wait = MissingNeed::CaseWait {
            targets: vec![WaitTarget::Case {
                case_id: c3.clone(),
            }],
            reason: None,
        };
        let scoped_wait = format_missing_need_scoped(&wait, Some(&w), Some(&vis));
        assert_eq!(scoped_wait, "waiting on 1 case");

        let ended = MissingNeed::CasesEnded {
            field: FieldName::new("after").unwrap(),
            pending: vec![c3],
        };
        let scoped_ended = format_missing_need_scoped(&ended, Some(&w), Some(&vis));
        assert_eq!(scoped_ended, "waiting on 1 case");

        let mut inp = inputs(&w, "c-000001", now);
        inp.status = Some(CaseStatusDoc {
            kind: String::from("stuck"),
            roles: Vec::new(),
            missing: None,
            role: None,
            seat: None,
            thread: None,
            reason: Some(String::from("waits on github.merged: no pull request")),
            last_reply: None,
        });
        let cdoc = case(&inp);
        let clines = lines(&cdoc, now);
        both_ways(&cdoc, &clines, now).unwrap();
        let ctext = render::plain(&clines);
        assert!(
            ctext.contains("stuck: waits on github.merged: no pull request"),
            "{ctext}"
        );
    }

    fn waiting_row(case: &str, title: &str, missing: &str) -> ShowWaitingDoc {
        ShowWaitingDoc {
            case: case.to_owned(),
            protocol: String::from("work"),
            state: String::from("waiting"),
            title: title.to_owned(),
            missing: missing.to_owned(),
            stuck: false,
        }
    }

    #[test]
    fn show_doc_stranded_waiting_case_renders_under_stuck_and_holds_both_ways() {
        let (w, now) = world("base");
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let seat_id = SeatId::new("s-000002").unwrap();
        let mut sdoc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        sdoc.debts.clear();
        sdoc.unread.clear();
        let mut stranded_row = waiting_row(
            "c-000001",
            "Stranded",
            "gate broken (github.merged): no pull request",
        );
        stranded_row.stuck = true;
        sdoc.waiting = vec![
            stranded_row,
            waiting_row("c-000002", "Waiting", "waiting on check ci.green"),
        ];
        let schema = parse_exact_json(SHOW_V2_SCHEMA).unwrap();
        let json_text = render::json(&sdoc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
        assert!(errs.is_empty(), "{json_text}: {errs:?}");
        for mode in [ShowMode::Compact, ShowMode::Full] {
            let lines = render::show(&sdoc, &lay, mode);
            verify_show_both_ways(&sdoc, &lines, &lay, mode).unwrap();
            let text = render::plain(&lines);
            assert!(
                text.contains(
                    "stuck\n  c-000001  Stranded  [gate broken] gate broken (github.merged): no pull request"
                ),
                "{text}"
            );
            assert!(text.contains("waiting (do nothing; you will be woken)\n  c-000002  Waiting  waiting on check ci.green"), "{text}");
        }
    }

    fn sample_links() -> Vec<Link> {
        vec![
            Link {
                check: String::from("github.pull"),
                kind: String::from("pr"),
                id: Some(String::from("#491")),
                url: Some(String::from("https://github.com/aitoroses/telar/pull/491")),
                result: Some(String::from("ok")),
                advisory: false,
            },
            Link {
                check: String::from("ci.run"),
                kind: String::from("run"),
                id: None,
                url: Some(String::from("https://example.com/runs/7")),
                result: None,
                advisory: false,
            },
            Link {
                check: String::from("local"),
                kind: String::from("note"),
                id: Some(String::from("n-1")),
                url: Some(String::from("file:///tmp/not-http")),
                result: None,
                advisory: false,
            },
        ]
    }

    #[test]
    fn osc8_links_toggle_wraps_compact_labels_on_tty_and_prints_raw_urls_on_pipes() {
        let (w, now) = world("checked");
        let mut doc = case(&inputs(&w, "c-000001", now));
        doc.links = sample_links();
        let off_lay = Layout {
            width: Some(120),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let off_lines = render::case(&doc, &off_lay).unwrap();
        both_ways(&doc, &off_lines, now).unwrap();
        assert!(off_lines.iter().flatten().all(|s| s.link.is_none()));
        let off_plain = render::plain(&off_lines);
        assert!(off_plain.contains("https://github.com/aitoroses/telar/pull/491"));
        let on_lay = Layout {
            links: Toggle::On,
            ..off_lay
        };
        let on_lines = render::case(&doc, &on_lay).unwrap();
        let linked: Vec<(&str, &str)> = on_lines
            .iter()
            .flatten()
            .filter_map(|s| Some((s.text.as_str(), s.link.as_deref()?)))
            .collect();
        assert_eq!(
            linked,
            vec![
                ("#491", "https://github.com/aitoroses/telar/pull/491"),
                ("https://example.com/runs/7", "https://example.com/runs/7"),
            ]
        );
        assert!(
            on_lines
                .iter()
                .flatten()
                .filter(|s| s.source.as_deref() == Some("/case"))
                .all(|s| s.link.is_none())
        );
    }

    #[test]
    fn view_link_column_wraps_http_urls_only_when_links_on() {
        let (_, now) = world("checked");
        let off_lay = Layout {
            width: Some(120),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let on_lay = Layout {
            links: Toggle::On,
            ..off_lay
        };
        let row = |id: &str, url: &str| json!({"id": id, "url": url}).as_object().unwrap().clone();
        let vdoc = ViewDoc {
            format: ViewDoc::FORMAT,
            view: String::from("prs"),
            args: BTreeMap::new(),
            positional_args: Vec::new(),
            limit: 50,
            count: 2,
            total: 2,
            columns: BTreeMap::from([
                (String::from("id"), ColumnRole::Scalar(ScalarColumnRole::Id)),
                (
                    String::from("url"),
                    ColumnRole::Scalar(ScalarColumnRole::Link),
                ),
            ]),
            show: vec![String::from("id"), String::from("url")],
            rows: vec![
                row("1", "https://github.com/aitoroses/telar/pull/491"),
                row("2", "not-a-url"),
            ],
            empty: None,
            next: Vec::new(),
            skipped: Vec::new(),
        };
        let v_off = render::view(&vdoc, &off_lay);
        verify_view_both_ways(&vdoc, &v_off, &off_lay).unwrap();
        assert!(v_off.iter().flatten().all(|s| s.link.is_none()));
        let v_on = render::view(&vdoc, &on_lay);
        verify_view_both_ways(&vdoc, &v_on, &on_lay).unwrap();
        let v_linked: Vec<&str> = v_on
            .iter()
            .flatten()
            .filter_map(|s| s.link.as_deref())
            .collect();
        assert_eq!(
            v_linked,
            vec!["https://github.com/aitoroses/telar/pull/491"]
        );
    }

    fn assert_lower_bound_cases(w: &ReplayedWorld, now: TimestampMs, cost: CostDoc) {
        let mut list = cases_doc_for(
            w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                ..CasesFilter::default()
            },
        );
        list.rows[0].cost = cost;
        let fields = vec![String::from("case"), String::from("cost")];
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&list, &fields, Toggle::Off, &lay).unwrap();
        let text = render::plain(&rendered);
        assert!(text.contains("≥$1.25"), "{text}");
        both_ways_cases(
            &list,
            &rendered,
            now,
            None,
            &[
                "/rows/*/state",
                "/rows/*/ageMs",
                "/rows/*/waitingOn/*",
                "/rows/*/missing",
                "/rows/*/title",
            ],
        )
        .unwrap();
    }

    #[test]
    fn lower_bound_cost_renders_in_case_and_cases_and_holds_both_ways() {
        let (w, now) = world("base");
        let mut inp = inputs(&w, "c-000002", now);
        inp.trail.extend([
            work_entry(
                950,
                "s-000002",
                "2026-01-01T00:00:00Z",
                "2026-01-01T00:01:00Z",
                &json!({ "readingsScope": "turn", "readings": { "usd": 1.25 } }),
            ),
            work_entry(
                951,
                "s-000002",
                "2026-01-01T00:02:00Z",
                "2026-01-01T00:03:00Z",
                &json!({ "readings": { "usd": 4.0 } }),
            ),
        ]);
        let cdoc = case(&inp);
        let cschema = parse_exact_json(SCHEMA).unwrap();
        let cjson = render::json(&cdoc).unwrap();
        let cerrs = validate_json_schema(&cschema, &[], &parse_exact_json(&cjson).unwrap());
        assert!(cerrs.is_empty(), "{cjson}: {cerrs:?}");
        assert!(!cdoc.cost.known);
        assert_eq!(cdoc.cost.usd.as_ref().and_then(Number::as_f64), Some(1.25));
        let clines = lines(&cdoc, now);
        both_ways(&cdoc, &clines, now).unwrap();
        let ctext = render::plain(&clines);
        assert!(
            ctext.contains("cost         ≥ $1.25 (1 turns without per-turn readings)"),
            "{ctext}"
        );
        assert_lower_bound_cases(&w, now, cdoc.cost);
    }

    fn assert_cases_strip_wait_prefixes(
        w: &ReplayedWorld,
        now: TimestampMs,
        missing_text: String,
        slot_text: String,
    ) {
        let mut list = cases_doc_for(
            w,
            now,
            &CasesFilter {
                phase: PhaseFilter::All,
                layout: ListLayout::Flat,
                ..CasesFilter::default()
            },
        );
        list.rows[0].waiting_on.clear();
        list.rows[0].missing = Some(missing_text);
        list.rows[1].waiting_on.clear();
        list.rows[1].missing = Some(slot_text);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let rendered = render::cases(&list, &[], Toggle::Off, &lay).unwrap();
        let text = render::plain(&rendered);
        assert!(text.contains("c-000002 (asked)"), "{text}");
        assert!(text.contains("slot build (2/2)"), "{text}");
        assert!(!text.contains("waiting on "), "{text}");
        assert!(!text.contains("waiting for "), "{text}");
        assert!(!text.contains("blocked by upstream"), "{text}");
        both_ways_cases(&list, &rendered, now, None, &[]).unwrap();
    }

    fn assert_case_wait_note_and_prefix(
        w: &ReplayedWorld,
        now: TimestampMs,
        missing_text: &str,
        reason: Option<String>,
    ) {
        let mut inp = inputs(w, "c-000001", now);
        inp.waiting.clear();
        inp.unread_messages.clear();
        inp.status = Some(CaseStatusDoc {
            kind: String::from("waiting"),
            roles: Vec::new(),
            missing: Some(missing_text.to_owned()),
            role: None,
            seat: None,
            thread: None,
            reason,
            last_reply: None,
        });
        let cdoc = case(&inp);
        let cschema = parse_exact_json(SCHEMA).unwrap();
        let cjson = render::json(&cdoc).unwrap();
        let cerrs = validate_json_schema(&cschema, &[], &parse_exact_json(&cjson).unwrap());
        assert!(cerrs.is_empty(), "{cjson}: {cerrs:?}");
        let mut clines = lines(&cdoc, now);
        both_ways(&cdoc, &clines, now).unwrap();
        let ctext = render::plain(&clines);
        assert!(ctext.contains("waiting on   c-000002 (asked)\n"), "{ctext}");
        assert!(!ctext.contains("waiting on   waiting on "), "{ctext}");
        assert!(
            ctext.contains("note         blocked by upstream\n"),
            "{ctext}"
        );
        clines.retain(|line| {
            !line
                .iter()
                .any(|s| s.source.as_deref() == Some("/status/reason"))
        });
        let err = both_ways(&cdoc, &clines, now).unwrap_err();
        assert!(err.starts_with("(b) /status/reason"), "{err}");
    }

    #[test]
    fn wait_reason_stays_out_of_summary_views_and_prefixes_strip_under_waiting_headers() {
        let (w, now) = world("base");
        let c2 = CaseId::new("c-000002").unwrap();
        let wait = MissingNeed::CaseWait {
            targets: vec![WaitTarget::Case { case_id: c2 }],
            reason: Some(NonEmptyString::new("blocked by upstream").unwrap()),
        };
        let missing_text = format_missing_need_scoped(&wait, Some(&w), None);
        assert_eq!(missing_text, "waiting on c-000002 (asked)");
        assert_eq!(
            missing_need_reason(&wait).as_deref(),
            Some("blocked by upstream")
        );
        let slot = MissingNeed::Slot {
            slot: SlotName::new("build").unwrap(),
            used: 2,
            limit: SlotLimit::new(2),
        };
        let slot_text = format_missing_need_scoped(&slot, Some(&w), None);
        assert_eq!(slot_text, "waiting for slot build (2/2)");
        assert_case_wait_note_and_prefix(&w, now, &missing_text, missing_need_reason(&wait));
        assert_cases_strip_wait_prefixes(&w, now, missing_text, slot_text);
    }

    fn opt_step(case: &str, step: &str) -> ShowOptionalStepDoc {
        ShowOptionalStepDoc {
            role: String::from("lead"),
            case: case.to_owned(),
            protocol: String::from("outcome"),
            state: String::from("building"),
            step: step.to_owned(),
            to: Some(String::from("escalated")),
            what: format!("run {step}"),
            command: format!("telar answer {case}"),
        }
    }

    fn sample_folded_optional_steps() -> Vec<ShowOptionalStepDoc> {
        vec![
            opt_step("c-000001", "reprove"),
            opt_step("c-000002", "withdraw"),
            opt_step("c-000001", "stop-building"),
            opt_step("c-000003", "abort"),
            opt_step("c-000001", "cancel"),
            opt_step("c-000003", "hold"),
        ]
    }

    fn assert_full_and_mutant_optional_steps(doc: &ShowDoc, compact: &mut [Line], lay: &Layout) {
        let full = render::show(doc, lay, ShowMode::Full);
        verify_show_both_ways(doc, &full, lay, ShowMode::Full).unwrap();
        let ftext = render::plain(&full);
        for step in [
            "reprove",
            "withdraw",
            "stop-building",
            "abort",
            "cancel",
            "hold",
        ] {
            assert!(ftext.contains(step), "missing {step} in full:\n{ftext}");
        }
        let bad_span = compact
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/optionalSteps/0"))
            .unwrap();
        bad_span.text = String::from("2");
        let err = verify_show_both_ways(doc, compact, lay, ShowMode::Compact).unwrap_err();
        assert!(err.starts_with("(a) /optionalSteps/0"), "{err}");
    }

    #[test]
    fn show_compact_folds_optional_steps_by_case_while_full_and_json_stay_unfolded() {
        let (w, now) = world("base");
        let seat_id = SeatId::new("s-000002").unwrap();
        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let mut doc = show(&ShowInputs {
            instance: String::from("fixture"),
            world: &w,
            seat_id: &seat_id,
            sections: BTreeMap::new(),
            stranded: BTreeMap::new(),
            now,
            mode: ShowMode::Compact,
        })
        .unwrap();
        doc.optional_steps = sample_folded_optional_steps();
        let mut compact = render::show(&doc, &lay, ShowMode::Compact);
        verify_show_both_ways(&doc, &compact, &lay, ShowMode::Compact).unwrap();
        let ctext = render::plain(&compact);
        assert!(
            ctext.contains("optional     c-000001  3 optional steps · telar show --full"),
            "{ctext}"
        );
        assert!(
            ctext.contains(
                "             lead c-000002 withdraw  run withdraw  telar answer c-000002"
            ),
            "{ctext}"
        );
        assert!(
            ctext.contains("             c-000003  2 optional steps · telar show --full"),
            "{ctext}"
        );
        assert_full_and_mutant_optional_steps(&doc, &mut compact, &lay);
    }

    fn check_observed_entry(seq: u64, check: &str, ok: Toggle, refs: &Value) -> Entry {
        let payload = json!({
            "case_id": "c-000001",
            "check": check,
            "args": { "head": "abc123" },
            "ok": ok == Toggle::On,
            "evidence": { "at": "2026-01-01T00:00:00.000Z", "refs": refs },
        });
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms: 1_767_225_600_000_i64.saturating_add(seq.cast_signed().saturating_mul(1000)),
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("host"),
                r#ref: None,
                method: String::from("observe"),
            },
            kind: String::from("check-observed"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    fn sample_check_link_entries() -> Vec<Entry> {
        vec![
            check_observed_entry(
                960,
                "ci.green",
                Toggle::On,
                &json!([
                    { "kind": "run", "id": "#1", "url": "https://example.com/runs/1" },
                    { "kind": "run", "id": "#2", "url": "https://example.com/runs/2" },
                    { "kind": "run", "id": "#3", "url": "https://example.com/runs/3" }
                ]),
            ),
            check_observed_entry(
                961,
                "lint.check",
                Toggle::Off,
                &json!([
                    { "kind": "run", "id": "#10", "url": "https://example.com/lint/10" },
                    { "kind": "run", "id": "#11", "url": "https://example.com/lint/11" }
                ]),
            ),
            check_observed_entry(
                962,
                "github.pull",
                Toggle::On,
                &json!([
                    { "kind": "pr", "id": "#491", "url": "https://github.com/aitoroses/telar/pull/491" }
                ]),
            ),
        ]
    }

    #[test]
    fn case_links_fold_by_check_family_with_result_and_count_and_hold_both_ways() {
        let (w, now) = world("checked");
        let mut inp = inputs(&w, "c-000001", now);
        inp.entries.extend(sample_check_link_entries());
        let doc = case(&inp);
        assert_eq!(doc.links.len(), 6);
        let schema = parse_exact_json(SCHEMA).unwrap();
        let json_text = render::json(&doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
        assert!(errs.is_empty(), "{json_text}: {errs:?}");

        let mut rendered = lines(&doc, now);
        both_ways(&doc, &rendered, now).unwrap();
        let text = render::plain(&rendered);
        assert!(
            text.contains("ci.green ok (3 runs) #1 https://example.com/runs/1"),
            "{text}"
        );
        assert!(
            text.contains("lint.check fail (2 runs) #10 https://example.com/lint/10"),
            "{text}"
        );
        assert!(
            text.contains("github.pull ok #491 https://github.com/aitoroses/telar/pull/491"),
            "{text}"
        );
        assert!(!text.contains("https://example.com/runs/2"), "{text}");

        let count_span = rendered
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/links/0"))
            .unwrap();
        count_span.text = String::from("2");
        let err = both_ways(&doc, &rendered, now).unwrap_err();
        assert!(err.starts_with("(a) /links/0"), "{err}");
    }

    fn age_parity_protocols() -> Value {
        json!({
            "chat": {
                "data": "empty", "states": ["talking", "closed"], "start": "talking", "final": ["closed"], "children": [],
                "steps": [
                    { "name": "ping", "from": "talking", "to": "talking", "optional": true,
                      "bound": { "max": 5, "onLimit": "chief" },
                      "needs": [{ "kind": "answer", "roles": ["chief"], "shape": "note" }], "then": [] },
                    { "name": "close", "from": "talking", "to": "closed", "optional": true,
                      "needs": [{ "kind": "answer", "roles": ["owner"], "shape": "note" }], "then": [] }
                ]
            },
            "work": {
                "data": "empty", "states": ["building", "done"], "start": "building", "final": ["done"], "children": [],
                "steps": [{ "name": "finish", "from": "building", "to": "done",
                    "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "note" }], "then": [] }]
            },
            "manual": {
                "data": "empty", "states": ["review", "done"], "start": "review", "final": ["done"], "children": [],
                "steps": [{ "name": "approve", "from": "review", "to": "done",
                    "needs": [{ "kind": "answer", "roles": ["owner"], "shape": "note" }], "then": [] }]
            },
            "wait": {
                "data": "empty", "states": ["checking", "done"], "start": "checking", "final": ["done"], "children": [],
                "steps": [{ "name": "pass", "from": "checking", "to": "done",
                    "needs": [{ "kind": "check", "check": "ci.green", "args": {}, "expect": true }], "then": [] }]
            }
        })
    }

    fn age_parity_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "age-parity",
            "schemas": {
                "empty": { "kind": "struct", "fields": {} },
                "note": { "kind": "struct", "fields": { "text": { "schema": { "kind": "string" } } } }
            },
            "roles": {
                "chief": { "view": "all" },
                "worker": { "view": "all" },
                "owner": { "view": "all" }
            },
            "classes": {},
            "checks": { "ci.green": { "input": "empty" } },
            "actions": {},
            "messages": {},
            "roster": {
                "bindings": { "chief": { "by": "all" }, "worker": { "by": "all" }, "owner": { "by": "all" } },
                "seating": {}, "caps": {}, "grants": {}
            },
            "root": "chat",
            "protocols": age_parity_protocols()
        })
    }

    fn age_parity_world() -> (ReplayedWorld, TimestampMs) {
        let dir = telar_scratch::scratch("age-parity-fixture").unwrap();
        let spec_path = dir.join("spec.json");
        let scen_path = dir.join("scen.scenario.json");
        let raw_scen = json!({
            "format": "telar.scenario/1",
            "id": "age/parity",
            "title": "Age parity across idle self-loop, running, your-turn, waiting, stuck",
            "spec": "spec.json",
            "steps": [
                { "input": { "kind": "bind-seat", "binding": "all", "role": "chief", "as": "chief" } },
                { "input": { "kind": "open", "protocol": "chat", "data": {}, "as": "idle" } },
                { "input": { "kind": "clock", "advanceMs": 3_600_000 } },
                { "input": { "kind": "answer", "case": "$idle", "seat": "$chief", "payload": { "text": "hello" } } },
                { "input": { "kind": "open", "protocol": "work", "data": {}, "as": "running" } },
                { "input": { "kind": "open", "protocol": "manual", "data": {}, "as": "manual" } },
                { "input": { "kind": "open", "protocol": "wait", "data": {}, "as": "waiting" } },
                { "input": { "kind": "open", "protocol": "work", "data": {}, "as": "stuck" } }
            ]
        });
        fs::write(&spec_path, age_parity_spec().to_string()).unwrap();
        fs::write(&scen_path, raw_scen.to_string()).unwrap();
        write_trail(&scen_path, &dir.join("trail.sqlite"), &[]).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(db).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let last = world.entries().last().unwrap().at().as_i64();
        (world, TimestampMs::new(last.saturating_add(1_260_000)))
    }

    fn parity_status_input(
        w: &ReplayedWorld,
        id: &str,
        turn_start: Option<TimestampMs>,
        kind: StatusCaseKind,
    ) -> StatusCaseInput {
        let cid = CaseId::new(id).unwrap();
        let snap = &w.cases()[&cid];
        StatusCaseInput {
            case: id.to_owned(),
            instance: String::from("telar"),
            protocol: snap.protocol().as_str().to_owned(),
            state: snap.state().as_str().to_owned(),
            title: snap.protocol().as_str().to_owned(),
            since_ms: w.case_last_step_at(&cid).unwrap(),
            running_turn_started_at: turn_start,
            kind,
        }
    }

    fn parity_status_cases(w: &ReplayedWorld, turn_start: TimestampMs) -> Vec<StatusCaseInput> {
        vec![
            parity_status_input(w, "c-000001", None, StatusCaseKind::Idle),
            parity_status_input(
                w,
                "c-000002",
                Some(turn_start),
                StatusCaseKind::Running {
                    roles: vec![String::from("worker")],
                },
            ),
            parity_status_input(
                w,
                "c-000003",
                None,
                StatusCaseKind::YourTurn {
                    roles: vec![String::from("owner")],
                    question: String::from("Approve parity case?"),
                    link: Some(String::from("https://chat.example/t/parity")),
                    link_label: Some(String::from("answer")),
                },
            ),
            parity_status_input(
                w,
                "c-000004",
                None,
                StatusCaseKind::Waiting {
                    missing: String::from("waiting on check ci.green"),
                },
            ),
            parity_status_input(
                w,
                "c-000005",
                None,
                StatusCaseKind::Stuck {
                    role: Some(String::from("worker")),
                    reason: String::from("ended idle without acting"),
                    last_reply: None,
                },
            ),
        ]
    }

    fn build_parity_status(
        w: &ReplayedWorld,
        now: TimestampMs,
        turn_start: TimestampMs,
    ) -> StatusDoc {
        status(&StatusInputs {
            multi_instance: false,
            instances: vec![StatusInstanceInput {
                name: String::from("telar"),
                host: String::from("ok"),
                telar_version: None,
                cli_version: None,
                install_name: None,
                install_version: None,
                imports: Vec::new(),
                last_pass_at: None,
                hint: None,
                error: None,
                unobservable: Vec::new(),
                check_errors: Vec::new(),
                seat_key_errors: Vec::new(),
                runner_errors: Vec::new(),
                pinned: Vec::new(),
                rotated_seats: Vec::new(),
                held_seats: Vec::new(),
                checks: None,
                disk: None,
                inbox: Vec::new(),
                cases: parity_status_cases(w, turn_start),
            }],
            since: None,
            now,
        })
    }

    fn assert_case_age_matches_all_three(
        w: &ReplayedWorld,
        now: TimestampMs,
        (sdoc, cdoc): (&StatusDoc, &CasesDoc),
        (id, want_since, want_age_ms): (&str, TimestampMs, i64),
        turn_start: Option<TimestampMs>,
    ) {
        let row = cdoc.rows.iter().find(|r| r.case == id).unwrap();
        assert_eq!(row.age_ms, want_age_ms, "cases age_ms mismatch on {id}");
        assert_eq!(row.state_since, iso(want_since), "cases stateSince on {id}");
        let mut inp = inputs(w, id, now);
        inp.running_turn_started_at = turn_start;
        let one = case(&inp);
        assert_eq!(one.state_since, iso(want_since), "case stateSince on {id}");
        both_ways(&one, &lines(&one, now), now).unwrap();
        let status_age = sdoc
            .idle
            .iter()
            .find(|c| c.case == id)
            .map(|c| c.age_ms)
            .or_else(|| sdoc.running.iter().find(|c| c.case == id).map(|c| c.age_ms))
            .or_else(|| {
                sdoc.your_turn
                    .iter()
                    .find(|c| c.case == id)
                    .map(|c| c.age_ms)
            })
            .or_else(|| sdoc.waiting.iter().find(|c| c.case == id).map(|c| c.age_ms))
            .or_else(|| sdoc.stuck.iter().find(|c| c.case == id).map(|c| c.age_ms))
            .unwrap();
        assert_eq!(status_age, want_age_ms, "home age_ms mismatch on {id}");
    }

    fn build_parity_cases(
        w: &ReplayedWorld,
        now: TimestampMs,
        running_turns: &BTreeMap<CaseId, TimestampMs>,
    ) -> CasesDoc {
        let cw = cases_world_from(w, now);
        let mut inst = instance_cases_for("telar", &cw);
        inst.running_turns = Some(running_turns);
        cases(
            &CasesInputs {
                instances: vec![inst],
                scope: CasesScope::Single,
                skipped: Vec::new(),
                now,
            },
            &CasesFilter::default(),
        )
        .unwrap()
    }

    fn assert_all_five_cases_match(
        w: &ReplayedWorld,
        now: TimestampMs,
        (sdoc, cdoc): (&StatusDoc, &CasesDoc),
        turn_start: TimestampMs,
    ) {
        let step_at = |id: &str| w.case_last_step_at(&CaseId::new(id).unwrap()).unwrap();
        let c1 = CaseId::new("c-000001").unwrap();
        let idle_step = w.case_last_step_at(&c1).unwrap();
        assert!(idle_step > w.case_state_since(&c1).unwrap());
        let expected = [
            ("c-000001", idle_step, None),
            ("c-000002", turn_start, Some(turn_start)),
            ("c-000003", step_at("c-000003"), None),
            ("c-000004", step_at("c-000004"), None),
            ("c-000005", step_at("c-000005"), None),
        ];
        for (id, want_since, ts) in expected {
            let want_age = now.as_i64().saturating_sub(want_since.as_i64());
            assert_case_age_matches_all_three(w, now, (sdoc, cdoc), (id, want_since, want_age), ts);
        }
    }

    #[test]
    fn cross_view_age_parity_holds_both_ways_on_one_fixture() {
        let (w, now) = age_parity_world();
        let turn_start = TimestampMs::new(now.as_i64().saturating_sub(240_000));
        let sdoc = build_parity_status(&w, now, turn_start);
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let slines = render::status(&sdoc, &lay);
        both_ways_status(&sdoc, &slines, now).unwrap();
        let stext = render::plain(&slines);
        assert!(
            stext.contains("c-000001  chat  idle · last step 21m ago"),
            "{stext}"
        );
        let running_turns = BTreeMap::from([(CaseId::new("c-000002").unwrap(), turn_start)]);
        let cdoc = build_parity_cases(&w, now, &running_turns);
        let clines = render::cases(&cdoc, &[], Toggle::Off, &lay).unwrap();
        both_ways_cases(&cdoc, &clines, now, None, &[]).unwrap();
        let ctext = render::plain(&clines);
        assert!(
            ctext.contains("c-000001  talking · idle · last step 21m ago"),
            "{ctext}"
        );
        assert_matches_v670_cases_schema(&cdoc);
        let c1_row = cdoc.rows.iter().find(|r| r.case == "c-000001").unwrap();
        assert!(
            c1_row.idle.is_idle() && c1_row.waiting_on.is_empty(),
            "{c1_row:?}"
        );
        assert!(ctext.contains("c-000002  building 4m"), "{ctext}");
        assert_all_five_cases_match(&w, now, (&sdoc, &cdoc), turn_start);
        let idle_text = render::plain(&lines(&case(&inputs(&w, "c-000001", now)), now));
        assert!(idle_text.contains("talking since 21m ago"), "{idle_text}");
        assert!(
            idle_text.contains("waiting on   idle · last step 21m ago"),
            "{idle_text}"
        );
    }

    const PUBLISHED_V670_CASES_ROW_KEYS: &[&str] = &[
        "instance",
        "case",
        "protocol",
        "state",
        "phase",
        "parent",
        "depth",
        "openedAt",
        "stateSince",
        "ageMs",
        "waitingOn",
        "missing",
        "gateBroken",
        "title",
        "cost",
        "data",
    ];

    fn assert_matches_v670_cases_schema(doc: &CasesDoc) {
        let schema = parse_exact_json(CASES_SCHEMA).unwrap();
        let json_text = render::json(doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&json_text).unwrap());
        assert!(errs.is_empty(), "{json_text}: {errs:?}");
        let allowed: BTreeSet<&str> = PUBLISHED_V670_CASES_ROW_KEYS.iter().copied().collect();
        let val: Value = serde_json::from_str(&json_text).unwrap();
        for row in val["rows"].as_array().unwrap() {
            assert!(row.get("idle").is_none(), "unexpected idle key in {row}");
            let rkeys = obj_keys(row);
            assert!(
                rkeys.is_subset(&allowed),
                "CasesRow emitted keys outside v6.7.0 contract: {rkeys:?}"
            );
        }
    }

    fn standing_idle_world() -> (ReplayedWorld, TimestampMs) {
        let dir = telar_scratch::scratch("standing-idle-fixture").unwrap();
        let spec_path = dir.join("spec.json");
        let scen_path = dir.join("scen.scenario.json");
        let raw_spec = json!({
            "format": "telar.spec/1",
            "name": "standing-idle",
            "schemas": {
                "empty": { "kind": "struct", "fields": {} },
                "note": { "kind": "struct", "fields": { "text": { "schema": { "kind": "string" } } } }
            },
            "roles": { "bot": { "view": "all" } },
            "classes": {},
            "checks": {},
            "actions": {},
            "messages": {},
            "roster": { "bindings": { "bot": { "by": "all" } }, "seating": {}, "caps": {}, "grants": {} },
            "root": "stand",
            "protocols": {
                "stand": {
                    "data": "empty", "states": ["open", "done"], "start": "open", "final": ["done"],
                    "standing": ["open"], "children": [],
                    "steps": [{ "name": "close", "from": "open", "to": "done",
                        "needs": [{ "kind": "answer", "roles": ["bot"], "shape": "note" }], "then": [] }]
                }
            }
        });
        let raw_scen = json!({
            "format": "telar.scenario/1",
            "id": "standing/idle",
            "title": "Standing-only case stays idle while keeping waitingOn roles",
            "spec": "spec.json",
            "steps": [{ "input": { "kind": "open", "protocol": "stand", "data": {}, "as": "stand" } }]
        });
        fs::write(&spec_path, raw_spec.to_string()).unwrap();
        fs::write(&scen_path, raw_scen.to_string()).unwrap();
        write_trail(&scen_path, &dir.join("trail.sqlite"), &[]).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(db).unwrap();
        let world = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let last = world.entries().last().unwrap().at().as_i64();
        (world, TimestampMs::new(last.saturating_add(600_000)))
    }

    #[test]
    fn cases_doc_standing_idle_keeps_waiting_on_roles_and_renders_idle_label() {
        let (w, now) = standing_idle_world();
        let lay = Layout {
            width: None,
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        for filter in [
            CasesFilter::default(),
            CasesFilter {
                waiting_on: Some(String::from("bot")),
                ..CasesFilter::default()
            },
        ] {
            let doc = cases_doc_for(&w, now, &filter);
            assert_matches_v670_cases_schema(&doc);
            assert_eq!(doc.rows.len(), 1);
            assert!(doc.rows[0].idle.is_idle());
            let val = serde_json::to_value(&doc).unwrap();
            let row = &val["rows"][0];
            assert_eq!(row["case"], json!("c-000001"), "{val}");
            assert!(row.get("idle").is_none(), "{val}");
            assert_eq!(row["waitingOn"], json!(["bot"]), "{val}");
            let rendered = render::cases(&doc, &[], Toggle::Off, &lay).unwrap();
            both_ways_cases(&doc, &rendered, now, None, &[]).unwrap();
            let text = render::plain(&rendered);
            assert!(
                text.contains("c-000001  open · idle · last step 10m ago") && text.contains("bot"),
                "{text}"
            );
        }
        let one_doc = case(&inputs(&w, "c-000001", now));
        let one_lines = lines(&one_doc, now);
        both_ways(&one_doc, &one_lines, now).unwrap();
        let one_text = render::plain(&one_lines);
        assert!(
            one_text.contains("waiting on   bot ")
                && one_text.contains("status       idle · last step 10m ago"),
            "{one_text}"
        );
    }

    fn case_moved_entry(seq: u64, from_hex: &str, to_hex: &str) -> Entry {
        let payload = json!({
            "case_id": "c-000001",
            "from": from_hex,
            "to": to_hex,
        });
        StoredEntry {
            seq: Some(seq),
            batch_id: format!("b-{seq:06}"),
            id: format!("f-{seq:06}"),
            at_ms: 1_767_225_600_000_i64.saturating_add(seq.cast_signed().saturating_mul(1000)),
            spec_version: to_hex.to_owned(),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("host"),
                r#ref: None,
                method: String::from("move"),
            },
            kind: String::from("case-moved"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
        .check()
        .unwrap()
    }

    fn push_spec_move(inp: &mut CaseInputs, entry: Entry) {
        inp.entries.push(entry.clone());
        inp.trail.push(entry);
    }

    #[test]
    fn case_spec_moves_fold_to_count_while_json_and_story_keep_each_move() {
        let (w, now) = world("checked");
        let mut inp = inputs(&w, "c-000001", now);
        let zero_doc = case(&inp);
        let short_ver = zero_doc.spec.version.get(..12).unwrap().to_owned();
        let zero_text = render::plain(&lines(&zero_doc, now));
        assert!(zero_text.contains(&format!("spec         {short_ver}\n")));

        let (h1, h2, h3, h4) = (
            "1".repeat(64),
            "2".repeat(64),
            "3".repeat(64),
            "4".repeat(64),
        );
        push_spec_move(&mut inp, case_moved_entry(970, &h1, &h2));
        let one_doc = case(&inp);
        let one_lines = lines(&one_doc, now);
        both_ways(&one_doc, &one_lines, now).unwrap();
        assert!(
            render::plain(&one_lines).contains(&format!("spec         {short_ver} (1 move)\n"))
        );

        push_spec_move(&mut inp, case_moved_entry(971, &h2, &h3));
        push_spec_move(&mut inp, case_moved_entry(972, &h3, &h4));
        let three_doc = case(&inp);
        assert_eq!(three_doc.spec.moves.len(), 3);
        let mut three_lines = lines(&three_doc, now);
        both_ways(&three_doc, &three_lines, now).unwrap();
        let three_text = render::plain(&three_lines);
        assert!(three_text.contains(&format!("spec         {short_ver} (3 moves)\n")));
        assert!(!three_text.contains("moved from"), "{three_text}");

        let lay = Layout {
            width: Some(80),
            color: Toggle::Off,
            links: Toggle::Off,
            now,
        };
        let stext = render::plain(&render::story(&story(&inp, StoryMode::Folded), &lay).unwrap());
        assert_eq!(stext.matches("spec moved ").count(), 3, "{stext}");
        three_lines
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/spec/moves"))
            .unwrap()
            .text = String::from("2");
        let err = both_ways(&three_doc, &three_lines, now).unwrap_err();
        assert!(err.starts_with("(a) /spec/moves"), "{err}");
    }

    fn sample_repeated_time() -> Vec<StateTime> {
        let row = |state: &str, from: &str, mins: i64, current: bool| StateTime {
            state: state.to_owned(),
            from: from.to_owned(),
            duration_ms: mins.saturating_mul(60_000),
            current,
        };
        vec![
            row("ordered", "2026-01-01T00:00:00Z", 0, false),
            row("designing", "2026-01-01T00:00:00Z", 2, false),
            row("building", "2026-01-01T00:02:00Z", 10, false),
            row("reviewing", "2026-01-01T00:12:00Z", 5, false),
            row("building", "2026-01-01T00:17:00Z", 20, false),
            row("reviewing", "2026-01-01T00:37:00Z", 3, false),
            row("building", "2026-01-01T00:40:00Z", 24, true),
        ]
    }

    #[test]
    fn case_time_folds_repeated_visits_while_json_keeps_each_visit() {
        let (w, now) = world("checked");
        let mut doc = case(&inputs(&w, "c-000001", now));
        doc.time = sample_repeated_time();
        assert_eq!(doc.time.len(), 7);
        let mut rendered = lines(&doc, now);
        both_ways(&doc, &rendered, now).unwrap();
        let text = render::plain(&rendered);
        assert!(
            text.contains(
                "time         ordered 0s designing 2m building 3× 54m+ reviewing 2× 8m\n"
            ),
            "{text}"
        );
        let mut closed_doc = doc.clone();
        if let Some(last) = closed_doc.time.last_mut() {
            last.current = false;
        }
        let closed_lines = lines(&closed_doc, now);
        both_ways(&closed_doc, &closed_lines, now).unwrap();
        let closed_text = render::plain(&closed_lines);
        assert!(
            closed_text
                .contains("time         ordered 0s designing 2m building 3× 54m reviewing 2× 8m\n"),
            "{closed_text}"
        );

        let mut bad_count = rendered.clone();
        bad_count
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/time/2"))
            .unwrap()
            .text = String::from("2");
        let err = both_ways(&doc, &bad_count, now).unwrap_err();
        assert!(err.starts_with("(a) /time/2"), "{err}");

        rendered
            .iter_mut()
            .flatten()
            .find(|s| s.source.as_deref() == Some("/time/2/durationMs"))
            .unwrap()
            .text = String::from("10m");
        let err = both_ways(&doc, &rendered, now).unwrap_err();
        assert!(err.starts_with("(a) /time/2/durationMs"), "{err}");
    }

    mod advisory_view {
        use super::{
            Layout, StoryMode, Toggle, both_ways, both_ways_story, case, inputs, lines, render,
            story,
        };
        use serde_json::json;
        use std::collections::BTreeMap;
        use telar_core::case::{CheckOutcome, DebtSubject, Engine, replay_from_store_with};
        use telar_core::protocol::{
            CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, NonEmptyString,
            ProtocolName, RoleName, ValidatorRegistry,
        };
        use telar_core::seat::{SeatId, SeatKey};
        use telar_core::trail::{Evidence, EvidenceRef, MemoryTrailStore};
        use telar_core::world::{
            CheckEvaluator, Evaluation, EvaluatorError, ManualClock, TimestampMs,
        };

        #[derive(Debug)]
        struct FixedFalseEval;

        impl CheckEvaluator for FixedFalseEval {
            fn evaluate(
                &mut self,
                _: &EvaluatorId,
                _: &DataMap,
            ) -> Result<Evaluation, EvaluatorError> {
                Ok(Evaluation::fail(None))
            }
        }

        fn advisory_view_spec() -> InstallationSpec {
            let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
            let spec = json!({
                "format": "telar.spec/1",
                "name": "advisory-view",
                "schemas": {
                    "empty": {"kind": "struct", "fields": {}},
                    "case-data": {"kind": "struct", "fields": {"version": req}},
                    "ver-args": {"kind": "struct", "fields": {"version": req}}
                },
                "classes": {},
                "roles": {"lead": {"view": "all"}},
                "checks": {
                    "ci.green": {"input": "ver-args", "advisory": true},
                    "cmp.eq": {"input": "ver-args", "evaluator": "telar.std/eq/1", "advisory": true}
                },
                "actions": {},
                "messages": {},
                "root": "work",
                "protocols": {
                    "work": {
                        "states": ["open", "done"],
                        "start": "open",
                        "final": ["done"],
                        "data": "case-data",
                        "children": [],
                        "steps": [{
                            "name": "finish",
                            "from": "open",
                            "to": "done",
                            "needs": [
                                {"kind": "answer", "roles": ["lead"], "shape": "empty"},
                                {"kind": "check", "check": "ci.green", "args": {"version": {"$field": "version"}}},
                                {"kind": "check", "check": "cmp.eq", "args": {"version": {"$field": "version"}}}
                            ],
                            "then": []
                        }]
                    }
                },
                "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
            });
            InstallationSpec::from_json(&spec.to_string()).unwrap()
        }

        type AdvEng = Engine<MemoryTrailStore, ManualClock>;

        fn open_failed_advisory_case() -> (AdvEng, CaseId, SeatId) {
            let mut eng = Engine::new(
                advisory_view_spec(),
                MemoryTrailStore::new(),
                ManualClock::new(TimestampMs::new(1_000)),
                ValidatorRegistry::new(),
                (Box::new(FixedFalseEval), None),
            )
            .unwrap();
            let seat = eng
                .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            let data = DataMap::from([(
                String::from("version"),
                ExactJson::String(String::from("1.0")),
            )]);
            let cid = eng
                .open_case(&ProtocolName::new("work").unwrap(), data.clone())
                .unwrap()
                .case_id;
            let ci = CheckId::new("ci.green").unwrap();
            let ev = Evidence {
                refs: vec![EvidenceRef {
                    kind: NonEmptyString::new("ci").unwrap(),
                    id: Some(NonEmptyString::new("run-7").unwrap()),
                    url: Some(NonEmptyString::new("https://example.com/runs/7").unwrap()),
                }],
                status: None,
                duration_ms: None,
                at: None,
                readings: BTreeMap::new(),
            };
            eng.observe_check_with_evidence(&ci, &data, CheckOutcome::Failed, Some(&ev))
                .unwrap();
            (eng, cid, seat)
        }

        #[test]
        fn advisory_checks_mark_next_steps_and_links() {
            let now = TimestampMs::new(5_000);
            let (eng, cid, _) = open_failed_advisory_case();
            let replayed =
                replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut FixedFalseEval)
                    .unwrap();
            let doc = case(&inputs(&replayed, cid.as_str(), now));
            let rendered = lines(&doc, now);
            both_ways(&doc, &rendered, now).unwrap();
            let text = render::plain(&rendered);
            assert!(doc.next_steps[0].needs[1].advisory);
            assert_eq!(doc.next_steps[0].needs[1].status, "failed");
            assert!(doc.next_steps[0].needs[2].advisory);
            assert!(doc.links[0].advisory);
            assert!(
                text.contains("needs check ci.green ok failed [advisory]"),
                "{text}"
            );
            assert!(text.contains("ci.green fail [advisory]"), "{text}");
        }

        #[test]
        fn advisory_checks_preserve_failed_computed_and_mark_story() {
            let now = TimestampMs::new(5_000);
            let (mut eng, cid, seat) = open_failed_advisory_case();
            let admitted = eng
                .admit_answer(&cid, &seat, DebtSubject::State, &DataMap::new())
                .unwrap();
            eng.submit_answer(&seat, admitted).unwrap();
            let closed =
                replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut FixedFalseEval)
                    .unwrap();
            let closed_inp = inputs(&closed, cid.as_str(), now);
            let lay = Layout {
                width: Some(120),
                color: Toggle::Off,
                links: Toggle::Off,
                now,
            };
            let folded = story(&closed_inp, StoryMode::Folded);
            let folded_lines = render::story(&folded, &lay).unwrap();
            both_ways_story(&folded, &folded_lines, now).unwrap();
            let folded_text = render::plain(&folded_lines);
            assert!(
                folded_text.contains("ci.green failed (advisory)"),
                "{folded_text}"
            );
            assert!(
                folded_text.contains("[cmp.eq failed (advisory)]"),
                "{folded_text}"
            );

            let full = story(&closed_inp, StoryMode::All);
            let full_lines = render::story(&full, &lay).unwrap();
            both_ways_story(&full, &full_lines, now).unwrap();
            let full_text = render::plain(&full_lines);
            assert!(
                full_text.contains("ci.green failed (advisory)"),
                "{full_text}"
            );
            assert!(
                full_text.contains("cmp.eq failed (advisory)"),
                "{full_text}"
            );
        }
    }
}
