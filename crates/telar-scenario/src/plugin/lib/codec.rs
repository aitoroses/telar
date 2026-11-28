use super::{CheckAnswer, PluginError};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use telar_core::protocol::{
    ExactJson, JsonInteger, NonEmptyString, parse_exact_json, validate_json_schema,
};

const STDIO_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.stdio.v1.schema.json");
static STDIO_SCHEMA: OnceLock<ExactJson> = OnceLock::new();
static CHECK_ANSWER_SCHEMA: OnceLock<ExactJson> = OnceLock::new();

pub fn stdio_schema_value() -> Result<&'static ExactJson, String> {
    if let Some(v) = STDIO_SCHEMA.get() {
        return Ok(v);
    }
    let parsed = parse_exact_json(STDIO_SCHEMA_JSON).map_err(|err| err.to_string())?;
    Ok(STDIO_SCHEMA.get_or_init(|| parsed))
}

fn check_answer_schema() -> Result<&'static ExactJson, String> {
    if let Some(v) = CHECK_ANSWER_SCHEMA.get() {
        return Ok(v);
    }
    let mut doc = stdio_schema_value()?.clone();
    if let ExactJson::Object(root) = &mut doc {
        root.remove("oneOf");
        let target = ExactJson::String(String::from("#/$defs/checkAnswerValue"));
        root.insert(String::from("$ref"), target);
    }
    Ok(CHECK_ANSWER_SCHEMA.get_or_init(|| doc))
}

pub(super) fn decode_check_answer(value: &Value) -> Result<CheckAnswer, String> {
    let exact = parse_exact_json(&value.to_string()).map_err(|err| err.to_string())?;
    let errs = validate_json_schema(check_answer_schema()?, &[], &exact);
    if !errs.is_empty() {
        let joined = errs
            .into_iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!(
            "check answer must match checkAnswerValue (holds must be a boolean, evidence a non-empty string): {joined}"
        ));
    }
    let holds = exact.get("holds").and_then(ExactJson::as_bool) == Some(true);
    let evidence = exact
        .get("evidence")
        .and_then(ExactJson::as_str)
        .map(NonEmptyString::new)
        .transpose()
        .map_err(|err| err.to_string())?;
    Ok(CheckAnswer { holds, evidence })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenDecl {
    Point(String),
    Mode { point: String, mode: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdioFrame {
    Declare {
        v: JsonInteger,
        name: String,
        capabilities: Vec<String>,
        opens: Vec<OpenDecl>,
        fills: Vec<String>,
        wraps: Vec<String>,
    },
    Call {
        id: String,
        point: String,
        args: Option<Value>,
        wrap: Option<bool>,
    },
    Answer {
        id: String,
        value: Value,
    },
    Error {
        id: String,
        code: String,
        message: String,
    },
}

pub fn decode_wire_frame(line: &str) -> Result<StdioFrame, PluginError> {
    let exact = parse_exact_json(line).map_err(|err| PluginError::WireSchema {
        message: err.to_string(),
    })?;
    let schema = stdio_schema_value().map_err(|message| PluginError::WireSchema { message })?;
    let errs = validate_json_schema(schema, &[], &exact);
    if !errs.is_empty() {
        let joined = errs
            .into_iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(PluginError::WireSchema { message: joined });
    }
    project_validated_frame(&exact)
}

pub fn encode_wire_frame(frame: &StdioFrame) -> Result<String, PluginError> {
    let val = frame_to_value(frame);
    serde_json::to_string(&val).map_err(|err| PluginError::WireSchema {
        message: err.to_string(),
    })
}

fn project_validated_frame(exact: &ExactJson) -> Result<StdioFrame, PluginError> {
    let obj = exact.as_object().ok_or_else(|| PluginError::WireSchema {
        message: String::from("frame must be a JSON object"),
    })?;
    match str_at(obj, "type")? {
        "declare" => Ok(StdioFrame::Declare {
            v: obj
                .get("v")
                .and_then(JsonInteger::from_exact)
                .ok_or_else(|| PluginError::WireSchema {
                    message: String::from("missing exact integer field v"),
                })?,
            name: str_at(obj, "name")?.to_owned(),
            capabilities: str_list(obj, "capabilities"),
            opens: project_opens(obj),
            fills: str_list(obj, "fills"),
            wraps: str_list(obj, "wraps"),
        }),
        "call" => Ok(StdioFrame::Call {
            id: str_at(obj, "id")?.to_owned(),
            point: str_at(obj, "point")?.to_owned(),
            args: obj.get("args").map(ExactJson::to_value),
            wrap: obj.get("wrap").and_then(ExactJson::as_bool),
        }),
        "answer" => Ok(StdioFrame::Answer {
            id: str_at(obj, "id")?.to_owned(),
            value: obj.get("value").map_or(Value::Null, ExactJson::to_value),
        }),
        "error" => Ok(StdioFrame::Error {
            id: str_at(obj, "id")?.to_owned(),
            code: str_at(obj, "code")?.to_owned(),
            message: str_at(obj, "message")?.to_owned(),
        }),
        other => Err(PluginError::WireSchema {
            message: format!("unknown frame type {other:?}"),
        }),
    }
}

fn str_at<'a>(obj: &'a BTreeMap<String, ExactJson>, key: &str) -> Result<&'a str, PluginError> {
    obj.get(key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| PluginError::WireSchema {
            message: format!("missing string field {key}"),
        })
}

