use super::spec::{JudgmentError, JudgmentSpec, KindParts, Rung, validate};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::{canonicalize_json, sha256_hex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgmentProtocol(Value);

impl JudgmentProtocol {
    #[must_use]
    pub const fn as_value(&self) -> &Value {
        &self.0
    }

    pub fn canonical(&self) -> Result<String, JudgmentError> {
        canonicalize_json(&self.0).map_err(|err| JudgmentError::Canonical(err.to_string()))
    }

    pub fn hash(&self) -> Result<String, JudgmentError> {
        self.canonical().map(|form| sha256_hex(&form))
    }

    pub fn install_into(&self, spec: &mut Value) -> Result<(), JudgmentError> {
        for section in ["schemas", "checks", "protocols"] {
            let target = object(spec, section)?;
            if let Some(name) = self
                .entries(section)
                .map(|(k, _)| k)
                .find(|k| target.contains_key(*k))
            {
                return Err(JudgmentError::Collision {
                    section,
                    name: name.clone(),
                });
            }
        }
        let roles = object(spec, "roles")?;
        if let Some((role, _)) = self
            .entries("roles")
            .find(|(role, _)| !roles.contains_key(*role))
        {
            return Err(JudgmentError::UnknownRole(role.clone()));
        }
        for (role, decl) in self.entries("roles") {
            let labels = decl.pointer("/seatLabels/rung").and_then(Value::as_array);
            add_rung_labels(
                object(spec, "roles")?,
                role,
                labels.map_or(&[][..], Vec::as_slice),
            )?;
        }
        for section in ["schemas", "checks", "protocols"] {
            let moved: Vec<_> = self
                .entries(section)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            object(spec, section)?.extend(moved);
        }
        Ok(())
    }

    fn entries(&self, section: &str) -> impl Iterator<Item = (&String, &Value)> {
        self.0
            .get(section)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
    }
}

fn add_rung_labels(
    roles: &mut Map<String, Value>,
    role: &str,
    labels: &[Value],
) -> Result<(), JudgmentError> {
    let declared = roles
        .get_mut(role)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| JudgmentError::UnknownRole(role.to_owned()))?;
    let seat_labels = declared.entry("seatLabels").or_insert_with(|| json!({}));
    let known = object_of(seat_labels, "seatLabels")?
        .entry("rung")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| JudgmentError::Invalid(format!("{role} rung labels are not a list")))?;
    let fresh: Vec<Value> = labels
        .iter()
        .filter(|l| !known.contains(l))
        .cloned()
        .collect();
    known.extend(fresh);
    Ok(())
}

fn object<'a>(
    spec: &'a mut Value,
    section: &str,
) -> Result<&'a mut Map<String, Value>, JudgmentError> {
    spec.get_mut(section)
        .ok_or_else(|| JudgmentError::Invalid(format!("the spec has no {section}")))
        .and_then(|value| object_of(value, section))
}

fn object_of<'a>(
    value: &'a mut Value,
    name: &str,
) -> Result<&'a mut Map<String, Value>, JudgmentError> {
    value
        .as_object_mut()
        .ok_or_else(|| JudgmentError::Invalid(format!("{name} is not an object")))
}

struct Names<'a> {
    spec: &'a JudgmentSpec,
    kind: KindParts,
}

impl JudgmentSpec {
    pub fn generate(&self) -> Result<JudgmentProtocol, JudgmentError> {
        let names = Names {
            kind: validate(self)?,
            spec: self,
        };
        Ok(JudgmentProtocol(json!({
            "schemas": names.schemas(),
            "checks": { names.check(): {
                "input": names.schema("policy-args"),
                "evaluator": self.policy.evaluator
            } },
            "roles": names.roles(),
            "protocols": { self.question.as_str(): names.protocol() }
        })))
    }
}

fn field(schema: Value) -> Value {
    Value::Object(Map::from_iter([(String::from("schema"), schema)]))
}

