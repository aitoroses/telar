use super::args::Format;
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use telar_core::case::Refusal;
use telar_powers::process::ExitCode;

pub(super) fn cli_refusal(
    code: &'static str,
    message: impl Into<String>,
    fix: impl Into<String>,
) -> Refusal {
    Refusal::new(code, message.into(), fix.into(), None)
}

pub(super) fn render_refusal(refusal: &Refusal) -> String {
    refusal_object(
        refusal.code(),
        refusal.message(),
        refusal.fix(),
        refusal.guide(),
    )
    .to_string()
}

fn refusal_object(code: &str, message: &str, fix: &str, guide: Option<&str>) -> Value {
    let mut obj = json!({ "code": code, "message": message, "fix": fix });
    if let (Some(map), Some(guide)) = (obj.as_object_mut(), guide) {
        map.insert(String::from("guide"), json!(guide));
    }
    obj
}

pub(super) fn write_refusal(
    out: &mut impl Write,
    refusal: &Refusal,
    format: Format,
) -> io::Result<ExitCode> {
    let obj = refusal_object(
        refusal.code(),
        refusal.message(),
        refusal.fix(),
        refusal.guide(),
    );
    write_object(out, &obj, format)
}

pub(super) fn write_failure(
    out: &mut impl Write,
    failure: &str,
    format: Format,
) -> io::Result<ExitCode> {
    let rendered = |text: &str| {
        serde_json::from_str::<Value>(text)
            .ok()
            .filter(|value| value.get("code").is_some_and(Value::is_string))
    };
    let obj = rendered(failure)
        .or_else(|| failure.lines().last().and_then(rendered))
        .unwrap_or_else(|| plain_failure(failure));
    write_object(out, &obj, format)
}

fn plain_failure(failure: &str) -> Value {
    let coded = failure.split_once(": ").filter(|(code, _)| {
        !code.is_empty() && code.chars().all(|c| c.is_ascii_uppercase() || c == '_')
    });
    let (code, message) = coded.unwrap_or(("CLI_ERROR", failure));
    refusal_object(code, message, "", None)
}

fn write_object(out: &mut impl Write, obj: &Value, format: Format) -> io::Result<ExitCode> {
    if format == Format::Json {
        writeln!(out, "{}", json!({ "error": obj }))?;
        return Ok(ExitCode::from(1));
    }
    let empty = Map::new();
    let map = obj.as_object().unwrap_or(&empty);
    let text = |key: &str| map.get(key).and_then(Value::as_str).unwrap_or_default();
    writeln!(out, "error: {} ({})", text("message"), text("code"))?;
    if !text("fix").is_empty() {
        writeln!(out, "  try: {}", text("fix"))?;
    }
    if !text("guide").is_empty() {
        writeln!(out, "  guide: {}", text("guide"))?;
    }
    Ok(ExitCode::from(1))
}
