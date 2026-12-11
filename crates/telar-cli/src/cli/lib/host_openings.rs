use super::draft::OpenedTrail;
use std::collections::BTreeSet;
use telar_core::protocol::{CasesSpec, DataMap, NonEmptyString, ProtocolName};
use telar_core::trail::Fact;
use telar_scenario::loader::{LiveInput, ScenarioInput};
use telar_scenario::runner::{LiveOutcome, apply_live_input};

pub(super) fn open_initial_cases(
    opened: &mut OpenedTrail,
    initial_cases: &[LiveInput],
    known_specs: &[CasesSpec],
) -> Result<BTreeSet<usize>, String> {
    if initial_cases.is_empty() {
        return Ok(BTreeSet::new());
    }
    let roots = opened_roots(opened)?;
    if initial_cases
        .iter()
        .all(|input| roots.iter().any(|root| root.covers(input.input())))
    {
        return Ok(BTreeSet::new());
    }
    opened.ensure_write(known_specs)?;
    let roots = opened_roots(opened)?;
    let mut applied = BTreeSet::new();
    for (idx, input) in initial_cases.iter().enumerate() {
        if roots.iter().any(|root| root.covers(input.input())) {
            continue;
        }
        let outcome = apply_live_input(&mut opened.engine, input, &opened.plugins).outcome;
        if let LiveOutcome::Refused(refused) = outcome {
            return Err(format!(
                "INITIAL_CASE_REFUSED: initialCases[{idx}]: {}: {}",
                refused.code, refused.reason
            ));
        }
        applied.insert(idx);
    }
    Ok(applied)
}

struct OpenedRoot {
    protocol: ProtocolName,
    scope: Option<NonEmptyString>,
    data: DataMap,
}

impl OpenedRoot {
    fn covers(&self, input: &ScenarioInput) -> bool {
        let ScenarioInput::Open {
            protocol,
            parent: None,
            scope,
            data,
            ..
        } = input
        else {
            return false;
        };
        *protocol == self.protocol && *scope == self.scope && *data == self.data
    }
}

fn opening_data(opened: &OpenedTrail, protocol: &ProtocolName, data: &DataMap) -> DataMap {
    let managed = opened
        .engine
        .cases_spec()
        .protocols()
        .get(protocol)
        .map(|spec| &spec.engine_managed_fields);
    data.iter()
        .filter(|(key, _)| managed.is_none_or(|fields| !fields.contains_key(key.as_str())))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn opened_roots(opened: &OpenedTrail) -> Result<Vec<OpenedRoot>, String> {
    let stored = opened
        .engine
        .store()
        .read_root_openings()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    Ok(stored
        .into_iter()
        .filter_map(|row| row.check().ok())
        .filter_map(|entry| {
            let Fact::CaseOpened {
                protocol,
                parent: None,
                scope,
                data,
                ..
            } = entry.fact()
            else {
                return None;
            };
            Some(OpenedRoot {
                protocol: protocol.clone(),
                scope: scope.clone(),
                data: opening_data(opened, protocol, data),
            })
        })
        .collect())
}
