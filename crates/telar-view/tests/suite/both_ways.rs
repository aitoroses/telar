#[cfg(test)]
mod tests {
    use serde_json::Value;
    use std::collections::BTreeSet;
    use std::path::Path;
    use telar_core::case::{ReplayedWorld, replay_from_store};
    use telar_core::protocol::{CaseId, ValidatorRegistry};
    use telar_core::trail::Fact;
    use telar_core::world::{GrantIssuer, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scenario::fixture::write_trail;
    use telar_store::sqlite::SqliteTrailStore;
    use telar_view::build::{CaseInputs, case, case_inputs};
    use telar_view::doc::CaseDoc;
    use telar_view::layout::{Layout, Toggle};
    use telar_view::render::{self, Line, Span, shown};

    const SHOW: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-cli/tests/fixtures/show"
    );
    const OWN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    const SCHEMA: &str = include_str!("../../../../docs/design/telar.case.v1.schema.json");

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
                    leaves(item, &format!("{at}/{key}"), out);
                }
            }
            Value::Null => {}
            Value::String(_) | Value::Number(_) | Value::Bool(_) => out.push(at.to_owned()),
        }
    }

    fn json_only(pointer: &str) -> bool {
        CaseDoc::JSON_ONLY.iter().any(|pattern| {
            let (a, b): (Vec<_>, Vec<_>) =
                (pattern.split('/').collect(), pointer.split('/').collect());
            a.len() == b.len() && a.iter().zip(&b).all(|(p, s)| *p == "*" || p == s)
        })
    }

    fn both_ways(doc: &CaseDoc, lines: &[Line], now: TimestampMs) -> Result<(), String> {
        let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
        let spans: Vec<&Span> = lines.iter().flatten().collect();
        sources_render_their_values(&value, &spans, now)?;
        every_leaf_is_shown(&value, &spans)?;
        labels_are_in_the_vocabulary(&spans)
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

    fn every_leaf_is_shown(value: &Value, spans: &[&Span]) -> Result<(), String> {
        let mut all = Vec::new();
        leaves(value, "", &mut all);
        for pointer in all {
            let seen = spans
                .iter()
                .any(|span| span.source.as_deref() == Some(pointer.as_str()));
            if !seen && !json_only(&pointer) {
                return Err(format!("(b) {pointer} is in the JSON and not in the text"));
            }
        }
        Ok(())
    }

    fn labels_are_in_the_vocabulary(spans: &[&Span]) -> Result<(), String> {
        for span in spans.iter().filter(|span| span.source.is_none()) {
            let text = span.text.trim();
            if !text.is_empty() && !CaseDoc::LABELS.contains(&text) {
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
}
