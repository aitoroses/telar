use super::config::{HostConfig, SeatingConfig, SeatingMode, parse_seating};
use super::home::InstallationHome;
use super::host_runner::{EndRequest, PollRequest, SeatRunner, WakeRequest};
use super::installation::verified_installation_in;
use super::js_transport::{JsTransport, installation_capabilities};
use super::refusal::{cli_refusal, render_refusal};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use telar_core::case::Refusal;
use telar_core::protocol::{ExactJson, data_map_to_value, parse_exact_json};
use telar_core::world::{AllowedCommand, Clock, GrantIssuer, PowerKind};
use telar_js::JsProcessBridge;
use telar_powers::clock::ClockPower;
use telar_powers::process::{
    CallDeadline, CommandOutput, CommandRequest, ProcessError, ProcessPower,
};
use telar_scenario::plugin::{DeclaredPlugin, PluginTransport, StdioFrame};
use telar_std::host::{
    BbProjection, BbSpawnSpec, CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunner, ClaudeTurnSpec,
    ClaudeTurnTiming, RunnerReport, RunnerState, RunnerWork, SeatAddress, TELAR_SEAT_ENV,
    ThreadSnapshot, ThreadStatus, format_utc_iso, parse_claude_options, parse_claude_report,
    parse_runner_report,
};

const STD_RUNNER_IDS: &[&str] = &[CLAUDE_CODE_RUNNER_ID];
const LEGACY_BB: &str = "bb";

pub(super) struct RunnerRegistry<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    js: RefCell<Option<JsInstallationRunner>>,
}

impl<'a> RunnerRegistry<'a> {
    pub(super) const fn new(config: &'a HostConfig, home: &'a InstallationHome) -> Self {
        Self {
            config,
            home,
            js: RefCell::new(None),
        }
    }

    fn builtin(&self, id: &str) -> Option<Box<dyn SeatRunner + 'a>> {
        match id {
            CLAUDE_CODE_RUNNER_ID => Some(Box::new(ClaudeStdRunner {
                config: self.config,
            })),
            LEGACY_BB => Some(Box::new(LegacyBbRunner {
                config: self.config,
                home: self.home,
            })),
            _ => None,
        }
    }

    pub(super) fn wake(&self, id: &str, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        if let Some(runner) = self.builtin(id) {
            return runner.wake(req);
        }
        self.with_js(|js| js.wake_id(id, req))
    }

    pub(super) fn poll(&self, id: &str, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        if let Some(runner) = self.builtin(id) {
            return runner.poll(req);
        }
        self.with_js(|js| js.poll_id(id, req))
    }

    pub(super) fn end(&self, id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        if let Some(runner) = self.builtin(id) {
            return runner.end(req);
        }
        self.with_js(|js| js.end_id(id, req))
    }

    fn with_js<T>(
        &self,
        f: impl FnOnce(&mut JsInstallationRunner) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.js.borrow_mut();
        if slot.is_none() {
            *slot = Some(JsInstallationRunner::open(self.config)?);
        }
        let Some(runner) = slot.as_mut() else {
            return Err(String::from("RUNNER_ERROR: failed to initialize JS runner"));
        };
        f(runner)
    }
}

struct DeclaredRunners {
    namespace: String,
    ids: Vec<String>,
    raw_fills: bool,
}

fn invalid_seating(msg: impl Into<String>, fix: impl Into<String>) -> Refusal {
    cli_refusal("INVALID_SEATING", msg, fix)
}

pub(super) fn validate_seating_with_installation(
    transport: &mut JsTransport,
    config: &Value,
) -> Result<(), Refusal> {
    let exact = parse_exact_json(&config.to_string())
        .map_err(|e| invalid_seating(e.to_string(), "Fix seating in telar.config.ts."))?;
    let seating = parse_seating(exact.get("seating")).map_err(|msg| {
        let clean = msg.strip_prefix("INVALID_CONFIG: ").unwrap_or(&msg);
        invalid_seating(clean, "Fix seating in telar.config.ts and run telar check.")
    })?;
    let declared = inspect_runners(transport)?;
    let mut known: Vec<String> = STD_RUNNER_IDS.iter().map(|&s| s.to_owned()).collect();
    known.extend(declared.ids.iter().cloned());
    check_runner_id("seating.runner", &seating.runner, &declared, &known)?;
    if seating.roles.is_empty() || !seating.options.is_empty() {
        check_options_for(
            transport,
            &seating.runner,
            "seating.options",
            &seating.options,
            &declared,
        )?;
    }
    check_role_seating(transport, &seating, &declared, &known)
}

