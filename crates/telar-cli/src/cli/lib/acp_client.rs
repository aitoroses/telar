use super::config::ProfileConfig;
use super::home::{SeatRootPaths, same_dir};
use super::host_runner::{current_telar_bin, granted_process};
use super::release::{RELEASE_CACHE_ENV, release_cache_dir};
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
use telar_core::seat::SeatId;
use telar_core::trail::{ReadingsScope, TrailStore, Work, WorkEvidence, WorkOutcome};
use telar_core::world::{Clock, TimestampMs};
use telar_powers::process::{GrantedStdioProcess, GroupExit, LinePoll, LiveGroup, StdioRequest};
use telar_std::host::{RunnerReport, RunnerState, SeatRef, format_utc_iso};

const CANCEL_POLL_STEP: Duration = Duration::from_millis(25);
const CLOSE_WAIT: Duration = Duration::from_secs(5);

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
    fn interviewing(&self) -> bool {
        false
    }
    fn on_before_spawn(&mut self) -> Result<(), String>;
    fn on_spawn_failed(&mut self) -> Result<(), String>;
    fn on_spawn(&mut self, group: &LiveGroup) -> Result<(), String>;
    fn on_group_gone(&mut self) -> Result<(), String>;
    fn defer_group_gone(&mut self, _pgid: u32, _err: &str) -> bool {
        false
    }
    fn on_session(&mut self, sid: &str) -> Result<(), String>;
    fn before_prompt(&mut self, session: &str) -> Result<(), String>;
    fn expected_session(&self) -> Option<&str> {
        None
    }
    fn on_prompt_dispatch(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn on_prompt_end(&mut self) {}
    fn cancel_requested(&self) -> bool;
    fn on_cancel_sent(&mut self) {}
    fn take_open(&mut self) -> Option<OpenAdapter> {
        None
    }
    fn keep_open(&mut self, open: OpenAdapter) -> Option<OpenAdapter> {
        Some(open)
    }
}

pub(super) struct OpenAdapter {
    process: GrantedStdioProcess,
    group: LiveGroup,
    session: String,
    model: Option<String>,
    next_id: u64,
}

impl OpenAdapter {
    pub(super) const fn group(&self) -> &LiveGroup {
        &self.group
    }

    pub(super) fn session(&self) -> &str {
        &self.session
    }

    pub(super) fn close(self) -> Option<GroupExit> {
        if self.group.exit().is_none() {
            drop(self.process.close_stdin_and_wait_timeout(CLOSE_WAIT));
        }
        self.group.exit()
    }

    const fn next_rpc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        id
    }
}

struct AcpState {
    session: Option<String>,
    model: Option<String>,
    text: String,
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
    (seat, prof, debts): (&SeatRef, &ProfileConfig, &[ExactJson]),
    (sref, prompt, seat_root, shared_caches, timeout_ms): StartInputs<'_>,
) -> Result<PreparedTurn, String> {
    let pv = json!({ "runtime": prof.runtime, "account": prof.account, "cfg": data_map_to_value(&prof.cfg) });
    let ws = seat_root.work.as_path();
    let debts = Value::Array(debts.iter().map(ExactJson::to_value).collect());
    let args = json!({ "runtime": prof.runtime, "session": sref.unwrap_or("new"), "profile": pv, "workspace": ws.display().to_string(), "prompt": prompt, "seat": seat, "debts": debts });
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
    if let Ok(releases) = release_cache_dir() {
        env.insert(
            String::from(RELEASE_CACHE_ENV),
            releases.display().to_string(),
        );
    }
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
    (pv, req): (&Value, &StdioRequest),
    (sref, prompt): (Option<&str>, Option<&str>),
    hooks: &mut dyn AcpTurnHooks,
) -> Result<AcpRunOut, String> {
    let started_at = format_utc_iso(now_utc_ms()?);
    let mut st = AcpState {
        session: sref.map(ToOwned::to_owned),
        model: None,
        text: String::new(),
    };
    let res = drive_acp(req, prompt, &mut st, hooks);
    let ended_at = format_utc_iso(now_utc_ms()?);
    let err_msg = res.as_ref().err().map(|e| e.message.as_str());
    let rpc_err = res.as_ref().err().and_then(|e| e.rpc_error.as_ref());
    let payload = json!({
        "runtime": pv.get("runtime"),
        "profile": pv,
        "session": st.session,
        "text": st.text,
        "currentModel": st.model,
        "promptResult": res.as_ref().ok(),
        "error": err_msg,
        "rpcError": rpc_err,
    });
    Ok((started_at, ended_at, payload))
}

