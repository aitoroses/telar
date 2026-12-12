use super::config::ProfileConfig;
use super::home::{SeatRootPaths, same_dir};
use super::host_runner::{current_telar_bin, granted_process};
use super::runner_impl::{RunnerRegistry, now_utc_ms};
use core::time::Duration;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use telar_core::case::Engine;
use telar_core::protocol::{
    CaseId, ExactJson, NonEmptyString, data_map_to_value, parse_exact_json,
};
use telar_core::trail::{ReadingsScope, TrailStore, Work, WorkEvidence, WorkOutcome};
use telar_core::world::{Clock, TimestampMs};
use telar_powers::process::{CallDeadline, GrantedStdioProcess, LinePoll, StdioRequest};
use telar_std::host::{RunnerReport, RunnerState, SeatRef, format_utc_iso};

const ASK_POLL_STEP: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AcpTurnOutcome {
    Done,
    Asked,
    Cancelled,
    Limited {
        retry_after_ms: Option<i64>,
        reason: String,
    },
    Failed {
        reason: String,
    },
}

pub(super) trait AcpTurnHooks {
    fn on_before_spawn(&mut self) -> Result<(), String>;
    fn on_spawn_failed(&mut self) -> Result<(), String>;
    fn on_spawn(&mut self, pgid: u32) -> Result<(), String>;
    fn on_group_gone(&mut self) -> Result<(), String>;
    fn on_session(&mut self, sid: &str) -> Result<(), String>;
    fn poll_ask(&mut self) -> Result<Option<String>, String>;
    fn poll_cancel(&mut self) -> Result<bool, String>;
}

struct AcpState {
    session: Option<String>,
    model: Option<String>,
    text: String,
    asked: Option<String>,
    cancelled: bool,
}

struct AcpFailure {
    message: String,
    rpc_error: Option<Value>,
}

impl AcpFailure {
    const fn msg(message: String) -> Self {
        Self {
            message,
            rpc_error: None,
        }
    }
}
pub(super) type PreparedTurn = (Value, StdioRequest, Duration, String);
pub(super) type TurnResult = (RunnerReport, AcpTurnOutcome);
pub(super) type PreparedSharedCaches = BTreeMap<String, PathBuf>;
pub(super) type StartInputs<'a> = (
    Option<&'a str>,
    &'a str,
    &'a SeatRootPaths,
    &'a PreparedSharedCaches,
    u64,
);
pub(super) type AcpRunOut = (String, String, Value);

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct StartSpec {
    executable: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    prompt_prefix: Option<String>,
}

fn jstr<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub(super) fn prepare_acp_turn<S: TrailStore, C: Clock>(
    (reg, eng): (&RunnerRegistry<'_>, &Engine<S, C>),
    (seat, prof): (&SeatRef, &ProfileConfig),
    (sref, prompt, seat_root, shared_caches, timeout_ms): StartInputs<'_>,
) -> Result<PreparedTurn, String> {
    let pv = json!({ "runtime": prof.runtime, "account": prof.account, "cfg": data_map_to_value(&prof.cfg) });
    let ws = seat_root.work.as_path();
    let args = json!({ "runtime": prof.runtime, "session": sref.unwrap_or("new"), "profile": pv, "workspace": ws.display().to_string(), "prompt": prompt, "seat": seat });
    let raw = reg.call_runtime(eng, &seat.seat, "runtime:start", args)?;
    let mut s: StartSpec = serde_json::from_value(raw).map_err(|e| format!("start: {e}"))?;
    if s.executable.is_empty() {
        return Err(String::from("runtime:start missing executable"));
    }
    apply_seat_root_env(&mut s.env, seat_root, shared_caches);
    apply_telar_env(&mut s.env, seat)?;
    let cwd = s
        .cwd
        .filter(|x| !x.is_empty())
        .map_or_else(|| ws.to_path_buf(), PathBuf::from);
    let dl = Duration::from_millis(s.timeout_ms.unwrap_or(timeout_ms));
    let env = s.env.into_iter().collect();
    let req = StdioRequest {
        executable: s.executable,
        args: s.args,
        env,
        cwd: Some(cwd),
    };
    let effective_prompt = s
        .prompt_prefix
        .as_deref()
        .map(|p| p.trim_end_matches('\n'))
        .filter(|p| !p.trim().is_empty())
        .map_or_else(
            || prompt.to_owned(),
            |prefix| format!("{prefix}\n\n{prompt}"),
        );
    Ok((pv, req, dl, effective_prompt))
}

fn apply_telar_env(env: &mut BTreeMap<String, String>, seat: &SeatRef) -> Result<(), String> {
    let telar_bin = current_telar_bin()?;
    let sid = format!("{}/{}", seat.installation, seat.seat);
    env.insert(String::from("TELAR_SEAT"), sid);
    env.insert(String::from("TELAR_BIN"), telar_bin.clone());
    ensure_telar_on_path(env, Path::new(&telar_bin));
    Ok(())
}

fn ensure_telar_on_path(env: &mut BTreeMap<String, String>, telar_bin: &Path) {
    let custom = match env.get("PATH") {
        Some(raw) if raw.is_empty() => {
            env.remove("PATH");
            None
        }
        Some(raw) => Some(OsString::from(raw)),
        None => None,
    };
    let Some(bin_dir) = telar_bin.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return;
    };
    let existing = custom.or_else(|| env::var_os("PATH"));
    let mut dirs: Vec<PathBuf> = existing
        .as_deref()
        .map_or_else(Vec::new, |p| env::split_paths(p).collect());
    if dirs.iter().any(|d| d == bin_dir) {
        return;
    }
    dirs.insert(0, bin_dir.to_path_buf());
    if let Ok(joined) = env::join_paths(dirs)
        && let Ok(text) = joined.into_string()
    {
        env.insert(String::from("PATH"), text);
    }
}