fn inspect_runners(transport: &mut JsTransport) -> Result<DeclaredRunners, Refusal> {
    let decl = transport.declaration().clone();
    let bad = |e: &dyn Display| invalid_seating(e.to_string(), "Check installation declaration.");
    let ns = DeclaredPlugin::installation_namespace(&decl).map_err(|e| bad(&e))?;
    let parsed = DeclaredPlugin::from_declare(&ns, &installation_capabilities(), decl)
        .map_err(|e| bad(&e))?;
    let call = StdioFrame::Call {
        id: String::from("install:runners"),
        point: String::from("install:runners"),
        args: Some(json!({})),
        wrap: None,
    };
    let ids = match transport.exchange(&call, CallDeadline::default_call()) {
        Ok(StdioFrame::Answer {
            value: Value::Array(items),
            ..
        }) => items
            .iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    Ok(DeclaredRunners {
        namespace: ns.as_str().to_owned(),
        raw_fills: ids.is_empty() && parsed.has_all_runner_fills(),
        ids,
    })
}

fn check_role_seating(
    transport: &mut JsTransport,
    seating: &SeatingConfig,
    declared: &DeclaredRunners,
    known: &[String],
) -> Result<(), Refusal> {
    for (role, rc) in &seating.roles {
        if let Some(runner) = rc.runner.as_deref() {
            check_runner_id(
                &format!("seating.roles.{role}.runner"),
                runner,
                declared,
                known,
            )?;
        }
        if rc.mode == SeatingMode::Manual {
            continue;
        }
        let prefix = if rc.options.is_empty() {
            String::from("seating.options")
        } else {
            format!("seating.roles.{role}.options")
        };
        check_options_for(
            transport,
            seating.effective_runner(role),
            &prefix,
            &seating.effective_options(role),
            declared,
        )?;
    }
    Ok(())
}

fn check_runner_id(
    path: &str,
    id: &str,
    declared: &DeclaredRunners,
    known: &[String],
) -> Result<(), Refusal> {
    let raw_ok = declared.raw_fills
        && id
            .strip_prefix(&format!("{}/runner/", declared.namespace))
            .and_then(|r| r.split_once('/'))
            .is_some_and(|(n, v)| {
                !n.is_empty() && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
            });
    if id == LEGACY_BB || raw_ok || known.iter().any(|k| k == id) {
        return Ok(());
    }
    let listed: Vec<String> = known.iter().map(|k| format!("{k:?}")).collect();
    Err(cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: unknown runner {id:?}"),
        format!("Use one of the known runners: {}.", listed.join(", ")),
    ))
}

fn check_options_for(
    transport: &mut JsTransport,
    runner_id: &str,
    prefix: &str,
    options: &BTreeMap<String, ExactJson>,
    declared: &DeclaredRunners,
) -> Result<(), Refusal> {
    if runner_id == CLAUDE_CODE_RUNNER_ID {
        return check_claude_opts(prefix, options);
    }
    if !declared.ids.iter().any(|id| id == runner_id) {
        return Ok(());
    }
    admit_js_options(transport, runner_id, prefix, options)
}

fn admit_js_options(
    transport: &mut JsTransport,
    runner_id: &str,
    prefix: &str,
    options: &BTreeMap<String, ExactJson>,
) -> Result<(), Refusal> {
    let call = StdioFrame::Call {
        id: String::from("install:runner-admit"),
        point: String::from("install:runner-admit"),
        args: Some(json!({ "runner": runner_id, "options": data_map_to_value(options) })),
        wrap: None,
    };
    let reply = transport
        .exchange(&call, CallDeadline::default_call())
        .map_err(|e| {
            invalid_seating(
                format!("{prefix}: {e}"),
                "Fix runner options in telar.config.ts.",
            )
        })?;
    let StdioFrame::Answer { value, .. } = reply else {
        return Err(invalid_seating(
            format!("{prefix}: runner option admission failed"),
            "Fix runner options in telar.config.ts.",
        ));
    };
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let first = value
        .get("issues")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let segs: Vec<&str> = first
        .and_then(|i| i.get("path"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).collect());
    let opt_path = if segs.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}.{}", segs.join("."))
    };
    let msg = first
        .and_then(|i| i.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("invalid option");
    Err(invalid_seating(
        format!("{opt_path}: {msg}"),
        format!("Fix {opt_path} in telar.config.ts to match {runner_id}'s options schema."),
    ))
}