fn drive_acp(
    req: &StdioRequest,
    prompt: Option<&str>,
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<Value, AcpFailure> {
    let mut open = match hooks.take_open() {
        Some(open) => {
            if let Some(expected) = hooks.expected_session()
                && open.session != expected
            {
                let err = AcpFailure::msg(String::from(
                    "ACP_SESSION_MISMATCH: live adapter session does not match bound session",
                ));
                return Err(close_acp(open, hooks).err().unwrap_or(err));
            }
            open
        }
        None => open_acp(req, st, hooks)?,
    };
    (st.session, st.model) = (Some(open.session.clone()), open.model.clone());
    let res = prompt.map_or(Ok(Value::Null), |text| {
        hooks
            .before_prompt(&open.session)
            .map_err(AcpFailure::msg)?;
        prompt_acp(&mut open, text, st, hooks)
    });
    let unkept = if res.is_ok() && !hooks.cancel_requested() {
        hooks.keep_open(open)
    } else {
        Some(open)
    };
    match unkept {
        Some(open) if prompt.is_some() && res.is_ok() => {
            close_acp_after_prompt(open, hooks).and(res)
        }
        Some(open) => close_acp(open, hooks).and(res),
        None => res,
    }
}

fn open_acp(
    req: &StdioRequest,
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<OpenAdapter, AcpFailure> {
    let pw = granted_process(&req.executable, &req.args).map_err(AcpFailure::msg)?;
    hooks.on_before_spawn().map_err(AcpFailure::msg)?;
    let process = match pw.spawn_stdio_with(req) {
        Ok(p) => p,
        Err(e) => {
            drop(hooks.on_spawn_failed());
            return Err(AcpFailure::msg(format!("ACP_SPAWN_ERROR: {e}")));
        }
    };
    let group = process.group_handle();
    let mut open = OpenAdapter {
        process,
        group,
        session: String::new(),
        model: None,
        next_id: 1,
    };
    let started = hooks
        .on_spawn(&open.group)
        .map_err(AcpFailure::msg)
        .and_then(|()| start_session(&mut open, req, st, hooks));
    match started {
        Ok(()) => Ok(open),
        Err(e) => Err(close_acp(open, hooks).err().unwrap_or(e)),
    }
}

fn close_acp(open: OpenAdapter, hooks: &mut dyn AcpTurnHooks) -> Result<(), AcpFailure> {
    match open.close() {
        Some(GroupExit::Gone) => hooks.on_group_gone().map_err(AcpFailure::msg),
        Some(GroupExit::Unproven) | None => Err(AcpFailure::msg(String::from(
            "ACP_GROUP_ALIVE: live shutdown did not confirm group exit",
        ))),
    }
}

fn close_acp_after_prompt(
    open: OpenAdapter,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<(), AcpFailure> {
    if hooks.interviewing() {
        return match open.process.close_stdin_and_wait_timeout(CLOSE_WAIT) {
            Ok(exit) if exit.group_gone() && exit.exit_code() == 0 => Ok(()),
            _ => Err(AcpFailure::msg(
                "interview client did not exit cleanly".into(),
            )),
        };
    }
    let pgid = open.group().pgid();
    match open.close() {
        Some(GroupExit::Gone) => match hooks.on_group_gone() {
            Ok(()) => Ok(()),
            Err(err) if hooks.defer_group_gone(pgid, &err) => Ok(()),
            Err(err) => Err(AcpFailure::msg(err)),
        },
        Some(GroupExit::Unproven) | None => Err(AcpFailure::msg(String::from(
            "ACP_GROUP_ALIVE: live shutdown did not confirm group exit",
        ))),
    }
}

fn initialize_acp(open: &mut OpenAdapter, w: &mut PromptWatch<'_>) -> Result<(), AcpFailure> {
    let init = json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false }, "clientInfo": { "name": "telar", "version": env!("CARGO_PKG_VERSION") } });
    let id = open.next_rpc_id();
    let capabilities = rpc(&mut open.process, (id, "initialize", &init), w)?;
    if w.hooks.interviewing()
        && capabilities
            .pointer("/agentCapabilities/loadSession")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(AcpFailure::msg("ACP session loading unavailable".into()));
    }
    Ok(())
}