fn apply_seat_root_env(
    env: &mut BTreeMap<String, String>,
    seat_root: &SeatRootPaths,
    shared_caches: &PreparedSharedCaches,
) {
    let tmp = seat_root.tmp.display().to_string();
    for key in ["TMPDIR", "TEMP", "TMP"] {
        env.insert(String::from(key), tmp.clone());
    }
    let cache = env
        .get("XDG_CACHE_HOME")
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| resolve_declared_shared_cache(raw, shared_caches))
        .unwrap_or(&seat_root.cache);
    env.insert(String::from("XDG_CACHE_HOME"), cache.display().to_string());
}

fn resolve_declared_shared_cache<'a>(
    raw: &str,
    shared_caches: &'a PreparedSharedCaches,
) -> Option<&'a PathBuf> {
    let requested = Path::new(raw);
    shared_caches
        .values()
        .find(|declared| requested == declared.as_path() || same_dir(requested, declared))
}

pub(super) fn run_acp_turn(
    (pv, req, timeout): (&Value, &StdioRequest, Duration),
    (sref, prompt): (Option<&str>, &str),
    hooks: &mut dyn AcpTurnHooks,
) -> Result<AcpRunOut, String> {
    let started_at = format_utc_iso(now_utc_ms()?);
    let mut st = AcpState {
        session: sref.map(ToOwned::to_owned),
        model: None,
        text: String::new(),
        asked: None,
        cancelled: false,
    };
    let res = drive_acp(req, timeout, prompt, &mut st, hooks);
    if st.asked.is_none()
        && let Ok(Some(q)) = hooks.poll_ask()
    {
        st.asked = Some(q);
    }
    let ended_at = format_utc_iso(now_utc_ms()?);
    let err_msg = res.as_ref().err().map(|e| e.message.as_str());
    let rpc_err = res.as_ref().err().and_then(|e| e.rpc_error.as_ref());
    let payload = json!({
        "runtime": pv.get("runtime"),
        "profile": pv,
        "session": st.session,
        "text": st.text,
        "currentModel": st.model,
        "asked": st.asked,
        "cancelled": st.cancelled,
        "promptResult": res.as_ref().ok(),
        "error": err_msg,
        "rpcError": rpc_err,
    });
    Ok((started_at, ended_at, payload))
}

