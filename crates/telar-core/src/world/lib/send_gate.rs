use crate::case::ReadScope;
use crate::protocol::{
    CaseId, FactId, MessageKindName, NonEmptyString, ProtocolName, RoleName, SchemaName, StepName,
};
use crate::seat::SeatId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GateError {
    #[error("send gate failed: {message}")]
    Failed { message: String },
    #[error("malformed send gate verdict: {message}")]
    MalformedVerdict { message: String },
    #[error("{message}")]
    PluginRequired { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendSubject {
    Message {
        message: FactId,
        message_kind: MessageKindName,
        origin: Option<SendOrigin>,
    },
    Draft {
        shape: SchemaName,
        variant: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendOrigin {
    Step { step: StepName },
    Seat { seat: SeatId, role: RoleName },
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseSummary {
    pub id: CaseId,
    pub protocol: ProtocolName,
    pub project: Option<String>,
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatSummary {
    pub id: SeatId,
    pub role: RoleName,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendInput {
    pub subject: SendSubject,
    pub case: CaseSummary,
    pub to_role: RoleName,
    pub seat: SeatSummary,
    pub rendered: String,
}

impl SendInput {
    #[must_use]
    pub fn to_hook_args(&self) -> Value {
        let mut root = Map::new();
        root.insert(String::from("subject"), encode_subject(&self.subject));
        root.insert(String::from("case"), encode_case(&self.case));
        root.insert(
            String::from("toRole"),
            Value::String(self.to_role.as_str().to_owned()),
        );
        root.insert(String::from("seat"), encode_seat(&self.seat));
        root.insert(
            String::from("rendered"),
            Value::String(self.rendered.clone()),
        );
        Value::Object(root)
    }
}

fn encode_subject(subject: &SendSubject) -> Value {
    let mut map = Map::new();
    match subject {
        SendSubject::Message {
            message,
            message_kind,
            origin,
        } => {
            map.insert(String::from("_tag"), Value::String(String::from("Message")));
            map.insert(
                String::from("message"),
                Value::String(message.as_str().to_owned()),
            );
            map.insert(
                String::from("messageKind"),
                Value::String(message_kind.as_str().to_owned()),
            );
            if let Some(encoded) = origin.as_ref().and_then(encode_origin) {
                map.insert(String::from("origin"), encoded);
            }
        }
        SendSubject::Draft { shape, variant } => {
            map.insert(String::from("_tag"), Value::String(String::from("Draft")));
            map.insert(
                String::from("shape"),
                Value::String(shape.as_str().to_owned()),
            );
            if let Some(tag) = variant {
                map.insert(String::from("variant"), Value::String(tag.clone()));
            }
        }
    }
    Value::Object(map)
}

fn encode_origin(origin: &SendOrigin) -> Option<Value> {
    let text = |value: &str| Value::String(value.to_owned());
    let mut map = Map::new();
    match origin {
        SendOrigin::Step { step } => {
            map.insert(String::from("_tag"), text("Step"));
            map.insert(String::from("step"), text(step.as_str()));
            Some(Value::Object(map))
        }
        SendOrigin::Seat { seat, role } => {
            map.insert(String::from("_tag"), text("Seat"));
            map.insert(String::from("seat"), text(seat.as_str()));
            map.insert(String::from("role"), text(role.as_str()));
            Some(Value::Object(map))
        }
        SendOrigin::System => None,
    }
}

fn encode_case(case: &CaseSummary) -> Value {
    let mut map = Map::new();
    map.insert(
        String::from("id"),
        Value::String(case.id.as_str().to_owned()),
    );
    map.insert(
        String::from("protocol"),
        Value::String(case.protocol.as_str().to_owned()),
    );
    if let Some(project) = &case.project {
        map.insert(String::from("project"), Value::String(project.clone()));
    }
    if let Some(scope) = &case.scope {
        map.insert(String::from("scope"), Value::String(scope.clone()));
    }
    Value::Object(map)
}

fn encode_seat(seat: &SeatSummary) -> Value {
    let labels_map: Map<String, Value> = seat
        .labels
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    let mut map = Map::new();
    map.insert(
        String::from("id"),
        Value::String(seat.id.as_str().to_owned()),
    );
    map.insert(
        String::from("role"),
        Value::String(seat.role.as_str().to_owned()),
    );
    map.insert(String::from("labels"), Value::Object(labels_map));
    Value::Object(map)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendVerdict {
    Allow,
    Deny { reason: NonEmptyString },
}

impl SendVerdict {
    #[must_use]
    pub fn to_wire_value(&self) -> Value {
        let mut map = Map::new();
        match self {
            Self::Allow => {
                map.insert(String::from("allow"), Value::Bool(true));
            }
            Self::Deny { reason } => {
                map.insert(String::from("allow"), Value::Bool(false));
                map.insert(
                    String::from("reason"),
                    Value::String(reason.as_str().to_owned()),
                );
            }
        }
        Value::Object(map)
    }

    pub fn from_wire_value(value: &Value) -> Result<Self, GateError> {
        let Some(obj) = value.as_object() else {
            return Err(GateError::MalformedVerdict {
                message: String::from("verdict must be a JSON object"),
            });
        };
        let Some(allow) = obj.get("allow").and_then(Value::as_bool) else {
            return Err(GateError::MalformedVerdict {
                message: String::from("verdict requires boolean field `allow`"),
            });
        };
        if allow {
            if obj.len() != 1 {
                return Err(GateError::MalformedVerdict {
                    message: String::from("allow verdict must not carry extra fields"),
                });
            }
            return Ok(Self::Allow);
        }
        if obj.len() != 2 || !obj.contains_key("reason") {
            return Err(GateError::MalformedVerdict {
                message: String::from("deny verdict must contain only `allow` and `reason`"),
            });
        }
        let Some(raw_reason) = obj.get("reason").and_then(Value::as_str) else {
            return Err(GateError::MalformedVerdict {
                message: String::from("deny verdict `reason` must be a string"),
            });
        };
        let reason =
            NonEmptyString::new(raw_reason).map_err(|_empty| GateError::MalformedVerdict {
                message: String::from("deny verdict `reason` must not be empty"),
            })?;
        Ok(Self::Deny { reason })
    }
}

pub trait SendGate {
    fn decide(&mut self, input: &SendInput, read: &ReadScope<'_>)
    -> Result<SendVerdict, GateError>;
}