fn str_list(obj: &BTreeMap<String, ExactJson>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(ExactJson::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(ExactJson::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
}

fn project_opens(obj: &BTreeMap<String, ExactJson>) -> Vec<OpenDecl> {
    let Some(items) = obj.get("opens").and_then(ExactJson::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            if let Some(point) = item.as_str() {
                return Some(OpenDecl::Point(point.to_owned()));
            }
            let map = item.as_object()?;
            let point = map.get("point")?.as_str()?.to_owned();
            let mode = map.get("mode")?.as_str()?.to_owned();
            Some(OpenDecl::Mode { point, mode })
        })
        .collect()
}

fn frame_to_value(frame: &StdioFrame) -> Value {
    let mut map = Map::new();
    match frame {
        StdioFrame::Declare {
            v,
            name,
            capabilities,
            opens,
            fills,
            wraps,
        } => {
            map.insert(String::from("type"), Value::String(String::from("declare")));
            map.insert(String::from("v"), Value::Number(v.as_i64().into()));
            map.insert(String::from("name"), Value::String(name.clone()));
            map.insert(String::from("capabilities"), str_array_val(capabilities));
            map.insert(String::from("opens"), opens_array_val(opens));
            map.insert(String::from("fills"), str_array_val(fills));
            map.insert(String::from("wraps"), str_array_val(wraps));
        }
        StdioFrame::Call {
            id,
            point,
            args,
            wrap,
        } => {
            map.insert(String::from("type"), Value::String(String::from("call")));
            map.insert(String::from("id"), Value::String(id.clone()));
            map.insert(String::from("point"), Value::String(point.clone()));
            if let Some(a) = args {
                map.insert(String::from("args"), a.clone());
            }
            if let Some(w) = wrap {
                map.insert(String::from("wrap"), Value::Bool(*w));
            }
        }
        StdioFrame::Answer { id, value } => {
            map.insert(String::from("type"), Value::String(String::from("answer")));
            map.insert(String::from("id"), Value::String(id.clone()));
            map.insert(String::from("value"), value.clone());
        }
        StdioFrame::Error { id, code, message } => {
            map.insert(String::from("type"), Value::String(String::from("error")));
            map.insert(String::from("id"), Value::String(id.clone()));
            map.insert(String::from("code"), Value::String(code.clone()));
            map.insert(String::from("message"), Value::String(message.clone()));
        }
    }
    Value::Object(map)
}

fn str_array_val(items: &[String]) -> Value {
    Value::Array(items.iter().map(|s| Value::String(s.clone())).collect())
}

fn opens_array_val(items: &[OpenDecl]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|decl| match decl {
                OpenDecl::Point(p) => Value::String(p.clone()),
                OpenDecl::Mode { point, mode } => {
                    let mut m = Map::new();
                    m.insert(String::from("point"), Value::String(point.clone()));
                    m.insert(String::from("mode"), Value::String(mode.clone()));
                    Value::Object(m)
                }
            })
            .collect(),
    )
}