fn drive_acp(
    req: &StdioRequest,
    timeout: Duration,
    prompt: &str,
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<Value, AcpFailure> {
    let pw = granted_process(&req.executable, &req.args).map_err(AcpFailure::msg)?;
    hooks.on_before_spawn().map_err(AcpFailure::msg)?;
    let mut p = match pw.spawn_stdio_with(req) {
        Ok(p) => p,
        Err(e) => {
            drop(hooks.on_spawn_failed());
            return Err(AcpFailure::msg(format!("ACP_SPAWN_ERROR: {e}")));
        }
    };
    let spawn_err = p.pgid().map_or_else(
        || Some(String::from("ACP_SPAWN_ERROR: missing child group id")),
        |pgid| hooks.on_spawn(pgid).err(),
    );
    let res = spawn_err.map_or_else(
        || drive_acp_session(&mut p, (req, timeout, prompt), st, hooks),
        |err| Err(AcpFailure::msg(err)),
    );
    let group_gone = p.shutdown_group(Duration::from_secs(5));
    if group_gone {
        if let Err(err) = hooks.on_group_gone() {
            return Err(AcpFailure::msg(err));
        }
        return res;
    }
    Err(AcpFailure::msg(String::from(
        "ACP_GROUP_ALIVE: live shutdown did not confirm group exit",
    )))
}

fn drive_acp_session(
    p: &mut GrantedStdioProcess,
    (req, timeout, prompt): (&StdioRequest, Duration, &str),
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<Value, AcpFailure> {
    let dl = CallDeadline::start(timeout);
    let init = json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false }, "clientInfo": { "name": "telar", "version": env!("CARGO_PKG_VERSION") } });
    drop(rpc(p, dl, (1, "initialize", &init), None)?);
    let cwd = req
        .cwd
        .as_deref()
        .map_or_else(String::new, |d| d.display().to_string());
    let (m, sp) = st.session.as_ref().map_or_else(
        || ("session/new", json!({ "cwd": cwd, "mcpServers": [] })),
        |id| {
            (
                "session/load",
                json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] }),
            )
        },
    );
    let sr = rpc(p, dl, (2, m, &sp), None)?;
    st.model = jstr(&sr, "/models/currentModelId").map(ToOwned::to_owned);
    if st.session.is_none() {
        let id = jstr(&sr, "/sessionId").ok_or_else(|| {
            AcpFailure::msg(String::from("ACP_PROTOCOL_ERROR: missing sessionId"))
        })?;
        st.session = Some(id.to_owned());
        hooks.on_session(id).map_err(AcpFailure::msg)?;
    }
    let sid = st.session.as_deref().unwrap_or_default();
    let pq = json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": prompt }] });
    let mut prompt_ctx = PromptWatch {
        session_id: sid,
        text: &mut st.text,
        asked: &mut st.asked,
        cancelled: &mut st.cancelled,
        hooks,
        cancel_sent: false,
    };
    rpc(p, dl, (3, "session/prompt", &pq), Some(&mut prompt_ctx))
}

struct PromptWatch<'a> {
    session_id: &'a str,
    text: &'a mut String,
    asked: &'a mut Option<String>,
    cancelled: &'a mut bool,
    hooks: &'a mut dyn AcpTurnHooks,
    cancel_sent: bool,
}

fn maybe_cancel_turn(
    p: &mut GrantedStdioProcess,
    dl: CallDeadline,
    watch: &mut PromptWatch<'_>,
) -> Result<(), String> {
    if watch.cancel_sent {
        return Ok(());
    }
    let asked = watch.hooks.poll_ask()?;
    let cancelled = asked.is_none() && watch.hooks.poll_cancel()?;
    if asked.is_some() || cancelled {
        *watch.asked = asked;
        *watch.cancelled = cancelled;
        let note = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": watch.session_id },
        })
        .to_string();
        p.write_line_before(&note, dl)
            .map_err(|e| format!("ACP_IO_ERROR: {e}"))?;
        watch.cancel_sent = true;
    }
    Ok(())
}

fn next_rpc_line(
    p: &mut GrantedStdioProcess,
    dl: CallDeadline,
    watch: Option<&mut PromptWatch<'_>>,
) -> Result<Option<String>, String> {
    let io = |e| format!("ACP_IO_ERROR: {e}");
    let Some(w) = watch else {
        return p.read_line_before(dl).map_err(io);
    };
    loop {
        maybe_cancel_turn(p, dl, w)?;
        match p.poll_line_before(ASK_POLL_STEP, dl).map_err(io)? {
            LinePoll::Line(line) => return Ok(Some(line)),
            LinePoll::Eof => return Ok(None),
            LinePoll::Pending => {}
        }
    }
}

