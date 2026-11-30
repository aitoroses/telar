use super::config::{HostConfig, SeatingConfig, SeatingMode, parse_seating};
use super::home::InstallationHome;
use super::host_runner::{EndRequest, PollRequest, WakeRequest};
use super::installation::verified_installation_in;
use super::js_transport::{HostBridges, JsTransport, installation_capabilities, piece_namespace};
use super::network_bridge::GrantedJsNetworkBridge;
use super::read_bridge::{GrantedReadBridge, View};
use super::read_model::Viewed;
use super::refusal::{cli_refusal, render_refusal};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use telar_core::case::{Engine, Refusal};
use telar_core::protocol::{ExactJson, RosterSpec, data_map_to_value, parse_exact_json};
use telar_core::seat::{Principal, SeatId};
use telar_core::trail::TrailStore;
use telar_core::world::{AllowedCommand, Clock, GrantIssuer, PowerKind};
use telar_js::{JsNetworkBridge, JsProcessBridge, JsReadBridge};
use telar_powers::clock::ClockPower;
use telar_powers::process::{CallDeadline, CommandRequest, ProcessError, ProcessPower};
use telar_scenario::plugin::{DeclaredPlugin, PluginTransport, StdioFrame};
use telar_std::host::{RunnerReport, format_utc_iso, parse_runner_report};

pub(super) struct RunnerRegistry<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    js: RefCell<Option<InstallationWorld>>,
}

impl<'a> RunnerRegistry<'a> {
    pub(super) const fn new(config: &'a HostConfig, home: &'a InstallationHome) -> Self {
        Self {
            config,
            home,
            js: RefCell::new(None),
        }
    }

    pub(super) fn wake(&self, id: &str, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        self.with_js(|js| js.wake_id(id, req))
    }

    pub(super) fn poll(&self, id: &str, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        self.with_js(|js| js.poll_id(id, req))
    }

    pub(super) fn end(&self, id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        self.with_js(|js| js.end_id(id, req))
    }

