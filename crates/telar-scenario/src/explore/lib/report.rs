use super::ExploreOptions;
use super::world::{Action, Gap};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::CaseSnapshot;
use telar_core::protocol::{CaseId, ProtocolName, StateName, data_map_to_value};
use telar_core::trail::FactId;
use telar_core::world::TimestampMs;

type Counts = BTreeMap<String, usize>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ReplayCode {
    Refused,
    Mismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Violation {
    Stranded {
        protocol: ProtocolName,
        state: StateName,
    },
    Replay {
        code: ReplayCode,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Found(Violation, Option<CaseId>, Path);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Path {
    root: String,
    steps: Vec<Value>,
}

impl Path {
    fn new(root: &str, steps: &[Value]) -> Self {
        Self {
            root: root.to_owned(),
            steps: steps.to_vec(),
        }
    }
}

impl Found {
    pub(super) fn stranded(case: &CaseSnapshot, root: &str, path: &[Value]) -> Self {
        let (protocol, state) = (case.protocol().clone(), case.state().clone());
        let stranded = Violation::Stranded { protocol, state };
        Self(stranded, Some(case.id().clone()), Path::new(root, path))
    }

    pub(super) fn replay(code: ReplayCode, detail: String, root: &str, path: &[Value]) -> Self {
        let replay = Violation::Replay { code, detail };
        Self(replay, None, Path::new(root, path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    cases: BTreeSet<CaseId>,
    worlds: usize,
    keys: BTreeSet<String>,
    path: Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreReport {
    scenario: String,
    depth: usize,
    max_states: usize,
    pub(super) roots: usize,
    pub(super) worlds: usize,
    pub(super) edges: usize,
    pub(super) deepest: usize,
    pub(super) budget_hit: bool,
    violations: BTreeMap<Violation, Seen>,
    exemptions: Counts,
    gaps: BTreeMap<Gap, usize>,
}

impl ExploreReport {
    pub(super) fn new(scenario: &str, options: &ExploreOptions<'_>) -> Self {
        Self {
            scenario: scenario.to_owned(),
            depth: options.depth,
            max_states: options.max_states,
            roots: 0,
            worlds: 0,
            edges: 0,
            deepest: 0,
            budget_hit: false,
            violations: BTreeMap::new(),
            exemptions: Counts::new(),
            gaps: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn has_violations(&self) -> bool {
        !self.violations.is_empty()
    }

    pub(super) fn exempt(&mut self, code: &str) {
        let count = self.exemptions.entry(code.to_owned()).or_default();
        *count = count.saturating_add(1);
    }

    pub(super) fn world(&mut self, key: Option<&str>, found: Vec<Found>, gaps: BTreeSet<Gap>) {
        self.worlds = self.worlds.saturating_add(1);
        self.found(key, found);
        for gap in gaps {
            let count = self.gaps.entry(gap).or_default();
            *count = count.saturating_add(1);
        }
    }

    pub(super) fn found(&mut self, key: Option<&str>, found: Vec<Found>) {
        let mut counted = BTreeSet::new();
        for Found(violation, case, path) in found {
            let fresh = counted.insert(violation.clone());
            let seen = self.violations.entry(violation);
            let seen = seen.or_insert_with(|| Seen {
                cases: BTreeSet::new(),
                worlds: 0,
                keys: BTreeSet::new(),
                path,
            });
            seen.cases.extend(case);
            if fresh && key.is_none_or(|key| seen.keys.insert(key.to_owned())) {
                seen.worlds = seen.worlds.saturating_add(1);
            }
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        let violations = self.violations.iter().map(|(violation, seen)| {
            let mut out = match violation {
                Violation::Stranded { protocol, state } => json!({"property": "P1",
                    "code": "STRANDED", "protocol": protocol.as_str(), "state": state.as_str()}),
                Violation::Replay { code, detail } => {
                    let code = match code {
                        ReplayCode::Refused => "REPLAY_REFUSED",
                        ReplayCode::Mismatch => "REPLAY_MISMATCH",
                    };
                    json!({"property": "P3", "code": code, "detail": detail})
                }
            };
            let cases: Vec<&str> = seen.cases.iter().map(CaseId::as_str).collect();
            if let Some(fields) = out.as_object_mut() {
                fields.insert(String::from("cases"), json!(cases));
                fields.insert(String::from("worlds"), Value::from(seen.worlds));
                fields.insert(String::from("root"), Value::from(seen.path.root.clone()));
                fields.insert(String::from("path"), Value::from(seen.path.steps.clone()));
            }
            out
        });
        let gaps = self.gaps.iter().map(|(gap, count)| {
            json!({"protocol": gap.protocol.as_str(), "state": gap.state.as_str(),
                "role": gap.role.as_str(), "shape": gap.shape, "variant": gap.variant,
                "count": count})
        });
        json!({
            "format": "telar.explore.v1",
            "scenario": self.scenario,
            "depth": self.depth,
            "maxStates": self.max_states,
            "roots": self.roots,
            "worlds": self.worlds,
            "edges": self.edges,
            "deepest": self.deepest,
            "budgetHit": self.budget_hit,
            "violations": violations.collect::<Vec<_>>(),
            "exemptions": self.exemptions,
            "gaps": gaps.collect::<Vec<_>>(),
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