fn format_rpc_failure(e: &Value) -> AcpFailure {
    let code = e
        .get("code")
        .and_then(Value::as_number)
        .map(ToString::to_string);
    let msg_text = jstr(e, "/message").unwrap_or("rpc");
    let retry = jstr(e, "/data/retryAfter")
        .or_else(|| jstr(e, "/data/retry_after"))
        .or_else(|| jstr(e, "/retryAfter"))
        .or_else(|| jstr(e, "/retry_after"));
    let prefix = code.map_or_else(
        || String::from("ACP_RPC_ERROR"),
        |c| format!("ACP_RPC_ERROR[{c}]"),
    );
    let message = retry.map_or_else(
        || format!("{prefix}: {msg_text}"),
        |ra| format!("{prefix}: {msg_text} (retryAfter: {ra})"),
    );
    AcpFailure {
        message,
        rpc_error: Some(e.clone()),
    }
}

fn rpc(
    p: &mut GrantedStdioProcess,
    dl: CallDeadline,
    (id, m, params): (u64, &str, &Value),
    mut watch: Option<&mut PromptWatch<'_>>,
) -> Result<Value, AcpFailure> {
    let io = |e| AcpFailure::msg(format!("ACP_IO_ERROR: {e}"));
    let f = json!({ "jsonrpc": "2.0", "id": id, "method": m, "params": params }).to_string();
    p.write_line_before(&f, dl).map_err(io)?;
    let want = json!(id);
    while let Some(line) = next_rpc_line(p, dl, watch.as_deref_mut()).map_err(AcpFailure::msg)? {
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let (Some(rid), Some(rm)) = (msg.get("id"), jstr(&msg, "/method")) {
            let reply = server_reply(rid, rm, msg.get("params")).to_string();
            p.write_line_before(&reply, dl).map_err(io)?;
        } else if msg.get("id") == Some(&want) {
            if let Some(e) = msg.get("error") {
                return Err(format_rpc_failure(e));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        } else if let Some(w) = watch.as_deref_mut()
            && jstr(&msg, "/method") == Some("session/update")
            && jstr(&msg, "/params/update/sessionUpdate") == Some("agent_message_chunk")
            && let Some(chunk) = jstr(&msg, "/params/update/content/text")
        {
            w.text.push_str(chunk);
        }
    }
    Err(AcpFailure::msg(format!(
        "ACP_EOF: child exited waiting for {m}"
    )))
}

fn server_reply(rid: &Value, method: &str, params: Option<&Value>) -> Value {
    if method != "session/request_permission" {
        return json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": -32601, "message": method } });
    }
    let opts = params.and_then(|p| p.get("options")?.as_array());
    let pick = opts.and_then(|l| {
        l.iter()
            .find(|o| jstr(o, "/kind") == Some("allow_once"))
            .or_else(|| l.first())
    });
    let out = pick.and_then(|o| jstr(o, "/optionId")).map_or_else(
        || json!({ "outcome": "cancelled" }),
        |x| json!({ "outcome": "selected", "optionId": x }),
    );
    json!({ "jsonrpc": "2.0", "id": rid, "result": { "outcome": out } })
}

struct ResolvedOutcome<'a> {
    val: Value,
    outcome: WorkOutcome,
    asked: Option<&'a str>,
}

fn resolve_acp_outcome<'a, S: TrailStore, C: Clock>(
    (reg, eng): (&RunnerRegistry<'_>, &Engine<S, C>),
    seat: &str,
    payload: &'a Value,
) -> Result<ResolvedOutcome<'a>, String> {
    let asked = jstr(payload, "/asked");
    let cancelled = payload.get("cancelled") == Some(&Value::Bool(true));
    let val = match reg.call_runtime(eng, seat, "runtime:outcome", payload.clone()) {
        Ok(v) => v,
        Err(_) if asked.is_some() || cancelled => Value::Null,
        Err(e) => return Err(e),
    };
    let outcome = if asked.is_some() {
        WorkOutcome::Asked
    } else if cancelled {
        WorkOutcome::Cancelled
    } else {
        jstr(&val, "/kind")
            .and_then(WorkOutcome::parse)
            .unwrap_or(WorkOutcome::Failed)
    };
    Ok(ResolvedOutcome {
        val,
        outcome,
        asked,
    })
}