fn start_session(
    open: &mut OpenAdapter,
    req: &StdioRequest,
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<(), AcpFailure> {
    let mut w = PromptWatch {
        session_id: None,
        text: &mut st.text,
        hooks,
    };
    initialize_acp(open, &mut w)?;
    let cwd = req
        .cwd
        .as_deref()
        .map_or_else(String::new, |d| d.display().to_string());
    if let Some(expected) = w.hooks.expected_session()
        && (expected.is_empty() || st.session.as_deref() != Some(expected))
    {
        return Err(AcpFailure::msg(String::from(
            "ACP_SESSION_MISMATCH: bound submit requires an existing session",
        )));
    }
    let (m, sp) = st.session.as_ref().map_or_else(
        || ("session/new", json!({ "cwd": cwd, "mcpServers": [] })),
        |id| {
            (
                "session/load",
                json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] }),
            )
        },
    );
    let id = open.next_rpc_id();
    let sr = rpc(&mut open.process, (id, m, &sp), &mut w)?;
    if let Some(expected) = w.hooks.expected_session()
        && jstr(&sr, "/sessionId").is_some_and(|got| got != expected)
    {
        return Err(AcpFailure::msg(String::from(
            "ACP_SESSION_MISMATCH: adapter loaded a different session than bound",
        )));
    }
    open.model = jstr(&sr, "/models/currentModelId").map(ToOwned::to_owned);
    if st.session.is_none() {
        let id = jstr(&sr, "/sessionId").ok_or_else(|| {
            AcpFailure::msg(String::from("ACP_PROTOCOL_ERROR: missing sessionId"))
        })?;
        st.session = Some(id.to_owned());
        w.hooks.on_session(id).map_err(AcpFailure::msg)?;
    }
    open.session = st.session.clone().unwrap_or_default();
    Ok(())
}

fn prompt_acp(
    open: &mut OpenAdapter,
    prompt: &str,
    st: &mut AcpState,
    hooks: &mut dyn AcpTurnHooks,
) -> Result<Value, AcpFailure> {
    let pq = json!({ "sessionId": open.session, "prompt": [{ "type": "text", "text": prompt }] });
    let id = open.next_rpc_id();
    st.text.clear();
    let mut w = PromptWatch {
        session_id: Some(&open.session),
        text: &mut st.text,
        hooks,
    };
    w.hooks.on_prompt_dispatch().map_err(AcpFailure::msg)?;
    let res = rpc(&mut open.process, (id, "session/prompt", &pq), &mut w);
    w.hooks.on_prompt_end();
    res
}

struct PromptWatch<'a> {
    session_id: Option<&'a str>,
    text: &'a mut String,
    hooks: &'a mut dyn AcpTurnHooks,
}

fn maybe_cancel(p: &mut GrantedStdioProcess, watch: &mut PromptWatch<'_>) -> Result<(), String> {
    if watch.hooks.cancel_requested()
        && let Some(sid) = watch.session_id.take()
    {
        let note = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": sid },
        })
        .to_string();
        p.write_line_until_teardown(&note)
            .map_err(|e| format!("ACP_IO_ERROR: {e}"))?;
        watch.hooks.on_cancel_sent();
    }
    Ok(())
}