    pub(super) fn read_as<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        seat: &str,
    ) -> Result<(), String> {
        self.with_js(|js| {
            js.read_as(engine, seat);
            Ok(())
        })
    }

    pub(super) fn missing_runner(&self, path: &str) -> Refusal {
        let declared = self
            .with_js(|js| Ok(js.declared_runners()))
            .unwrap_or_default();
        missing_runner_refusal(path, &declared)
    }

    fn with_js<T>(
        &self,
        f: impl FnOnce(&mut InstallationWorld) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.js.borrow_mut();
        if slot.is_none() {
            *slot = Some(InstallationWorld::open(self.config, self.home)?);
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

fn runner_fix(known: &[String]) -> String {
    let hint = "declare `runners: [claudeCodeRunner]` from `telar/std` with `capabilities: [\"process\"]` and a `process` grant in `roster.grants`";
    if known.is_empty() {
        return format!("No runners are declared; {hint}, then set `seating.runner`.");
    }
    let listed: Vec<String> = known.iter().map(|k| format!("{k:?}")).collect();
    format!(
        "Use one of the declared runners: {} (or {hint}).",
        listed.join(", ")
    )
}

fn missing_runner_refusal(path: &str, known: &[String]) -> Refusal {
    cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: no runner configured"),
        runner_fix(known),
    )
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
    if let Some(runner) = seating.runner.as_deref() {
        check_runner_id("seating.runner", runner, &declared)?;
        if seating.roles.is_empty() || !seating.options.is_empty() {
            check_options_for(
                transport,
                runner,
                "seating.options",
                &seating.options,
                &declared,
            )?;
        }
    } else if !seating.options.is_empty() {
        return Err(missing_runner_refusal("seating.runner", &declared.ids));
    }
    check_role_seating(transport, &seating, &declared)
}

fn inspect_runners(transport: &mut JsTransport) -> Result<DeclaredRunners, Refusal> {
    let decl = transport.declaration().clone();
    let bad = |e: &dyn Display| invalid_seating(e.to_string(), "Check installation declaration.");
    let ns = DeclaredPlugin::installation_namespace(&decl).map_err(|e| bad(&e))?;
    let parsed = DeclaredPlugin::from_declare(&ns, &installation_capabilities(), decl)
        .map_err(|e| bad(&e))?;
    let ids = query_runner_ids(transport);
    Ok(DeclaredRunners {
        namespace: ns.as_str().to_owned(),
        raw_fills: ids.is_empty() && parsed.has_all_runner_fills(),
        ids,
    })
}

fn query_runner_ids(transport: &mut JsTransport) -> Vec<String> {
    let call = StdioFrame::Call {
        id: String::from("install:runners"),
        point: String::from("install:runners"),
        args: Some(json!({})),
        wrap: None,
    };
    match transport.exchange(&call, CallDeadline::default_call()) {
        Ok(StdioFrame::Answer {
            value: Value::Array(items),
            ..
        }) => items
            .iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn check_role_seating(
    transport: &mut JsTransport,
    seating: &SeatingConfig,
    declared: &DeclaredRunners,
) -> Result<(), Refusal> {
    for (role, rc) in &seating.roles {
        if let Some(runner) = rc.runner.as_deref() {
            check_runner_id(&format!("seating.roles.{role}.runner"), runner, declared)?;
        }
        if rc.mode == SeatingMode::Manual {
            continue;
        }
        let Some(runner) = seating.effective_runner(role) else {
            return Err(missing_runner_refusal(
                &format!("seating.roles.{role}.runner"),
                &declared.ids,
            ));
        };
        let prefix = if rc.options.is_empty() {
            String::from("seating.options")
        } else {
            format!("seating.roles.{role}.options")
        };
        check_options_for(
            transport,
            runner,
            &prefix,
            &seating.effective_options(role),
            declared,
        )?;
    }
    Ok(())
}

fn check_runner_id(path: &str, id: &str, declared: &DeclaredRunners) -> Result<(), Refusal> {
    let raw_ok = declared.raw_fills
        && id
            .strip_prefix(&format!("{}/runner/", declared.namespace))
            .and_then(|r| r.split_once('/'))
            .is_some_and(|(n, v)| {
                !n.is_empty() && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
            });
    if raw_ok || declared.ids.iter().any(|k| k == id) {
        return Ok(());
    }
    Err(cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: unknown runner {id:?}"),
        runner_fix(&declared.ids),
    ))
}

fn check_options_for(
    transport: &mut JsTransport,
    runner_id: &str,
    prefix: &str,
    options: &BTreeMap<String, ExactJson>,
    declared: &DeclaredRunners,
) -> Result<(), Refusal> {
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JsProcessReq {
    executable: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    cwd: Option<String>,
}

type GrantedCall = (String, ProcessPower, PathBuf);

struct GrantedJsProcessBridge {
    roster: RosterSpec,
    grantee: Mutex<Option<String>>,
    cwd: PathBuf,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedJsProcessBridge {
    fn new(config: &HostConfig) -> Self {
        Self {
            roster: config.spec.roster().clone(),
            grantee: Mutex::new(None),
            cwd: config.checkout_dir.clone(),
            last_refusal: Mutex::new(None),
        }
    }

    fn call_as(&self, grantee: Option<String>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = grantee;
        }
    }

    fn granted(&self, req: &JsProcessReq) -> Result<GrantedCall, String> {
        let allowed = match AllowedCommand::new(&req.executable, req.args.clone()) {
            Ok(c) => c,
            Err(e) => return Err(js_err("RUNNER_ERROR", &e.to_string())),
        };
        let Some(grantee) = self.grantee.lock().ok().and_then(|g| g.clone()) else {
            return Err(self.record(cli_refusal(
                "GRANT_REFUSED",
                "a process call outside a runner, source or observer call is not granted",
                "Call powers.process only from a piece's operation.",
            )));
        };
        let cwd = match contained_cwd(&self.cwd, req.cwd.as_deref()) {
            Ok(cwd) => cwd,
            Err(refusal) => return Err(self.record(refusal)),
        };
        let issuer = GrantIssuer::from_roster(&self.roster, &grantee);
        let Ok(grant) = issuer.issue(PowerKind::Process {
            allowed_execs: vec![allowed],
        }) else {
            return Err(self.record(grant_refused(&grantee, &req.executable)));
        };
        let Ok(power) = ProcessPower::from_grant(grant) else {
            return Err(self.record(grant_refused(&grantee, &req.executable)));
        };
        Ok((grantee, power, cwd))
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
        let (grantee, power, cwd) = match self.granted(&req) {
            Ok(granted) => granted,
            Err(reply) => return reply,
        };
        let mut cmd = CommandRequest::new(&req.executable, req.args)
            .with_cwd(cwd)
            .with_env(req.env.into_iter().collect());
        if let Some(stdin) = req.stdin {
            cmd = cmd.with_stdin(stdin);
        }
        let (Ok(started), result, Ok(ended)) =
            (now_utc_ms(), power.run_command(&cmd), now_utc_ms())
        else {
            return js_err("RUNNER_ERROR", "failed to read clock");
        };
        match result {
            Ok(o) => json!({
                "ok": true,
                "exitCode": o.exit_code(),
                "stdout": o.stdout(),
                "stderr": o.stderr(),
                "startedAt": format_utc_iso(started),
                "endedAt": format_utc_iso(ended),
            })
            .to_string(),
            Err(ProcessError::NotFound { executable }) => self.record(not_found(&executable)),
            Err(ProcessError::CommandNotGranted { .. }) => {
                self.record(grant_refused(&grantee, &req.executable))
            }
            Err(err) => js_err("RUNNER_ERROR", &err.to_string()),
        }
    }
}

fn contained_cwd(root: &Path, dir: Option<&str>) -> Result<PathBuf, Refusal> {
    let Some(dir) = dir else {
        return Ok(root.to_path_buf());
    };
    let refused = || {
        cli_refusal(
            "CWD_OUTSIDE_CHECKOUT",
            format!("cwd {dir:?} leaves the checkout"),
            "Give cwd as a relative path inside the checkout.",
        )
    };
    let mut out = root.to_path_buf();
    let mut depth: usize = 0;
    for part in Path::new(dir).components() {
        match part {
            Component::Normal(name) => {
                out.push(name);
                depth = depth.saturating_add(1);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1).ok_or_else(refused)?;
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) => return Err(refused()),
        }
    }
    Ok(out)
}

fn dyn_process(bridge: Arc<GrantedJsProcessBridge>) -> Arc<dyn JsProcessBridge> {
    bridge
}

fn dyn_network(bridge: Arc<GrantedJsNetworkBridge>) -> Arc<dyn JsNetworkBridge> {
    bridge
}

fn dyn_read(bridge: Arc<GrantedReadBridge>) -> Arc<dyn JsReadBridge> {
    bridge
}

fn declares_read(declaration: &StdioFrame) -> bool {
    match declaration {
        StdioFrame::Declare { capabilities, .. } => capabilities.iter().any(|c| c == "read"),
        StdioFrame::Call { .. } | StdioFrame::Answer { .. } | StdioFrame::Error { .. } => false,
    }
}

fn js_err(code: &str, message: &str) -> String {
    json!({ "ok": false, "code": code, "message": message }).to_string()
}

pub(super) struct InstallationWorld {
    transport: JsTransport,
    bridge: Arc<GrantedJsProcessBridge>,
    network_bridge: Arc<GrantedJsNetworkBridge>,
    reader: Option<Arc<GrantedReadBridge>>,
    call_seq: u64,
}

impl InstallationWorld {
    pub(super) fn open(config: &HostConfig, home: &InstallationHome) -> Result<Self, String> {
        let Some((_source, module)) =
            verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))?
        else {
            return Err(String::from(
                "RUNNER_ERROR: no installation module found to fill runner points",
            ));
        };
        let bridge = Arc::new(GrantedJsProcessBridge::new(config));
        let network_bridge = Arc::new(GrantedJsNetworkBridge::new(config, home.clone()));
        let reader = Arc::new(GrantedReadBridge::new(
            config.spec.roster().clone(),
            home.clone(),
        ));
        let bridges = HostBridges {
            process: Some(dyn_process(Arc::clone(&bridge))),
            network: Some(dyn_network(Arc::clone(&network_bridge))),
            read: Some(dyn_read(Arc::clone(&reader))),
        };
        let transport =
            JsTransport::open_with_powers(&module, bridges, CallDeadline::default_call())
                .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        let reader = declares_read(transport.declaration()).then_some(reader);
        Ok(Self {
            transport,
            bridge,
            network_bridge,
            reader,
            call_seq: 0,
        })
    }

    fn read_as<S: TrailStore, C: Clock>(&self, engine: &Engine<S, C>, seat: &str) {
        let Some(reader) = &self.reader else {
            return;
        };
        let view = SeatId::new(seat).ok().map(|id| {
            let principal = Principal::Seat(id);
            let viewed = Viewed {
                snapshot: engine.read_snapshot(&principal),
                last_at: Some(engine.clock().now_utc_ms().as_i64()),
            };
            View { viewed, principal }
        });
        reader.set_view(view);
    }

    fn declared_runners(&mut self) -> Vec<String> {
        query_runner_ids(&mut self.transport)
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
        let args = json!({ "runner": id, "seat": req.seat, "ref": req.runner_ref, "options": data_map_to_value(req.options) });
        drop(self.exchange("runner:end", args)?);
        Ok(())
    }

    fn clear_bridges(&self) -> [Option<Refusal>; 3] {
        self.bridge.call_as(None);
        self.network_bridge.call_as(None);
        let read = self.reader.as_ref().and_then(|r| {
            r.call_as(None);
            r.set_view(None);
            r.take_refusal()
        });
        [
            self.bridge.take_refusal(),
            self.network_bridge.take_refusal(),
            read,
        ]
    }

    pub(super) fn exchange(&mut self, point: &str, args: Value) -> Result<Value, String> {
        let grantee = piece_namespace(point, &args);
        let code = if point.starts_with("source:") {
            "SOURCE_ERROR"
        } else if point.starts_with("observer:") {
            "OBSERVER_ERROR"
        } else if point.starts_with("action:") {
            "ACTION_ERROR"
        } else {
            "RUNNER_ERROR"
        };
        self.call_seq = self.call_seq.saturating_add(1);
        let id = format!("r-{}", self.call_seq);
        let frame = StdioFrame::Call {
            id: id.clone(),
            point: point.to_owned(),
            args: Some(args),
            wrap: None,
        };
        if let Some(reader) = &self.reader {
            reader.call_as(grantee.clone());
        }
        self.network_bridge.call_as(grantee.clone());
        self.bridge.call_as(grantee);
        let reply = self
            .transport
            .exchange(&frame, CallDeadline::default_call());
        let refusals = self.clear_bridges();
        let reply = reply.map_err(|e| format!("{code}: {point}: {e}"))?;
        match reply {
            StdioFrame::Answer { id: rid, value } if rid == id => Ok(value),
            StdioFrame::Error {
                id: rid,
                code,
                message,
            } if rid == id => {
                let matched = refusals
                    .iter()
                    .flatten()
                    .find(|r| r.code() == code && r.message() == message)
                    .or_else(|| refusals.iter().flatten().find(|r| r.code() == code));
                Err(matched.map_or_else(|| map_js_err(&code, &message), render_refusal))
            }
            StdioFrame::Answer { .. }
            | StdioFrame::Error { .. }
            | StdioFrame::Call { .. }
            | StdioFrame::Declare { .. } => Err(format!("{code}: {point}: unexpected reply frame")),
        }
    }
}