fn check_claude_opts(prefix: &str, opts: &BTreeMap<String, ExactJson>) -> Result<(), Refusal> {
    parse_claude_options(prefix, opts)
        .map(drop)
        .map_err(|(p, msg)| {
            cli_refusal(
                "INVALID_SEATING",
                format!("{p}: {msg}"),
                format!("Fix {p} in telar.config.ts for {CLAUDE_CODE_RUNNER_ID}."),
            )
        })
}

struct ClaudeStdRunner<'a> {
    config: &'a HostConfig,
}

impl SeatRunner for ClaudeStdRunner<'_> {
    fn wake(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let opts = parse_claude_options("seating.options", req.options).map_err(|(p, m)| {
            render_refusal(&cli_refusal(
                "INVALID_SEATING",
                format!("{p}: {m}"),
                format!("Fix {p} in telar.config.ts."),
            ))
        })?;
        let args = ClaudeCodeRunner::turn_args(&ClaudeTurnSpec {
            prompt: req.prompt.clone(),
            session_id: req.runner_ref.map(ToOwned::to_owned),
            model: opts.model.clone(),
            effort: opts.effort.clone(),
        });
        let seat_env = SeatAddress {
            installation: req.seat.installation.clone(),
            seat: req.seat.seat.clone(),
        }
        .format_env();
        let issuer = GrantIssuer::from_roster(self.config.spec.roster(), "telar.std");
        let started = now_utc_ms()?;
        let out = exec_cmd(
            &issuer,
            Some("telar.std"),
            ClaudeCodeRunner::DEFAULT_BIN,
            &args,
            (
                vec![(TELAR_SEAT_ENV.to_owned(), seat_env)],
                &self.config.checkout_dir,
                None,
            ),
        )?;
        let ended = now_utc_ms()?;
        if out.exit_code() != 0 {
            return Err(format!(
                "RUNNER_ERROR: claude turn failed (exit {}): {}",
                out.exit_code(),
                out.stderr().trim()
            ));
        }
        let fallback = req
            .runner_ref
            .map_or_else(|| format!("claude:{}", req.seat.seat), ToOwned::to_owned);
        let (s_iso, e_iso) = (format_utc_iso(started), format_utc_iso(ended));
        let timing = ClaudeTurnTiming {
            started_at: &s_iso,
            ended_at: &e_iso,
            turn_seq: req.turn_seq,
        };
        parse_claude_report(out.stdout(), &fallback, &opts, timing)
            .map_err(|e| format!("RUNNER_ERROR: {e}"))
    }

    fn poll(&self, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        check_claude_opts("seating.options", req.options).map_err(|r| render_refusal(&r))?;
        Ok(RunnerReport {
            runner_ref: req.runner_ref.to_owned(),
            state: RunnerState::Idle,
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }

    fn end(&self, req: &EndRequest<'_>) -> Result<(), String> {
        check_claude_opts("seating.options", req.options).map_err(|r| render_refusal(&r))
    }
}

#[derive(Deserialize)]
struct JsProcessReq {
    executable: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

struct GrantedJsProcessBridge {
    issuer: GrantIssuer,
    grantee: String,
    cwd: PathBuf,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedJsProcessBridge {
    fn new(config: &HostConfig, grantee: String) -> Self {
        Self {
            issuer: GrantIssuer::from_roster(config.spec.roster(), &grantee),
            grantee,
            cwd: config.checkout_dir.clone(),
            last_refusal: Mutex::new(None),
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = json!({ "ok": false, "code": refusal.code(), "message": refusal.message() })
            .to_string();
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }
}

impl JsProcessBridge for GrantedJsProcessBridge {
    fn run_process(&self, request_json: &str) -> String {
        let req = match serde_json::from_str::<JsProcessReq>(request_json) {
            Ok(r) if !r.executable.is_empty() => r,
            Ok(_) => return js_err("RUNNER_ERROR", "process request requires executable"),
            Err(e) => return js_err("RUNNER_ERROR", &format!("invalid process request: {e}")),
        };
        let allowed = match AllowedCommand::new(&req.executable, req.args.clone()) {
            Ok(c) => c,
            Err(e) => return js_err("RUNNER_ERROR", &e.to_string()),
        };
        let Ok(grant) = self.issuer.issue(PowerKind::Process {
            allowed_execs: vec![allowed],
        }) else {
            return self.record(grant_refused(&self.grantee, &req.executable));
        };
        let Ok(power) = ProcessPower::from_grant(grant) else {
            return self.record(grant_refused(&self.grantee, &req.executable));
        };
        let mut cmd = CommandRequest::new(&req.executable, req.args)
            .with_cwd(self.cwd.clone())
            .with_env(req.env.into_iter().collect());
        if let Some(stdin) = req.stdin {
            cmd = cmd.with_stdin(stdin);
        }
        match power.run_command(&cmd) {
            Ok(o) => json!({ "ok": true, "exitCode": o.exit_code(), "stdout": o.stdout(), "stderr": o.stderr() }).to_string(),
            Err(ProcessError::NotFound { executable }) => self.record(not_found(&executable)),
            Err(ProcessError::CommandNotGranted { .. }) => self.record(grant_refused(&self.grantee, &req.executable)),
            Err(err) => js_err("RUNNER_ERROR", &err.to_string()),
        }
    }
}

fn js_err(code: &str, message: &str) -> String {
    json!({ "ok": false, "code": code, "message": message }).to_string()
}

struct JsInstallationRunner {
    transport: JsTransport,
    bridge: Arc<GrantedJsProcessBridge>,
    call_seq: u64,
}

impl JsInstallationRunner {
    fn open(config: &HostConfig) -> Result<Self, String> {
        let Some((_source, module)) =
            verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))?
        else {
            return Err(String::from(
                "RUNNER_ERROR: no installation module found to fill runner points",
            ));
        };
        let probe = JsTransport::open(&module, CallDeadline::default_call())
            .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        let ns = DeclaredPlugin::installation_namespace(probe.declaration())
            .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        drop(probe);
        let bridge = Arc::new(GrantedJsProcessBridge::new(config, ns.as_str().to_owned()));
        let cloned = Arc::clone(&bridge);
        let bridge_dyn: Arc<dyn JsProcessBridge> = cloned;
        let transport =
            JsTransport::open_with_process(&module, Some(bridge_dyn), CallDeadline::default_call())
                .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        Ok(Self {
            transport,
            bridge,
            call_seq: 0,
        })
    }

    fn wake_id(&mut self, id: &str, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let mut args = Map::from_iter([
            (String::from("runner"), json!(id)),
            (String::from("seat"), json!(req.seat)),
            (String::from("prompt"), json!(req.prompt)),
            (String::from("options"), data_map_to_value(req.options)),
        ]);
        if let Some(r) = req.runner_ref {
            args.insert(String::from("ref"), json!(r));
        }
        let val = self.exchange("runner:wake", Value::Object(args))?;
        parse_runner_report(&val.to_string()).map_err(|e| format!("RUNNER_ERROR: {e}"))
    }

    fn poll_id(&mut self, id: &str, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        let args = json!({ "runner": id, "ref": req.runner_ref, "options": data_map_to_value(req.options) });
        let val = self.exchange("runner:poll", args)?;
        parse_runner_report(&val.to_string()).map_err(|e| format!("RUNNER_ERROR: {e}"))
    }

    fn end_id(&mut self, id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        let args = json!({ "runner": id, "ref": req.runner_ref, "options": data_map_to_value(req.options) });
        drop(self.exchange("runner:end", args)?);
        Ok(())
    }

    fn exchange(&mut self, point: &str, args: Value) -> Result<Value, String> {
        self.call_seq = self.call_seq.saturating_add(1);
        let id = format!("r-{}", self.call_seq);
        let frame = StdioFrame::Call {
            id: id.clone(),
            point: point.to_owned(),
            args: Some(args),
            wrap: None,
        };
        let reply = self
            .transport
            .exchange(&frame, CallDeadline::default_call())
            .map_err(|e| format!("RUNNER_ERROR: {point}: {e}"))?;
        if let Some(refusal) = self.bridge.take_refusal() {
            return Err(render_refusal(&refusal));
        }
        match reply {
            StdioFrame::Answer { id: rid, value } if rid == id => Ok(value),
            StdioFrame::Error {
                id: rid,
                code,
                message,
            } if rid == id => Err(map_js_err(&code, &message)),
            StdioFrame::Answer { .. }
            | StdioFrame::Error { .. }
            | StdioFrame::Call { .. }
            | StdioFrame::Declare { .. } => {
                Err(format!("RUNNER_ERROR: {point}: unexpected reply frame"))
            }
        }
    }
}

fn map_js_err(code: &str, message: &str) -> String {
    match code {
        "GRANT_REFUSED" => render_refusal(&cli_refusal(
            "GRANT_REFUSED",
            message,
            "Declare capabilities: [\"process\"] on defineInstallation and grant the executable in roster.grants.",
        )),
        "RUNNER_NOT_FOUND" => render_refusal(&cli_refusal(
            "RUNNER_NOT_FOUND",
            message,
            "Install the runner executable on PATH or pick another runner in seating.",
        )),
        _ => format!("{code}: {message}"),
    }
}

struct LegacyBbRunner<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
}

impl SeatRunner for LegacyBbRunner<'_> {
    fn wake(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        if let Some(tid) = req.runner_ref {
            return self.tell(req, tid);
        }
        let threads = list_bb_threads(self.config)?;
        let rc = self.config.seating.roles.get(&req.seat.role);
        let found = rc
            .and_then(|r| r.thread_id.as_deref())
            .and_then(|id| threads.iter().find(|t| t.id == id))
            .or_else(|| {
                let p = BbProjection::thread_prefix(&self.config.name, &req.seat.seat);
                threads.iter().find(|t| t.title.starts_with(&p))
            });
        if let Some(existing) = found {
            return self.tell(req, &existing.id);
        }
        self.spawn(req)
    }

    fn poll(&self, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        let threads = list_bb_threads(self.config)?;
        let Some(snap) = threads.iter().find(|t| t.id == req.runner_ref) else {
            return Ok(RunnerReport {
                runner_ref: req.runner_ref.to_owned(),
                state: RunnerState::Ended,
                labels: BTreeMap::new(),
                work: Vec::new(),
            });
        };
        let state = match snap.status {
            ThreadStatus::Busy => RunnerState::Working,
            ThreadStatus::Idle => RunnerState::Idle,
        };
        let work = if matches!(snap.turn_marker.as_str(), "completedTurns:0" | "turn:0") {
            Vec::new()
        } else {
            vec![RunnerWork {
                id: snap.turn_marker.clone(),
                started_at: String::from("1970-01-01T00:00:00Z"),
                ended_at: String::from("1970-01-01T00:00:00Z"),
                readings: BTreeMap::new(),
            }]
        };
        Ok(RunnerReport {
            runner_ref: snap.id.clone(),
            state,
            labels: BTreeMap::new(),
            work,
        })
    }

    fn end(&self, req: &EndRequest<'_>) -> Result<(), String> {
        let out = run_bb(
            self.config,
            &BbProjection::archive_args(req.runner_ref),
            Vec::new(),
            None,
        )?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb archive: {}", out.stderr().trim()));
        }
        Ok(())
    }
}