fn next_rpc_line(
    p: &mut GrantedStdioProcess,
    w: &mut PromptWatch<'_>,
) -> Result<Option<String>, String> {
    let io = |e| format!("ACP_IO_ERROR: {e}");
    loop {
        maybe_cancel(p, w)?;
        match p.poll_line_until_teardown(CANCEL_POLL_STEP).map_err(io)? {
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
    (id, m, params): (u64, &str, &Value),
    w: &mut PromptWatch<'_>,
) -> Result<Value, AcpFailure> {
    let io = |e| AcpFailure::msg(format!("ACP_IO_ERROR: {e}"));
    let f = json!({ "jsonrpc": "2.0", "id": id, "method": m, "params": params }).to_string();
    p.write_line_until_teardown(&f).map_err(io)?;
    let want = json!(id);
    while let Some(line) = next_rpc_line(p, w).map_err(AcpFailure::msg)? {
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let (Some(rid), Some(rm)) = (msg.get("id"), jstr(&msg, "/method")) {
            let reply = if w.hooks.interviewing() {
                server_reply(rid, rm, None)
            } else {
                server_reply(rid, rm, msg.get("params"))
            }
            .to_string();
            p.write_line_until_teardown(&reply).map_err(io)?;
            if w.hooks.interviewing() {
                return Err(AcpFailure::msg(
                    "interview cannot grant client powers".into(),
                ));
            }
        } else if msg.get("id") == Some(&want) {
            if let Some(e) = msg.get("error") {
                return Err(format_rpc_failure(e));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        } else if jstr(&msg, "/method") == Some("session/update") {
            receive_update(&msg, w)?;
        }
    }
    Err(AcpFailure::msg(format!(
        "ACP_EOF: child exited waiting for {m}"
    )))
}

fn receive_update(msg: &Value, w: &mut PromptWatch<'_>) -> Result<(), AcpFailure> {
    let kind = jstr(msg, "/params/update/sessionUpdate");
    if w.hooks.interviewing() {
        let Some(id) = w.session_id else {
            return Ok(());
        };
        if jstr(msg, "/params/sessionId") != Some(id)
            || matches!(kind, Some("tool_call" | "tool_call_update"))
        {
            return Err(AcpFailure::msg("invalid interview update".into()));
        }
    }
    if kind == Some("agent_message_chunk")
        && let Some(chunk) = jstr(msg, "/params/update/content/text")
    {
        w.text.push_str(chunk);
    }
    Ok(())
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

struct Interview<'a>(&'a str);

impl AcpTurnHooks for Interview<'_> {
    fn interviewing(&self) -> bool {
        true
    }
    fn expected_session(&self) -> Option<&str> {
        Some(self.0)
    }
    fn on_before_spawn(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn on_spawn_failed(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn on_spawn(&mut self, _: &LiveGroup) -> Result<(), String> {
        Ok(())
    }
    fn on_group_gone(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn on_session(&mut self, _: &str) -> Result<(), String> {
        Err("cannot start an interview in a new session".into())
    }
    fn before_prompt(&mut self, session: &str) -> Result<(), String> {
        if self.0 != session {
            return Err("interview session changed".into());
        }
        Ok(())
    }
    fn cancel_requested(&self) -> bool {
        false
    }
}

pub(super) fn interview_session(
    req: &StdioRequest,
    session: &str,
    question: &str,
) -> Result<String, String> {
    let mut state = AcpState {
        session: Some(session.to_owned()),
        model: None,
        text: String::new(),
    };
    let prompt = format!(
        "Retrospective interview only. Delivery is closed. Use only your memory of this conversation. No actions, tools, commands or file access. Omit private details. Answer briefly.\nQuestion: {question}"
    );
    let result = drive_acp(req, Some(&prompt), &mut state, &mut Interview(session))
        .map_err(|_error| "isolated ACP session could not be loaded or answered")?;
    let answer: String = state
        .text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    if jstr(&result, "/stopReason") != Some("end_turn") || answer.is_empty() {
        return Err("no completed ACP answer".into());
    }
    Ok(answer)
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
    let flag = |key: &str| payload.get(key) == Some(&Value::Bool(true));
    let (cancelled, settled) = (flag("cancelled"), flag("settled"));
    let (val, undeclared) = match reg.call_runtime(eng, seat, "runtime:outcome", payload.clone()) {
        Ok(v) => (v, false),
        Err(e) => (
            undeclared_runtime_outcome((reg, eng), seat, payload).ok_or(e)?,
            true,
        ),
    };
    let outcome = if undeclared {
        WorkOutcome::Failed
    } else if asked.is_some() {
        WorkOutcome::Asked
    } else if cancelled {
        WorkOutcome::Cancelled
    } else if settled {
        WorkOutcome::Done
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

fn undeclared_runtime_outcome<S: TrailStore, C: Clock>(
    (reg, eng): (&RunnerRegistry<'_>, &Engine<S, C>),
    seat: &str,
    payload: &Value,
) -> Option<Value> {
    let runtime = jstr(payload, "/runtime")?;
    let declared = reg
        .call_runtime(eng, seat, "install:runtimes", json!({}))
        .ok()?;
    let listed = declared
        .as_array()?
        .iter()
        .any(|id| id.as_str() == Some(runtime));
    let reason = format!(
        "RUNTIME_UNDECLARED: the installation no longer declares runtime {runtime}, so this turn's outcome cannot be read"
    );
    (!listed).then(|| json!({ "kind": "failed", "reason": reason }))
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

pub(super) fn acp_ordinal(seat: &SeatId, work: &Work) -> Option<u64> {
    work.profile.as_ref()?;
    work.outcome?;
    let (_, raw) = work.id.as_str().rsplit_once(":turn-")?;
    let n = raw.parse::<u64>().ok().filter(|n| *n > 0)?;
    let owner = work
        .session
        .as_ref()
        .map_or(seat.as_str(), NonEmptyString::as_str);
    (turn_work_id(owner, n) == work.id.as_str()).then_some(n)
}

pub(super) fn turn_work_id(owner: &str, n: u64) -> String {
    format!("{owner}:turn-{n}")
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
    let sess = jstr(payload, "/session");
    let ne = |s: &str| NonEmptyString::new(s).map_err(|e| format!("HOST_ERROR: {e}"));
    let work = Work {
        id: ne(&turn_work_id(sess.unwrap_or(seat), next_turn))?,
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
        ("tokens.cacheWrite1h", u.and_then(|m| m.get("cacheWrite1h"))),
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
