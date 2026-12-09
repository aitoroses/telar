use super::cases::parse_since;
use crate::doc::{
    ColumnRole, ScalarColumnRole, SkippedInstance, ViewDoc, ViewMeta, format_view_cmd,
};
use crate::render::suggest;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use telar_core::world::TimestampMs;

type SinceRule = Option<(String, TimestampMs)>;
type ColumnShow = (BTreeMap<String, ColumnRole>, Vec<String>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewFilter {
    pub fields: Vec<String>,
    pub match_patterns: Vec<String>,
    pub since: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewBuildError {
    pub code: &'static str,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Clone)]
pub struct InstanceViewRows {
    pub instance: String,
    pub rows: Vec<Map<String, Value>>,
}

#[derive(Debug, Clone)]
pub struct ViewInputs {
    pub meta: ViewMeta,
    pub args: BTreeMap<String, String>,
    pub instances: Vec<InstanceViewRows>,
    pub multi_instance: bool,
    pub skipped: Vec<SkippedInstance>,
    pub now: TimestampMs,
}

pub fn view(inputs: &ViewInputs, filter: &ViewFilter) -> Result<ViewDoc, ViewBuildError> {
    let (columns, show) = effective_columns_and_show(inputs);
    let pos_args = positional_args(inputs);
    let active_show = resolve_fields(
        (&inputs.meta.name, &pos_args),
        &columns,
        &show,
        &filter.fields,
    )?;
    let patterns = validate_match(&inputs.meta, &filter.match_patterns)?;
    let since_rule = validate_since(
        (&inputs.meta, &pos_args),
        &columns,
        filter.since.as_deref(),
        inputs.now,
    )?;
    let mut rows = collect_rows(inputs, &columns);
    if !patterns.is_empty() {
        rows.retain(|row| row_matches(row, &inputs.meta.match_cols, &patterns));
    }
    if let Some((col, cutoff)) = since_rule {
        rows.retain(|row| row_since(row, &col, cutoff));
    }
    let total = rows.len();
    let limit = filter.limit.unwrap_or(inputs.meta.limit);
    if limit > 0 && rows.len() > limit {
        rows.truncate(limit);
    }
    let count = rows.len();
    Ok(ViewDoc {
        format: ViewDoc::FORMAT,
        view: inputs.meta.name.clone(),
        args: inputs.args.clone(),
        count,
        total,
        limit,
        columns,
        show: active_show,
        rows,
        empty: inputs.meta.empty.clone(),
        next: inputs.meta.next.clone(),
        skipped: inputs.skipped.clone(),
        positional_args: pos_args,
    })
}

fn effective_columns_and_show(inputs: &ViewInputs) -> ColumnShow {
    let mut columns = inputs.meta.columns.clone();
    let mut show = inputs.meta.show.clone();
    if columns.is_empty() {
        derive_fallback_columns(inputs, &mut columns, &mut show);
    }
    if inputs.multi_instance {
        columns
            .entry(String::from("instance"))
            .or_insert(ColumnRole::Scalar(ScalarColumnRole::Id));
        if !show.iter().any(|c| c == "instance") {
            show.insert(0, String::from("instance"));
        }
    }
    (columns, show)
}

const fn fallback_role(value: &Value) -> ColumnRole {
    match value {
        Value::Array(_) | Value::Object(_) => ColumnRole::Scalar(ScalarColumnRole::Json),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            ColumnRole::Scalar(ScalarColumnRole::Text)
        }
    }
}

fn record_fallback_row(
    row: &Map<String, Value>,
    columns: &mut BTreeMap<String, ColumnRole>,
    order: &mut Vec<String>,
) {
    for (key, value) in row {
        let role = fallback_role(value);
        match columns.get_mut(key) {
            None => {
                order.push(key.clone());
                columns.insert(key.clone(), role);
            }
            Some(existing) if role.is_json() => *existing = role,
            Some(_) => {}
        }
    }
}

fn derive_fallback_columns(
    inputs: &ViewInputs,
    columns: &mut BTreeMap<String, ColumnRole>,
    show: &mut Vec<String>,
) {
    let mut order = Vec::new();
    for group in &inputs.instances {
        for row in &group.rows {
            record_fallback_row(row, columns, &mut order);
        }
    }
    if show.is_empty() {
        for key in order {
            if !columns.get(&key).is_some_and(ColumnRole::is_json) {
                show.push(key);
            }
        }
    }
}

fn positional_args(inputs: &ViewInputs) -> Vec<String> {
    inputs
        .meta
        .args
        .iter()
        .filter_map(|arg| inputs.args.get(&arg.name).cloned())
        .collect()
}

fn resolve_fields(
    (view_name, pos_args): (&str, &[String]),
    columns: &BTreeMap<String, ColumnRole>,
    default_show: &[String],
    requested: &[String],
) -> Result<Vec<String>, ViewBuildError> {
    if requested.is_empty() {
        return Ok(default_show.to_vec());
    }
    for field in requested {
        if !columns.contains_key(field) {
            let suggestion = suggest(field, columns.keys().map(String::as_str));
            let fix = suggestion.as_ref().map_or_else(
                || format!("telar query {view_name} --help"),
                |s| format_view_cmd(view_name, &["--fields", s], pos_args),
            );
            let hint = suggestion
                .as_ref()
                .map_or_else(String::new, |s| format!("; did you mean {s:?}?"));
            return Err(ViewBuildError {
                code: "UNKNOWN_FIELD",
                message: format!("view {view_name} has no column {field:?}{hint}"),
                fix,
            });
        }
    }
    Ok(requested.to_vec())
}

fn validate_match(meta: &ViewMeta, patterns: &[String]) -> Result<Vec<String>, ViewBuildError> {
    if patterns.is_empty() {
        return Ok(Vec::new());
    }
    if meta.match_cols.is_empty() {
        return Err(ViewBuildError {
            code: "NO_MATCH_COLUMNS",
            message: format!("view {} declares no match columns", meta.name),
            fix: format!("telar query {} --help", meta.name),
        });
    }
    Ok(patterns.iter().map(|p| p.to_lowercase()).collect())
}

fn validate_since(
    (meta, pos_args): (&ViewMeta, &[String]),
    columns: &BTreeMap<String, ColumnRole>,
    raw: Option<&str>,
    now: TimestampMs,
) -> Result<SinceRule, ViewBuildError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let time_col = meta
        .show
        .iter()
        .find(|c| {
            matches!(
                columns.get(*c),
                Some(ColumnRole::Scalar(ScalarColumnRole::Time))
            )
        })
        .or_else(|| {
            columns
                .iter()
                .find(|(_, role)| matches!(role, ColumnRole::Scalar(ScalarColumnRole::Time)))
                .map(|(col, _)| col)
        })
        .cloned()
        .ok_or_else(|| ViewBuildError {
            code: "NO_TIME_COLUMN",
            message: format!("view {} declares no time column", meta.name),
            fix: format!("telar query {} --help", meta.name),
        })?;
    let cutoff = parse_since(raw, now).ok_or_else(|| ViewBuildError {
        code: "INVALID_SINCE",
        message: format!("invalid --since value {raw:?}"),
        fix: format_view_cmd(&meta.name, &["--since", "1d"], pos_args),
    })?;
    Ok(Some((time_col, cutoff)))
}

fn collect_rows(
    inputs: &ViewInputs,
    columns: &BTreeMap<String, ColumnRole>,
) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    for group in &inputs.instances {
        for raw in &group.rows {
            let mut row = raw.clone();
            if inputs.multi_instance {
                row.insert(
                    String::from("instance"),
                    Value::String(group.instance.clone()),
                );
                qualify_case_cols(&group.instance, columns, &mut row);
            }
            out.push(row);
        }
    }
    out
}

fn qualify_case_cols(
    instance: &str,
    columns: &BTreeMap<String, ColumnRole>,
    row: &mut Map<String, Value>,
) {
    for (col, role) in columns {
        if matches!(role, ColumnRole::Scalar(ScalarColumnRole::Case))
            && let Some(Value::String(id)) = row.get_mut(col)
            && !id.contains('/')
        {
            *id = format!("{instance}/{id}");
        }
    }
}

fn row_matches(row: &Map<String, Value>, match_cols: &[String], patterns: &[String]) -> bool {
    patterns.iter().all(|needle| {
        match_cols.iter().any(|col| {
            row.get(col)
                .and_then(Value::as_str)
                .is_some_and(|text| text.to_lowercase().contains(needle.as_str()))
        })
    })
}

fn row_since(row: &Map<String, Value>, col: &str, cutoff: TimestampMs) -> bool {
    let Some(val) = row.get(col) else {
        return false;
    };
    let at_ms = match val {
        Value::String(s) => s.parse::<Timestamp>().ok().map(Timestamp::as_millisecond),
        Value::Number(_) => i64::deserialize(val).ok(),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    };
    at_ms.is_some_and(|ms| ms >= cutoff.as_i64())
}