impl LegacyBbRunner<'_> {
    fn spawn(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let rel = format!("seats/{}/start.md", req.seat.seat);
        let first = req.prompt.split("\n\n").next().unwrap_or(&req.prompt);
        self.home
            .state_files()?
            .write_string(&rel, &format!("{first}\n"))
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let prompt_file = self
            .home
            .state_dir
            .join(&rel)
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 prompt path"))?
            .to_owned();
        let rc = self.config.seating.roles.get(&req.seat.role);
        let s = &self.config.seating;
        let pick = |a: Option<&String>, b: Option<&String>| a.or(b).cloned();
        let spec = BbSpawnSpec {
            title: BbProjection::thread_title(&self.config.name, &req.seat.seat, &req.seat.role),
            prompt_file,
            project: s.project.clone(),
            parent_thread: s.parent_thread.clone(),
            environment: s.environment.clone(),
            provider: pick(rc.and_then(|r| r.provider.as_ref()), s.provider.as_ref()),
            model: pick(rc.and_then(|r| r.model.as_ref()), s.model.as_ref()),
            effort: pick(rc.and_then(|r| r.effort.as_ref()), s.effort.as_ref()),
            options: Vec::new(),
        };
        let env = seat_env_vec(req);
        let out = run_bb(self.config, &BbProjection::spawn_args(&spec), env, None)?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb spawn: {}", out.stderr().trim()));
        }
        let sp =
            BbProjection::parse_spawn(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        Ok(RunnerReport {
            runner_ref: sp.id,
            state: match sp.status {
                ThreadStatus::Busy => RunnerState::Working,
                ThreadStatus::Idle => RunnerState::Idle,
            },
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }

    fn tell(&self, req: &WakeRequest<'_>, tid: &str) -> Result<RunnerReport, String> {
        let out = run_bb(
            self.config,
            &BbProjection::tell_args(tid),
            seat_env_vec(req),
            Some(&req.prompt),
        )?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb tell: {}", out.stderr().trim()));
        }
        Ok(RunnerReport {
            runner_ref: tid.to_owned(),
            state: RunnerState::Idle,
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }
}

fn seat_env_vec(req: &WakeRequest<'_>) -> Vec<(String, String)> {
    let addr = SeatAddress {
        installation: req.seat.installation.clone(),
        seat: req.seat.seat.clone(),
    };
    vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())]
}