fn map_js_err(code: &str, message: &str) -> String {
    match code {
        "GRANT_REFUSED" => render_refusal(&cli_refusal(
            "GRANT_REFUSED",
            message,
            "Declare the required capability on defineInstallation and grant access in roster.grants.",
        )),
        "SECRET_NOT_GRANTED" => render_refusal(&cli_refusal(
            "SECRET_NOT_GRANTED",
            message,
            "Add the secret name to secrets on the matching origin in roster.grants.",
        )),
        "SECRET_NOT_FOUND" | "SECRET_ERROR" => render_refusal(&cli_refusal(
            if code == "SECRET_NOT_FOUND" {
                "SECRET_NOT_FOUND"
            } else {
                "SECRET_ERROR"
            },
            message,
            "Check secrets.json in the installation config home.",
        )),
        "INVALID_NETWORK_REQUEST" => render_refusal(&cli_refusal(
            "INVALID_NETWORK_REQUEST",
            message,
            "Fix the URL, method, headers, or timeoutMs passed to powers.network.",
        )),
        "NETWORK_ERROR" => render_refusal(&cli_refusal(
            "NETWORK_ERROR",
            message,
            "Check endpoint availability, TLS configuration, and timeoutMs.",
        )),
        "RUNNER_NOT_FOUND" => render_refusal(&cli_refusal(
            "RUNNER_NOT_FOUND",
            message,
            "Install the runner executable on PATH or pick another runner in seating.",
        )),
        _ => format!("{code}: {message}"),
    }
}

pub(super) fn now_utc_ms() -> Result<i64, String> {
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