fn parse_turn_outcome(val: &Value, outcome: WorkOutcome) -> AcpTurnOutcome {
    match outcome {
        WorkOutcome::Done => AcpTurnOutcome::Done,
        WorkOutcome::Asked => AcpTurnOutcome::Asked,
        WorkOutcome::Cancelled => AcpTurnOutcome::Cancelled,
        WorkOutcome::Limited => AcpTurnOutcome::Limited {
            retry_after_ms: jstr(val, "/retryAfter")
                .and_then(|raw| TimestampMs::parse_iso_utc(raw).ok())
                .map(TimestampMs::as_i64),
            reason: jstr(val, "/reason").unwrap_or("limited").to_owned(),
        },
        WorkOutcome::Failed => AcpTurnOutcome::Failed {
            reason: jstr(val, "/reason").unwrap_or("failed").to_owned(),
        },
    }
}

pub(super) fn finish_acp_turn<S: TrailStore, C: Clock>(
    (reg, eng): (&RunnerRegistry<'_>, &Engine<S, C>),
    (seat, prof): (&str, &ProfileConfig),
    (woken, next_turn): (&[CaseId], u64),
    (started_at, ended_at, payload): &AcpRunOut,
) -> Result<TurnResult, String> {
    let ResolvedOutcome {
        val,
        outcome,
        asked,
    } = resolve_acp_outcome((reg, eng), seat, payload)?;
    let sess = jstr(&val, "/session").or_else(|| jstr(payload, "/session"));
    let ne = |s: &str| NonEmptyString::new(s).map_err(|e| format!("HOST_ERROR: {e}"));
    let work = Work {
        id: ne(&format!("{}:turn-{next_turn}", sess.unwrap_or(seat)))?,
        started_at: ne(started_at)?,
        ended_at: ne(ended_at)?,
        evidence: build_evidence(&val),
        cases: woken.to_vec(),
        outcome: Some(outcome),
        profile: Some(ne(&prof.key())?),
        session: sess.and_then(|s| NonEmptyString::new(s).ok()),
    };
    let last_reply = jstr(&val, "/text")
        .or_else(|| jstr(&val, "/question"))
        .or(asked)
        .or_else(|| jstr(payload, "/text"))
        .map(ToOwned::to_owned);
    let turn_outcome = parse_turn_outcome(&val, outcome);
    let mut holder = BTreeMap::from([
        (String::from("runtime"), prof.runtime.clone()),
        (String::from("account"), prof.account.clone()),
    ]);
    let cfg_m = prof.cfg.get("model").and_then(ExactJson::as_str);
    if let Some(m) = jstr(payload, "/currentModel").or(cfg_m) {
        holder.insert(String::from("model"), m.to_owned());
    }
    let rep = RunnerReport {
        runner_ref: sess.unwrap_or_default().to_owned(),
        state: RunnerState::Idle,
        holder,
        identity: None,
        work: vec![work],
        answers: Vec::new(),
        last_reply,
    };
    Ok((rep, turn_outcome))
}

pub(super) fn build_evidence(val: &Value) -> Option<WorkEvidence> {
    let ex = parse_exact_json(&val.to_string()).ok()?;
    let mut readings = BTreeMap::new();
    let u = ex.get("usage");
    for (k, v) in [
        ("tokens.input", u.and_then(|m| m.get("input"))),
        ("tokens.output", u.and_then(|m| m.get("output"))),
        ("tokens.cacheRead", u.and_then(|m| m.get("cacheRead"))),
        ("tokens.cacheWrite", u.and_then(|m| m.get("cacheWrite"))),
        ("tokens.thought", u.and_then(|m| m.get("thought"))),
        ("usd", ex.get("costUsd")),
    ] {
        if let Some(ExactJson::Number(n)) = v
            && let Ok(key) = NonEmptyString::new(k)
        {
            readings.insert(key, n.clone());
        }
    }
    WorkEvidence {
        readings,
        readings_scope: Some(ReadingsScope::Work),
        ..WorkEvidence::default()
    }
    .into_non_empty()
}