fn list_bb_threads(config: &HostConfig) -> Result<Vec<ThreadSnapshot>, String> {
    let args = BbProjection::list_args(config.seating.parent_thread.as_deref());
    let out = run_bb(config, &args, Vec::new(), None)?;
    if out.exit_code() != 0 {
        return Err(format!("RUNNER_ERROR: bb list: {}", out.stderr().trim()));
    }
    BbProjection::parse_thread_list(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))
}

fn run_bb(
    config: &HostConfig,
    args: &[String],
    env: Vec<(String, String)>,
    stdin: Option<&str>,
) -> Result<CommandOutput, String> {
    let allowed = AllowedCommand::new(&config.seating.bb_bin, args.to_vec())
        .map_err(|e| format!("RUNNER_ERROR: invalid command: {e}"))?;
    let issuer = GrantIssuer::new(vec![PowerKind::Process {
        allowed_execs: vec![allowed],
    }]);
    exec_cmd(
        &issuer,
        None,
        &config.seating.bb_bin,
        args,
        (env, &config.checkout_dir, stdin),
    )
}

type CmdIo<'a> = (Vec<(String, String)>, &'a Path, Option<&'a str>);

fn exec_cmd(
    issuer: &GrantIssuer,
    grantee: Option<&str>,
    executable: &str,
    args: &[String],
    io: CmdIo<'_>,
) -> Result<CommandOutput, String> {
    let (env, cwd, stdin) = io;
    let allowed = AllowedCommand::new(executable, args.to_vec())
        .map_err(|e| format!("RUNNER_ERROR: invalid command {executable:?}: {e}"))?;
    let refuse_grant = || {
        grantee.map_or_else(
            || format!("RUNNER_ERROR: command {executable:?} not granted"),
            |g| render_refusal(&grant_refused(g, executable)),
        )
    };
    let grant = issuer
        .issue(PowerKind::Process {
            allowed_execs: vec![allowed],
        })
        .map_err(|_e| refuse_grant())?;
    let power = ProcessPower::from_grant(grant).map_err(|_e| refuse_grant())?;
    let mut req = CommandRequest::new(executable, args.to_vec())
        .with_env(env)
        .with_cwd(cwd.to_path_buf());
    if let Some(input) = stdin {
        req = req.with_stdin(input);
    }
    power.run_command(&req).map_err(|err| match err {
        ProcessError::NotFound { executable } => render_refusal(&not_found(&executable)),
        ProcessError::CommandNotGranted { .. } => refuse_grant(),
        ProcessError::InvalidLine { .. }
        | ProcessError::Spawn { .. }
        | ProcessError::TimedOut { .. }
        | ProcessError::Crashed { .. }
        | ProcessError::Io { .. } => format!("RUNNER_ERROR: {err}"),
    })
}

fn now_utc_ms() -> Result<i64, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|e| e.to_string())?;
    Ok(ClockPower::from_grant(grant)
        .map_err(|e| e.to_string())?
        .now_utc_ms()
        .as_i64())
}

fn grant_refused(grantee: &str, executable: &str) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!("grantee {grantee:?} is not granted process execution for {executable:?}"),
        format!(
            "Add {{ executable: {executable:?}, argsPrefix: [] }} to roster.grants[{grantee:?}].process."
        ),
    )
}

fn not_found(executable: &str) -> Refusal {
    cli_refusal(
        "RUNNER_NOT_FOUND",
        format!("runner executable {executable:?} was not found"),
        format!(
            "Install {executable} on PATH or configure a different seating.runner (or manual: true on each role)."
        ),
    )
}
