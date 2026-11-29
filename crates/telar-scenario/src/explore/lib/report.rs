use super::world::{Action, Gap};
use super::{Counts, ExploreOptions};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use telar_core::case::CaseSnapshot;
use telar_core::protocol::data_map_to_value;
use telar_core::trail::FactId;
use telar_core::world::TimestampMs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Violation {
    property: &'static str,
    code: &'static str,
    case: Option<String>,
    protocol: Option<String>,
    state: Option<String>,
    detail: Option<String>,
    worlds: usize,
    path: Vec<Value>,
}

impl Violation {
    pub(super) fn stranded(case: &CaseSnapshot, path: &[Value]) -> Self {
        Self {
            property: "P1",
            code: "STRANDED",
            case: Some(case.id().to_string()),
            protocol: Some(case.protocol().to_string()),
            state: Some(case.state().to_string()),
            detail: None,
            worlds: 1,
            path: path.to_vec(),
        }
    }

    pub(super) fn replay(code: &'static str, detail: String, path: &[Value]) -> Self {
        Self {
            property: "P3",
            code,
            case: None,
            protocol: None,
            state: None,
            detail: Some(detail),
            worlds: 1,
            path: path.to_vec(),
        }
    }

    fn same_kind(&self, other: &Self) -> bool {
        (self.code, &self.protocol, &self.state, &self.detail)
            == (other.code, &other.protocol, &other.state, &other.detail)
    }

    fn to_json(&self) -> Value {
        json!({
            "property": self.property,
            "code": self.code,
            "case": self.case,
            "protocol": self.protocol,
            "state": self.state,
            "detail": self.detail,
            "worlds": self.worlds,
            "path": self.path,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreReport {
    scenario: String,
    depth: usize,
    max_states: usize,
    pub(super) worlds: usize,
    pub(super) edges: usize,
    pub(super) deepest: usize,
    pub(super) budget_hit: bool,
    violations: Vec<Violation>,
    refusals: Counts,
    pub(super) gaps: BTreeSet<Gap>,
}

impl ExploreReport {
    pub(super) fn new(scenario: &str, options: &ExploreOptions<'_>) -> Self {
        Self {
            scenario: scenario.to_owned(),
            depth: options.depth,
            max_states: options.max_states,
            worlds: 0,
            edges: 0,
            deepest: 0,
            budget_hit: false,
            violations: Vec::new(),
            refusals: Counts::new(),
            gaps: BTreeSet::new(),
        }
    }

    #[must_use]
    pub const fn worlds(&self) -> usize {
        self.worlds
    }

    #[must_use]
    pub const fn has_violations(&self) -> bool {
        !self.violations.is_empty()
    }

    pub(super) fn refused(&mut self, code: &str) {
        let count = self.refusals.entry(code.to_owned()).or_default();
        *count = count.saturating_add(1);
    }

    pub(super) fn violate(&mut self, found: Violation) {
        match self.violations.iter_mut().find(|v| v.same_kind(&found)) {
            Some(known) => known.worlds = known.worlds.saturating_add(1),
            None => self.violations.push(found),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        let gaps: Vec<Value> = self.gaps.iter().map(|g| json!({"protocol": g.protocol, "state": g.state, "role": g.role, "shape": g.shape})).collect();
        json!({
            "format": "telar.explore.v1",
            "scenario": self.scenario,
            "depth": self.depth,
            "maxStates": self.max_states,
            "worlds": self.worlds,
            "edges": self.edges,
            "deepest": self.deepest,
            "budgetHit": self.budget_hit,
            "violations": self.violations.iter().map(Violation::to_json).collect::<Vec<_>>(),
            "refusals": self.refusals,
            "gaps": gaps,
        })
    }
}

pub(super) fn step(action: &Action, now: TimestampMs) -> Value {
    let input = match action {
        Action::Answer {
            case,
            seat,
            message,
            payload,
        } => {
            json!({"kind": "answer", "case": case.as_str(), "seat": seat.as_str(), "message": message.as_ref().map(FactId::as_str), "payload": data_map_to_value(payload)})
        }
        Action::Clock { to } => {
            json!({"kind": "clock", "advanceMs": to.as_i64().saturating_sub(now.as_i64())})
        }
        Action::Read { seat, message, .. } => {
            json!({"kind": "read", "seat": seat.as_str(), "message": message.as_str()})
        }
        Action::Seat { case, role, labels } => {
            json!({"kind": "bind-seat", "binding": "case", "case": case.as_str(), "role": role.as_str(), "labels": labels.iter().map(|(k, v)| (k.as_str().to_owned(), Value::from(v.as_str()))).collect::<serde_json::Map<_, _>>(), "as": format!("{role}@{case}")})
        }
    };
    json!({"input": input})
}