fn state(label: &str, rung: usize) -> String {
    format!("{label}-{rung}")
}

fn text() -> Value {
    json!({ "kind": "string", "nonEmpty": true })
}

fn reference(name: &str) -> Value {
    json!({ "kind": "ref", "schema": name })
}

impl Names<'_> {
    fn schema(&self, suffix: &str) -> String {
        format!("{}-{suffix}", self.spec.question)
    }

    fn check(&self) -> String {
        format!("{}.policy", self.spec.question)
    }

    fn schemas(&self) -> Value {
        let open = json!({
            "question": field(text()),
            "questionVersion": field(text()),
            "outcomes": field(json!({
                "kind": "array", "nonEmpty": true,
                "item": { "kind": "enum", "values": self.kind.outcomes }
            })),
            "input": field(self.spec.input.clone()),
            "subject": { "schema": text(), "optional": true }
        });
        let mut data = open.clone();
        merge(
            &mut data,
            &json!({
                "inputHash": field(text()),
                "answers": field(json!({ "kind": "array", "item": reference(&self.schema("record")) })),
                "lastRationale": { "schema": self.spec.rationale, "optional": true },
                "settled": { "schema": { "kind": "enum", "values": self.kind.outcomes }, "optional": true },
                "settledRungIndex": {
                    "schema": { "kind": "number", "integer": true, "min": 0 }, "optional": true
                }
            }),
        );
        json!({
            self.schema("open"): { "kind": "struct", "fields": open },
            self.schema("data"): { "kind": "struct", "fields": data },
            self.schema("answer"): { "kind": "struct", "fields": self.answer_fields() },
            self.schema("record"): { "kind": "struct", "fields": self.record_fields() },
            self.schema("policy-args"): { "kind": "struct", "fields": self.policy_fields() }
        })
    }

    fn answer_fields(&self) -> Value {
        let mut fields: Map<String, Value> = self.kind.fields.clone().into_iter().collect();
        fields.insert(
            String::from("cost"),
            field(json!({ "kind": "number", "min": 0 })),
        );
        fields.insert(
            String::from("rationale"),
            field(self.spec.rationale.clone()),
        );
        Value::Object(fields)
    }

    fn record_fields(&self) -> Value {
        let mut fields = json!({
            "question": field(text()),
            "questionVersion": field(text()),
            "inputHash": field(text()),
            "seat": field(text()),
            "rung": field(json!({ "kind": "number", "integer": true, "min": 0 })),
            "cost": field(json!({ "kind": "number", "min": 0 }))
        });
        let recorded = self
            .kind
            .record
            .iter()
            .filter_map(|name| Some((name.clone(), self.kind.fields.get(name)?.clone())));
        if let Some(map) = fields.as_object_mut() {
            map.extend(recorded);
        }
        fields
    }

    fn policy_fields(&self) -> Value {
        json!({
            "answers": field(json!({ "kind": "array", "item": reference(&self.schema("record")) })),
            "params": field(self.spec.policy.params_schema.clone()),
            "rung": field(json!({ "kind": "number", "integer": true, "min": 0 })),
            "rungCount": field(json!({ "kind": "number", "integer": true, "min": 1 })),
            "expect": field(json!({ "kind": "union", "tag": "kind", "variants": {
                "continue": { "kind": "struct", "fields": {} },
                "settle": { "kind": "struct", "fields": {
                    "outcome": field(json!({ "kind": "enum", "values": self.kind.outcomes }))
                } }
            } }))
        })
    }

    fn roles(&self) -> Value {
        let mut labels: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for rung in &self.spec.rungs {
            labels.entry(&rung.role).or_default().insert(&rung.label);
        }
        Value::Object(
            labels
                .into_iter()
                .map(|(role, values)| {
                    (role.to_owned(), json!({ "seatLabels": { "rung": values } }))
                })
                .collect(),
        )
    }

    fn protocol(&self) -> Value {
        let mut states = Vec::new();
        let mut steps = Vec::new();
        for (rung, seat) in self.spec.rungs.iter().enumerate() {
            states.push(state("asking", rung));
            states.push(state("deciding", rung));
            steps.push(self.answer_step(rung, seat));
            steps.extend(self.deciding_steps(rung));
        }
        let settled: Vec<String> = self
            .kind
            .outcomes
            .iter()
            .map(|outcome| format!("settled-{outcome}"))
            .collect();
        states.extend(settled.clone());
        json!({
            "states": states,
            "start": state("asking", 0),
            "final": settled,
            "data": self.schema("data"),
            "openData": self.schema("open"),
            "engineManagedFields": {
                "answers": { "default": [], "allowFromParentEffect": false },
                "inputHash": { "digestOf": "input", "allowFromParentEffect": false }
            },
            "children": [],
            "steps": steps
        })
    }

    fn answer_step(&self, rung: usize, seat: &Rung) -> Value {
        let mut record = json!({
            "question": { "$field": "question" },
            "questionVersion": { "$field": "questionVersion" },
            "inputHash": { "$field": "inputHash" },
            "seat": { "$seat": "id" },
            "rung": { "$literal": rung },
            "cost": { "$answer": "cost" }
        });
        if let Some(map) = record.as_object_mut() {
            for name in &self.kind.record {
                map.insert(name.clone(), json!({ "$answer": name }));
            }
        }
        json!({
            "name": format!("answer-{rung}"),
            "from": state("asking", rung),
            "to": state("deciding", rung),
            "needs": [{
                "kind": "answer",
                "roles": [seat.role],
                "shape": self.schema("answer"),
                "seatLabel": { "key": "rung", "values": [seat.label] }
            }],
            "then": [
                { "kind": "record-data", "mode": "append", "targetField": "answers", "valueMap": record },
                { "kind": "record-data", "mode": "set", "targetField": "lastRationale",
                  "value": { "$answer": "rationale" } }
            ]
        })
    }

    fn policy_need(&self, rung: usize, expect: &Value) -> Value {
        json!({ "kind": "check", "check": self.check(), "args": {
            "answers": { "$field": "answers" },
            "params": { "$literal": self.spec.policy.params },
            "rung": { "$literal": rung },
            "rungCount": { "$literal": self.spec.rungs.len() },
            "expect": { "$literal": expect }
        } })
    }

    fn deciding_steps(&self, rung: usize) -> Vec<Value> {
        let mut steps: Vec<Value> = self
            .kind
            .outcomes
            .iter()
            .map(|outcome| {
                let mut then = vec![
                    json!({ "kind": "record-data", "mode": "set", "targetField": "settled",
                            "value": { "$literal": outcome } }),
                    json!({ "kind": "record-data", "mode": "set", "targetField": "settledRungIndex",
                            "value": { "$literal": rung } }),
                ];
                then.extend(self.spec.outcome_effects.get(outcome).cloned().unwrap_or_default());
                json!({
                    "name": format!("settle-{rung}-{outcome}"),
                    "from": state("deciding", rung),
                    "to": format!("settled-{outcome}"),
                    "needs": [self.policy_need(rung, &json!({ "kind": "settle", "outcome": outcome }))],
                    "then": then
                })
            })
            .collect();
        let next = rung.saturating_add(1);
        if next < self.spec.rungs.len() {
            steps.push(json!({
                "name": format!("continue-{rung}"),
                "from": state("deciding", rung),
                "to": state("asking", next),
                "needs": [self.policy_need(rung, &json!({ "kind": "continue" }))],
                "then": []
            }));
        }
        steps
    }
}

fn merge(target: &mut Value, extra: &Value) {
    if let (Some(into), Some(from)) = (target.as_object_mut(), extra.as_object()) {
        into.extend(from.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
}
