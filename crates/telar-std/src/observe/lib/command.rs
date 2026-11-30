use super::{ObserverAnswer, ObserverContext, ObserverError, opt_str, req_str, select_table_entry};
use crate::effects::{ProcessEffectError, ProcessEffectRequest, run_process_effect};
use serde_json::json;
use telar_core::case::CheckOutcome;
use telar_core::protocol::{DataMap, ExactJson, data_map_to_value, parse_exact_json};
use telar_core::trail::CheckEvidence;

pub(super) fn observe(
    params: &DataMap,
    check_id: &str,
    check_args: &DataMap,
    ctx: &ObserverContext<'_>,
) -> Result<ObserverAnswer, ObserverError> {
    let exec = ctx.command.ok_or_else(|| ObserverError::Transport {
        code: "PROCESS_UNAVAILABLE",
        detail: String::from("command observer requires a process executor"),
    })?;
    let entry = select_entry(params, check_args)?;
    let executable = req_str(entry, "executable")?.to_owned();
    let args = parse_args(entry)?;
    let cwd = opt_str(entry, "cwd")
        .or_else(|| opt_str(params, "cwd"))
        .or(ctx.default_cwd)
        .map(ToOwned::to_owned);
    let stdin = json!({
        "check": check_id,
        "args": data_map_to_value(check_args),
    })
    .to_string();
    let req = ProcessEffectRequest {
        executable,
        args,
        cwd,
        stdin: Some(stdin),
    };
    let out = run_process_effect(exec, &req).map_err(map_process_err)?;
    if out.exit_code != 0 {
        return Err(ObserverError::CommandFailed {
            exit_code: out.exit_code,
            stderr: out.stderr.trim().to_owned(),
        });
    }
    parse_command_reply(&out.stdout)
}

fn select_entry<'a>(
    params: &'a DataMap,
    check_args: &DataMap,
) -> Result<&'a DataMap, ObserverError> {
    if let Some(entry) = select_table_entry(params, check_args, "byRepo", "repo")? {
        return Ok(entry);
    }
    if let Some(entry) = select_table_entry(params, check_args, "byProject", "project")? {
        return Ok(entry);
    }
    Ok(params)
}

fn parse_args(entry: &DataMap) -> Result<Vec<String>, ObserverError> {
    let Some(raw) = entry.get("args") else {
        return Ok(Vec::new());
    };
    let arr = raw.as_array().ok_or_else(|| ObserverError::InvalidParams {
        detail: String::from("field \"args\" must be an array of strings"),
    })?;
    arr.iter()
        .map(|item| {
            item.as_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| ObserverError::InvalidParams {
                    detail: String::from("field \"args\" must contain only strings"),
                })
        })
        .collect()
}

fn parse_command_reply(stdout: &str) -> Result<ObserverAnswer, ObserverError> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(ObserverAnswer::pending());
    }
    let parsed = parse_exact_json(trimmed).map_err(|err| ObserverError::InvalidResponse {
        detail: format!("invalid observer JSON: {err}"),
    })?;
    let ok = match parsed.get("ok") {
        Some(ExactJson::Bool(ok)) => Some(*ok),
        Some(ExactJson::Null) | None => None,
        Some(_) => {
            return Err(ObserverError::InvalidResponse {
                detail: String::from("observer reply \"ok\" must be boolean or null"),
            });
        }
    };
    let Some(ok_val) = ok else {
        return Ok(ObserverAnswer::pending());
    };
    let evidence = match parsed.get("evidence") {
        None | Some(ExactJson::Null) => CheckEvidence::default(),
        Some(raw) => {
            CheckEvidence::from_exact_json(raw).map_err(|err| ObserverError::InvalidResponse {
                detail: format!("invalid observer evidence: {err}"),
            })?
        }
    };
    let outcome = if ok_val {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed
    };
    Ok(ObserverAnswer::decided(outcome, evidence))
}

fn map_process_err(err: ProcessEffectError) -> ObserverError {
    match err {
        ProcessEffectError::InvalidExecutable { value } => ObserverError::InvalidParams {
            detail: format!("invalid executable {value:?}"),
        },
        ProcessEffectError::Refused { detail, .. } => ObserverError::GrantRefused { detail },
        ProcessEffectError::Failed { detail } => ObserverError::Transport {
            code: "PROCESS_EFFECT_FAILED",
            detail,
        },
    }
}
