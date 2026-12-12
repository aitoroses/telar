use super::config::{
    HostConfig, ProfileConfig, RoleSeatingConfig, SeatingConfig, SeatingMode, parse_seating,
    parse_surfaces,
};
use super::files_bridge::GrantedJsFilesBridge;
use super::home::{InstallationHome, files_for_dir};
use super::host_runner::{EndRequest, PollRequest, WakeRequest};
use super::installation::verified_installation_in;
use super::js_transport::{HostBridges, JsTransport, installation_capabilities, js_process};
use super::network_bridge::GrantedJsNetworkBridge;
use super::read_bridge::{GrantedReadBridge, View};
use super::read_model::Viewed;
use super::refusal::{cli_refusal, render_refusal};
use core::iter::once;
use core::mem::take;
use core::time::Duration;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::path::Path;
use std::sync::{Arc, Mutex};
use telar_core::case::{Engine, Refusal};
use telar_core::protocol::{
    AckDecl, CaseId, CasesSpec, EffectSpec, ExactJson, InstallationSpec, ProtocolName, RoleName,
    StepBound, StepSpec, data_map_to_value, parse_exact_json,
};
use telar_core::seat::{Principal, SeatId};
use telar_core::trail::TrailStore;
use telar_core::world::{Clock, GrantIssuer, PowerKind};
use telar_js::{JsFilesBridge, JsNetworkBridge, JsReadBridge};
use telar_powers::clock::ClockPower;
use telar_powers::process::{
    CallDeadline, CommandOutput, CommandRequest, DEFAULT_CALL_TIMEOUT, ProcessError, ProcessPower,
};
use telar_scenario::plugin::{DeclaredPlugin, PluginError, PluginTransport, StdioFrame};
use telar_std::host::{
    ARTIFACTS_ROOT, GRANTED_ROOTS_DIR, Granted, GrantedProcess, GrantedRequest, NamedBridge,
    ProcessExecutor, ProcessFailure, ProcessRequest, ProcessRun, RunnerReport, Turn, WorldProcess,
    WorldRoots, exchange_granted, format_utc_iso, grant_refused, parse_runner_report,
};

pub(super) struct RunnerRegistry<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    js: RefCell<Option<InstallationWorld>>,
    spawns: Cell<u64>,
}

impl<'a> RunnerRegistry<'a> {
    pub(super) const fn new(config: &'a HostConfig, home: &'a InstallationHome) -> Self {
        Self {
            config,
            home,
            js: RefCell::new(None),
            spawns: Cell::new(0),
        }
    }

    pub(super) const fn runner_spawns(&self) -> u64 {
        self.spawns.get()
    }

    pub(super) fn record_spawn(&self) {
        self.spawns.set(self.spawns.get().saturating_add(1));
    }

    pub(super) fn wake<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        id: &str,
        turn: &Turn,
        req: &WakeRequest<'_>,
    ) -> Result<RunnerReport, String> {
        self.record_spawn();
        self.with_seat_view(engine, turn.seat(), |js| js.wake_id(id, req))
    }

    pub(super) fn poll<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        seat: &str,
        id: &str,
        req: &PollRequest<'_>,
    ) -> Result<RunnerReport, String> {
        self.record_spawn();
        self.with_seat_view(engine, seat, |js| js.poll_id(id, req))
    }

    pub(super) fn end<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        id: &str,
        req: &EndRequest<'_>,
    ) -> Result<(), String> {
        self.record_spawn();
        self.with_seat_view(engine, &req.seat.seat, |js| js.end_id(id, req))
    }

    pub(super) fn call_runtime<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        seat: &str,
        point: &str,
        args: Value,
    ) -> Result<Value, String> {
        self.with_seat_view(engine, seat, |js| js.exchange(point, args))
    }

    fn with_seat_view<S: TrailStore, C: Clock, T>(
        &self,
        engine: &Engine<S, C>,
        seat: &str,
        f: impl FnOnce(&mut InstallationWorld) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_js(|js| {
            js.read_as(engine, seat);
            f(js)
        })
    }

    pub(super) fn missing_runner(&self, path: &str) -> Refusal {
        let declared = self
            .with_js(|js| Ok(js.declared_runners()))
            .unwrap_or_default();
        missing_runner_refusal(path, &declared)
    }

    pub(super) fn verify_runner_route(
        &self,
        path: &str,
        id: &str,
        options: &BTreeMap<String, ExactJson>,
    ) -> Result<(), String> {
        self.with_js(|js| js.verify_runner_route(path, id, options))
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

fn missing_runner_fix(known: &[String]) -> String {
    let hint = "declare `runners: [claudeCodeRunner]` from `telar/std` with `capabilities: [\"process\"]` and a `process` grant in `roster.grants`";
    if known.is_empty() {
        return format!(
            "seat it with a runner, or set manual: true (no runners are declared; {hint}, then set `seating.runner`)."
        );
    }
    let listed: Vec<String> = known.iter().map(|k| format!("{k:?}")).collect();
    format!(
        "seat it with a runner, or set manual: true. Declared runners: {} (or {hint}).",
        listed.join(", ")
    )
}

fn missing_runner_refusal(path: &str, known: &[String]) -> Refusal {
    cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: no runner configured"),
        missing_runner_fix(known),
    )
}

fn collect_step_owing_roles(
    cases: &CasesSpec,
    proto_name: &ProtocolName,
    step: &StepSpec,
    roles: &mut BTreeSet<String>,
) {
    if let Some(StepBound::Inline(bound)) = &step.bound {
        roles.insert(bound.on_limit.as_str().to_owned());
    }
    for effect in &step.then {
        if let EffectSpec::EmitMessage {
            message_kind,
            to_role,
            ..
        } = effect
            && matches!(
                cases.effective_ack(proto_name, message_kind),
                AckDecl::Answer { .. }
            )
        {
            roles.insert(to_role.as_str().to_owned());
        }
    }
}

pub(super) fn owing_roles(cases: &CasesSpec) -> BTreeSet<String> {
    let mut roles = BTreeSet::new();
    for (proto_name, proto) in cases.protocols() {
        for (_, role) in proto.role_answer_shapes.keys() {
            roles.insert(role.as_str().to_owned());
        }
        for bound in proto.bounds.values() {
            roles.insert(bound.on_limit.as_str().to_owned());
        }
        for step in &proto.steps {
            collect_step_owing_roles(cases, proto_name, step, &mut roles);
        }
    }
    roles
}

pub(super) fn uncovered_owing_roles(
    seating: &SeatingConfig,
    spec: &InstallationSpec,
) -> Vec<String> {
    owing_roles(spec.cases())
        .into_iter()
        .filter(|role| {
            let manual = seating
                .roles
                .get(role)
                .is_some_and(|rc| rc.mode == SeatingMode::Manual);
            !manual
                && seating.effective_runner(role).is_none()
                && seating.effective_profiles(role).is_empty()
        })
        .collect()
}

pub(super) fn validate_seating_with_installation(
    transport: &mut JsTransport,
    config: &Value,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let exact = parse_exact_json(&config.to_string())
        .map_err(|e| invalid_seating(e.to_string(), "Fix seating in telar.config.ts."))?;
    let seating = parse_seating(exact.get("seating")).map_err(|msg| {
        let clean = msg.strip_prefix("INVALID_CONFIG: ").unwrap_or(&msg);
        invalid_seating(clean, "Fix seating in telar.config.ts and run telar check.")
    })?;
    if let Some(role) = seating.on_stuck_role.as_deref() {
        let declared_role =
            RoleName::new(role).is_ok_and(|r| spec.cases().roles().contains_key(&r));
        if !declared_role {
            return Err(invalid_seating(
                format!("seating.onStuckRole: unknown role {role:?}"),
                "Set seating.onStuckRole to a role declared in the installation spec, or omit it.",
            ));
        }
    }
    let declared = inspect_runners(transport)?;
    let runtimes = query_ids(transport, "install:runtimes");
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
    check_role_seating(transport, &seating, spec, &declared, &runtimes)?;
    validate_surfaces(transport, &exact)
}

fn validate_surfaces(t: &mut JsTransport, exact: &ExactJson) -> Result<(), Refusal> {
    let surfaces = parse_surfaces(exact.get("surfaces")).map_err(|m| {
        let msg = m.strip_prefix("INVALID_SURFACE: ").unwrap_or(&m);
        cli_refusal("INVALID_SURFACE", msg, "Fix surfaces in telar.config.ts.")
    })?;
    if surfaces.is_empty() {
        return Ok(());
    }
    let declared = query_ids(t, "install:surfaces");
    for (id, cfg) in &surfaces {
        if !declared.iter().any(|s| s == id) {
            let fix = format!("Declare {id:?} in defineInstallation({{ surfaces }}).");
            return Err(cli_refusal(
                "UNKNOWN_SURFACE",
                format!("surfaces.{id}: unknown {id:?}"),
                fix,
            ));
        }
        let args = json!({ "surface": id, "cfg": data_map_to_value(cfg) });
        let where_in = format!("surfaces.{id}");
        admit_js_call(t, "install:surface-admit", args, &where_in, id)
            .map_err(|r| cli_refusal("INVALID_SURFACE", r.message(), r.fix()))?;
    }
    Ok(())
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
    query_ids(transport, "install:runners")
}

fn query_ids(transport: &mut JsTransport, point: &str) -> Vec<String> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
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
    spec: &InstallationSpec,
    declared: &DeclaredRunners,
    runtimes: &[String],
) -> Result<(), Refusal> {
    let mut uncovered = BTreeSet::new();
    for (role, rc) in &seating.roles {
        if let Some(hook) = &rc.profile_hook
            && !matches!(transport.declaration(),StdioFrame::Declare{fills,..} if fills.contains(&format!("hook:{hook}")))
        {
            return Err(invalid_seating(
                format!("seating.roles.{role}.profileHook: unknown hook {hook:?}"),
                "Declare the hook in this installation's fills.",
            ));
        }
        if !rc.profiles.is_empty() {
            check_role_profiles(transport, (role, rc), runtimes)?;
            continue;
        }
        if let Some(runner) = rc.runner.as_deref() {
            check_runner_id(&format!("seating.roles.{role}.runner"), runner, declared)?;
        }
        if rc.mode == SeatingMode::Manual {
            continue;
        }
        let Some(runner) = seating.effective_runner(role) else {
            uncovered.insert(format!("seating.roles.{role}.runner"));
            continue;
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
    for role in uncovered_owing_roles(seating, spec) {
        uncovered.insert(format!("seating.roles.{role}.runner"));
    }
    if uncovered.is_empty() {
        return Ok(());
    }
    let paths = uncovered.into_iter().collect::<Vec<_>>().join(", ");
    Err(missing_runner_refusal(&paths, &declared.ids))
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

fn check_runtime_id(runtimes: &[String], path: &str, id: &str) -> Result<(), Refusal> {
    if runtimes.iter().any(|r| r == id) {
        return Ok(());
    }
    let fix = format!("Declare {id:?} in defineInstallation({{ runtimes }}).");
    Err(cli_refusal(
        "UNKNOWN_RUNTIME",
        format!("{path}: unknown runtime {id:?}"),
        fix,
    ))
}

fn check_role_profiles(
    transport: &mut JsTransport,
    (role, rc): (&str, &RoleSeatingConfig),
    runtimes: &[String],
) -> Result<(), Refusal> {
    for (idx, profile) in rc.profiles.iter().enumerate() {
        let path = if rc.profile_list {
            format!("seating.roles.{role}.profiles[{idx}]")
        } else {
            format!("seating.roles.{role}.profile")
        };
        check_role_profile(
            transport,
            (&path, profile, rc.run_mode.as_deref()),
            runtimes,
        )?;
    }
    Ok(())
}

fn check_role_profile(
    transport: &mut JsTransport,
    (path, p, mode): (&str, &ProfileConfig, Option<&str>),
    runtimes: &[String],
) -> Result<(), Refusal> {
    check_runtime_id(runtimes, &format!("{path}.runtime"), &p.runtime)?;
    let args = json!({ "runtime": p.runtime, "mode": mode.unwrap_or("turn"), "cfg": data_map_to_value(&p.cfg) });
    admit_js_call(
        transport,
        "install:runtime-admit",
        args,
        &format!("{path}.cfg"),
        &p.runtime,
    )
}

pub(super) fn verify_runner_route_on_transport(
    transport: &mut JsTransport,
    path: &str,
    id: &str,
    options: &BTreeMap<String, ExactJson>,
) -> Result<(), Refusal> {
    if id.contains("/runtime/") {
        return check_runtime_id(&query_ids(transport, "install:runtimes"), path, id);
    }
    let declared = inspect_runners(transport)?;
    check_runner_id(path, id, &declared)?;
    check_options_for(transport, id, path, options, &declared)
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
    let args = json!({ "runner": runner_id, "options": data_map_to_value(options) });
    admit_js_call(transport, "install:runner-admit", args, prefix, runner_id)
}

fn admit_js_call(
    transport: &mut JsTransport,
    point: &str,
    args: Value,
    prefix: &str,
    runner_id: &str,
) -> Result<(), Refusal> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
        args: Some(args),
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

const RAN_ARG_CHARS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChildRun {
    command: String,
    started_ms: i64,
    ended_ms: i64,
    at_deadline: bool,
}

#[derive(Debug, Default)]
struct HostProcess {
    ran: Mutex<Vec<ChildRun>>,
    active_deadline: Mutex<Option<CallDeadline>>,
}

struct DeadlineGuard<'a> {
    host: &'a HostProcess,
}

impl Drop for DeadlineGuard<'_> {
    fn drop(&mut self) {
        self.host.set_deadline(None);
    }
}

impl HostProcess {
    fn set_deadline(&self, deadline: Option<CallDeadline>) {
        if let Ok(mut slot) = self.active_deadline.lock() {
            *slot = deadline;
        }
    }

    fn enter_deadline(&self, deadline: CallDeadline) -> DeadlineGuard<'_> {
        self.set_deadline(Some(deadline));
        DeadlineGuard { host: self }
    }

    fn active_deadline(&self) -> Option<CallDeadline> {
        self.active_deadline.lock().ok().and_then(|slot| *slot)
    }

    fn is_deadline_expired(&self) -> bool {
        self.active_deadline()
            .is_some_and(|deadline| deadline.is_expired())
    }

    fn record(&self, request: &ProcessRequest, started_ms: i64, ended_ms: i64) {
        let at_deadline = self.is_deadline_expired();
        let command = once(request.executable.clone())
            .chain(
                request
                    .args
                    .iter()
                    .take(2)
                    .map(|arg| arg.chars().take(RAN_ARG_CHARS).collect()),
            )
            .collect::<Vec<String>>()
            .join(" ");
        if let Ok(mut ran) = self.ran.lock() {
            ran.push(ChildRun {
                command,
                started_ms,
                ended_ms,
                at_deadline,
            });
        }
    }

    fn record_outcome(
        &self,
        request: &ProcessRequest,
        started_ms: i64,
        ended_ms: i64,
        result: &Result<CommandOutput, ProcessError>,
    ) {
        if !matches!(result, Err(ProcessError::DeadlineExpiredBeforeSpawn { .. })) {
            self.record(request, started_ms, ended_ms);
        }
    }

    fn take_runs(&self) -> Vec<ChildRun> {
        self.ran
            .lock()
            .map_or_else(|_| Vec::new(), |mut ran| take(&mut *ran))
    }
}

fn ran_summary(runs: &[ChildRun], deadline_ms: i64) -> String {
    if runs.is_empty() {
        return String::from("ran: nothing");
    }
    let parts: Vec<String> = runs
        .iter()
        .map(|run| {
            let ms = run.ended_ms.saturating_sub(run.started_ms).max(0);
            let (secs, tenths) = (ms.div_euclid(1_000), ms.rem_euclid(1_000).div_euclid(100));
            let late = if run.at_deadline || run.ended_ms > deadline_ms {
                " (running at deadline)"
            } else {
                ""
            };
            format!("{} {secs}.{tenths}s{late}", run.command)
        })
        .collect();
    format!("ran: {}", parts.join(", "))
}

fn resolve_process_timeout(
    timeout_ms: Option<u64>,
    remaining: Duration,
) -> Result<Duration, ProcessFailure> {
    if timeout_ms == Some(0) {
        return Err(ProcessFailure::Failed(String::from(
            "process request timeoutMs must be at least 1",
        )));
    }
    if remaining.is_zero() {
        return Err(ProcessFailure::Failed(String::from(
            "process timed out: call deadline expired",
        )));
    }
    Ok(timeout_ms.map_or(remaining, |ms| Duration::from_millis(ms).min(remaining)))
}

impl ProcessExecutor for HostProcess {
    fn execute(&self, call: GrantedRequest) -> Result<ProcessRun, ProcessFailure> {
        let GrantedRequest {
            grantee,
            grant,
            cwd,
            request,
        } = call;
        let active_deadline = self.active_deadline();
        let remaining = active_deadline.map_or(DEFAULT_CALL_TIMEOUT, |d| d.remaining());
        let timeout = resolve_process_timeout(request.timeout_ms, remaining)?;
        let refused = || ProcessFailure::Refused(grant_refused(&grantee, &request.executable));
        let Ok(power) = ProcessPower::from_grant(grant) else {
            return Err(refused());
        };
        let mut cmd = CommandRequest::new(&request.executable, request.args.clone())
            .with_cwd(cwd)
            .with_env(request.env.clone().into_iter().collect())
            .with_timeout(timeout);
        if let Some(deadline) = active_deadline {
            cmd = cmd.with_deadline(deadline);
        }
        if let Some(stdin) = request.stdin.clone() {
            cmd = cmd.with_stdin(stdin);
        }
        let (Ok(started), result, Ok(ended)) =
            (now_utc_ms(), power.run_command(&cmd), now_utc_ms())
        else {
            return Err(ProcessFailure::Failed(String::from("failed to read clock")));
        };
        self.record_outcome(&request, started, ended, &result);
        match result {
            Ok(o) => Ok(ProcessRun {
                exit_code: o.exit_code(),
                stdout: o.stdout().to_owned(),
                stderr: o.stderr().to_owned(),
                started_at: format_utc_iso(started),
                ended_at: format_utc_iso(ended),
            }),
            Err(ProcessError::NotFound { executable }) => {
                Err(ProcessFailure::Refused(not_found(&executable)))
            }
            Err(ProcessError::CommandNotGranted { .. }) => Err(refused()),
            Err(err) => Err(ProcessFailure::Failed(err.to_string())),
        }
    }
}

fn dyn_world(bridge: Arc<GrantedProcess<HostProcess>>) -> Arc<dyn WorldProcess> {
    bridge
}

fn dyn_files(bridge: Arc<GrantedJsFilesBridge>) -> Arc<dyn JsFilesBridge> {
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

fn create_granted_roots(config: &HostConfig, granted: &Path) -> Result<(), String> {
    let base = files_for_dir(granted)?;
    for grants in config.spec.roster().grants.values() {
        for decl in &grants.roots {
            let result = if decl.root.split('/').all(|seg| seg.is_empty() || seg == ".") {
                base.ensure_root()
            } else {
                base.ensure_subroot(&decl.root).map(|_| ())
            };
            result.map_err(|e| {
                format!(
                    "HOME_ERROR: cannot create granted root {:?}: {e}",
                    decl.root
                )
            })?;
        }
    }
    Ok(())
}

pub(super) struct InstallationWorld {
    transport: Option<JsTransport>,
    pool: Option<Arc<super::js_transport::JsPool>>,
    bridge: Arc<GrantedProcess<HostProcess>>,
    files_bridge: Arc<GrantedJsFilesBridge>,
    network_bridge: Arc<GrantedJsNetworkBridge>,
    reader: Option<Arc<GrantedReadBridge>>,
    wake_timeout: Duration,
    poll_timeout: Duration,
    call_seq: u64,
}

impl Drop for InstallationWorld {
    fn drop(&mut self) {
        if let (Some(pool), Some(transport)) = (&self.pool, self.transport.take()) {
            pool.release(transport);
        }
    }
}

type WorldTransport = (JsTransport, Option<Arc<super::js_transport::JsPool>>);

fn acquire_world_transport(
    config: &HostConfig,
    bridges: HostBridges,
) -> Result<WorldTransport, String> {
    if let Some(pool) = &config.js_pool {
        let transport = pool
            .acquire_powers(bridges, CallDeadline::default_call())
            .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        return Ok((transport, Some(Arc::clone(pool))));
    }
    let Some((_source, module)) =
        verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))?
    else {
        return Err(String::from(
            "RUNNER_ERROR: no installation module found to fill runner points",
        ));
    };
    let transport = JsTransport::open_with_powers(&module, bridges, CallDeadline::default_call())
        .map_err(|e| format!("RUNNER_ERROR: {e}"))?;
    Ok((transport, None))
}

impl InstallationWorld {
    pub(super) fn open(config: &HostConfig, home: &InstallationHome) -> Result<Self, String> {
        let granted = home.state_dir.join(GRANTED_ROOTS_DIR);
        create_granted_roots(config, &granted)?;
        let roots = WorldRoots {
            config: config.checkout_dir.clone(),
            granted,
            artifacts: home.share_dir.join(ARTIFACTS_ROOT),
        };
        let roster = config.spec.roster().clone();
        let bridge = Arc::new(GrantedProcess::new(
            roster.clone(),
            roots.clone(),
            HostProcess::default(),
        ));
        let files_bridge = Arc::new(GrantedJsFilesBridge::new(roster.clone(), roots));
        let network_bridge = Arc::new(GrantedJsNetworkBridge::new(config));
        let reader = Arc::new(GrantedReadBridge::new(roster, home.clone()));
        let bridges = HostBridges {
            process: Some(js_process(dyn_world(Arc::clone(&bridge)))),
            files: Some(dyn_files(Arc::clone(&files_bridge))),
            network: Some(dyn_network(Arc::clone(&network_bridge))),
            read: Some(dyn_read(Arc::clone(&reader))),
        };
        let (transport, pool) = acquire_world_transport(config, bridges)?;
        let reader = declares_read(transport.declaration()).then_some(reader);
        Ok(Self {
            transport: Some(transport),
            pool,
            bridge,
            files_bridge,
            network_bridge,
            reader,
            wake_timeout: Duration::from_millis(config.seating.wake_timeout_ms),
            poll_timeout: Duration::from_millis(config.seating.poll_timeout_ms),
            call_seq: 0,
        })
    }

    fn set_read_principal<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        principal: Option<Principal>,
    ) {
        let Some(reader) = &self.reader else {
            return;
        };
        reader.set_rules(Some(data_map_to_value(engine.rules().data())));
        let view = principal.map(|principal| {
            let viewed = Viewed {
                snapshot: engine.read_snapshot(&principal),
                last_at: Some(engine.clock().now_utc_ms().as_i64()),
            };
            View { viewed, principal }
        });
        reader.set_view(view);
    }

    fn read_as<S: TrailStore, C: Clock>(&self, engine: &Engine<S, C>, seat: &str) {
        self.set_read_principal(engine, SeatId::new(seat).ok().map(Principal::Seat));
    }

    pub(super) fn read_as_case<S: TrailStore, C: Clock>(
        &self,
        engine: &Engine<S, C>,
        case_id: &CaseId,
    ) {
        self.set_read_principal(engine, Some(Principal::Case(case_id.clone())));
    }

    fn declared_runners(&mut self) -> Vec<String> {
        self.transport
            .as_mut()
            .map_or_else(Vec::new, query_runner_ids)
    }

    fn verify_runner_route(
        &mut self,
        path: &str,
        id: &str,
        options: &BTreeMap<String, ExactJson>,
    ) -> Result<(), String> {
        let Some(transport) = self.transport.as_mut() else {
            return Err(String::from("RUNNER_ERROR: runner transport closed"));
        };
        verify_runner_route_on_transport(transport, path, id, options)
            .map_err(|r| render_refusal(&r))
    }

    fn wake_id(&mut self, id: &str, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let mut args = Map::from_iter([
            (String::from("runner"), json!(id)),
            (String::from("seat"), json!(req.seat)),
            (String::from("prompt"), json!(req.prompt)),
            (
                String::from("debts"),
                Value::Array(req.debts.iter().map(ExactJson::to_value).collect()),
            ),
            (String::from("continuing"), json!(req.continuing)),
            (String::from("options"), data_map_to_value(req.options)),
        ]);
        if let Some(r) = req.runner_ref {
            args.insert(String::from("ref"), json!(r));
        }
        let val = self.exchange("runner:wake", Value::Object(args))?;
        parse_report(&val)
    }

    fn poll_id(&mut self, id: &str, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        let args = json!({ "runner": id, "ref": req.runner_ref, "options": data_map_to_value(req.options) });
        let val = self.exchange("runner:poll", args)?;
        parse_report(&val)
    }

    fn end_id(&mut self, id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        let args = json!({ "runner": id, "seat": req.seat, "ref": req.runner_ref, "options": data_map_to_value(req.options) });
        match self.exchange_frame("runner:end", args)? {
            ExchangeReply::Answer(_) => Ok(()),
            ExchangeReply::Error { code, .. } if code == RUNNER_ALREADY_ENDED => Ok(()),
            ExchangeReply::Error { rendered, .. } => Err(rendered),
        }
    }

    fn call_deadline(&self, point: &str) -> CallDeadline {
        match point {
            "runner:wake" | "runner:end" | "runtime:start" | "runtime:end" => {
                CallDeadline::start(self.wake_timeout)
            }
            "runner:poll" => CallDeadline::start(self.poll_timeout),
            _ => CallDeadline::default_call(),
        }
    }

    pub(super) fn exchange(&mut self, point: &str, args: Value) -> Result<Value, String> {
        match self.exchange_frame(point, args)? {
            ExchangeReply::Answer(value) => Ok(value),
            ExchangeReply::Error { rendered, .. } => Err(rendered),
        }
    }

    fn exchange_frame(&mut self, point: &str, args: Value) -> Result<ExchangeReply, String> {
        let code = error_code(point);
        self.call_seq = self.call_seq.saturating_add(1);
        let id = format!("r-{}", self.call_seq);
        let mut bridges: Vec<NamedBridge<'_>> = vec![
            ("process", self.bridge.as_ref()),
            ("files", self.files_bridge.as_ref()),
            ("network", self.network_bridge.as_ref()),
        ];
        if let Some(reader) = &self.reader {
            bridges.push(("read", reader.as_ref()));
        }
        let deadline = self.call_deadline(point);
        let deadline_ms = deadline_utc_ms(deadline);
        drop(self.bridge.executor().take_runs());
        let deadline_guard = self.bridge.executor().enter_deadline(deadline);
        let Some(transport) = self.transport.as_mut() else {
            return Err(String::from("RUNNER_ERROR: runner transport closed"));
        };
        let granted = exchange_granted(&bridges, point, args, |args| {
            let frame = StdioFrame::Call {
                id: id.clone(),
                point: point.to_owned(),
                args: Some(args),
                wrap: None,
            };
            transport.exchange(&frame, deadline)
        });
        drop(deadline_guard);
        if let Some(reader) = &self.reader {
            reader.clear_call();
        }
        let reply = granted
            .reply
            .as_ref()
            .map_err(|e| self.call_error(code, point, e, deadline_ms))?;
        decode_exchange_reply(point, code, &id, &granted, reply)
    }

    fn call_error(
        &self,
        code: &str,
        point: &str,
        err: &PluginError,
        deadline_ms: Option<i64>,
    ) -> String {
        let runs = self.bridge.executor().take_runs();
        let base = format!("{code}: {point}: {err}");
        if let (PluginError::Process(ProcessError::TimedOut { .. }), Some(at)) = (err, deadline_ms)
        {
            return format!("{base}; {}", ran_summary(&runs, at));
        }
        base
    }
}

const RUNNER_ALREADY_ENDED: &str = "RUNNER_ALREADY_ENDED";

enum ExchangeReply {
    Answer(Value),
    Error { code: String, rendered: String },
}

fn decode_exchange_reply(
    point: &str,
    call_code: &str,
    id: &str,
    granted: &Granted<Result<StdioFrame, PluginError>>,
    reply: &StdioFrame,
) -> Result<ExchangeReply, String> {
    match reply {
        StdioFrame::Answer { id: rid, value } if rid == id => {
            Ok(ExchangeReply::Answer(value.clone()))
        }
        StdioFrame::Error {
            id: rid,
            code,
            message,
        } if rid == id => granted.refusal_for(code, message).map_or_else(
            || {
                Ok(ExchangeReply::Error {
                    code: code.clone(),
                    rendered: map_js_err(code, message),
                })
            },
            |(_, refusal)| Err(render_refusal(refusal)),
        ),
        StdioFrame::Answer { .. }
        | StdioFrame::Error { .. }
        | StdioFrame::Call { .. }
        | StdioFrame::Declare { .. } => {
            Err(format!("{call_code}: {point}: unexpected reply frame"))
        }
    }
}

fn deadline_utc_ms(deadline: CallDeadline) -> Option<i64> {
    let timeout = i64::try_from(deadline.timeout_ms()).ok()?;
    now_utc_ms().ok().map(|now| now.saturating_add(timeout))
}

fn parse_report(val: &Value) -> Result<RunnerReport, String> {
    parse_runner_report(&val.to_string()).map_err(|e| {
        render_refusal(&cli_refusal(
            "INVALID_RUNNER_OUTPUT",
            e.to_string(),
            "work time is startedAt/endedAt; the host measures actions; use evidence.durationMs (observers).",
        ))
    })
}

fn error_code(point: &str) -> &'static str {
    if point.starts_with("source:") {
        "SOURCE_ERROR"
    } else if point.starts_with("observer:") {
        "OBSERVER_ERROR"
    } else if point.starts_with("action:") {
        "ACTION_ERROR"
    } else {
        "RUNNER_ERROR"
    }
}

fn map_js_err(code: &str, message: &str) -> String {
    let known: Option<(&'static str, &'static str)> = match code {
        "GRANT_REFUSED" => Some((
            "GRANT_REFUSED",
            "Declare the required capability on defineInstallation and grant access in roster.grants.",
        )),
        "FILES_ERROR" => Some((
            "FILES_ERROR",
            "Check the root name, relative path, and file permissions passed to powers.files.",
        )),
        "SECRET_NOT_GRANTED" => Some((
            "SECRET_NOT_GRANTED",
            "Add the secret reference to secrets on the matching method and path entry in roster.grants.",
        )),
        "SECRET_NOT_FOUND" => Some((
            "SECRET_NOT_FOUND",
            "Export the environment variable for env:NAME, or run `gh auth login` / set GH_TOKEN for github:token.",
        )),
        "SECRET_ERROR" => Some((
            "SECRET_ERROR",
            "Set the environment variable named in env:NAME to a single-line value without control characters.",
        )),
        "GITHUB_AUTH_MISSING" => Some((
            "GITHUB_AUTH_MISSING",
            "run `gh auth login`, or set GH_TOKEN",
        )),
        "INVALID_NETWORK_REQUEST" => Some((
            "INVALID_NETWORK_REQUEST",
            "Fix the URL, method, headers, or timeoutMs passed to powers.network.",
        )),
        "NETWORK_ERROR" => Some((
            "NETWORK_ERROR",
            "Check endpoint availability, TLS configuration, and timeoutMs.",
        )),
        "RUNNER_NOT_FOUND" => Some((
            "RUNNER_NOT_FOUND",
            "Install the runner executable on PATH or pick another runner in seating.",
        )),
        _ => None,
    };
    known.map_or_else(
        || format!("{code}: {message}"),
        |(static_code, fix)| render_refusal(&cli_refusal(static_code, message, fix)),
    )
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

fn not_found(executable: &str) -> Refusal {
    cli_refusal(
        "RUNNER_NOT_FOUND",
        format!("runner executable {executable:?} was not found"),
        format!(
            "Install {executable} on PATH or configure a different seating.runner (or manual: true on each role)."
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{ChildRun, HostProcess, ran_summary, resolve_process_timeout};
    use core::time::Duration;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::process::{CallDeadline, ProcessError};
    use telar_std::host::{GrantedRequest, ProcessExecutor, ProcessFailure, ProcessRequest};

    fn run(command: &str, started_ms: i64, ended_ms: i64) -> ChildRun {
        ChildRun {
            command: command.to_owned(),
            started_ms,
            ended_ms,
            at_deadline: false,
        }
    }

    fn granted(executable: &str, args: Vec<String>) -> GrantedRequest {
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new(executable, args.clone()).unwrap()],
        };
        GrantedRequest {
            grantee: String::from("test"),
            grant: GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap(),
            cwd: PathBuf::from("/"),
            request: ProcessRequest {
                executable: executable.to_owned(),
                args,
                stdin: None,
                env: BTreeMap::new(),
                cwd: None,
                timeout_ms: None,
            },
        }
    }

    #[test]
    fn ran_summary_names_each_child_and_the_one_running_at_the_deadline() {
        let runs = [
            run("bb thread show", 0, 300),
            run("bb thread turns", 300, 10_050),
        ];
        assert_eq!(
            ran_summary(&runs, 10_000),
            "ran: bb thread show 0.3s, bb thread turns 9.7s (running at deadline)"
        );
        assert_eq!(ran_summary(&[], 10_000), "ran: nothing");
    }

    #[test]
    fn host_process_records_one_run_per_child_ok_or_failed() {
        let host = HostProcess::default();
        let long = "x".repeat(50);
        let ok = host.execute(granted(
            "true",
            vec![String::from("a"), long, String::from("dropped")],
        ));
        assert!(ok.is_ok());
        let missing = host.execute(granted("telar-no-such-child", Vec::new()));
        assert!(missing.is_err());
        let runs = host.take_runs();
        let commands: Vec<&str> = runs.iter().map(|r| r.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                format!("true a {}", "x".repeat(40)).as_str(),
                "telar-no-such-child"
            ]
        );
        assert!(runs.iter().all(|r| r.ended_ms >= r.started_ms));
        assert_eq!(host.take_runs(), Vec::<ChildRun>::new());
    }

    #[test]
    fn resolve_process_timeout_defaults_clamps_and_rejects_zero() {
        let sixty = Duration::from_secs(60);
        let fifteen = Duration::from_secs(15);
        assert_eq!(resolve_process_timeout(None, sixty), Ok(sixty));
        assert_eq!(
            resolve_process_timeout(Some(0), sixty),
            Err(ProcessFailure::Failed(String::from(
                "process request timeoutMs must be at least 1"
            )))
        );
        assert_eq!(
            resolve_process_timeout(None, Duration::ZERO),
            Err(ProcessFailure::Failed(String::from(
                "process timed out: call deadline expired"
            )))
        );
        assert_eq!(
            resolve_process_timeout(Some(500), Duration::ZERO),
            Err(ProcessFailure::Failed(String::from(
                "process timed out: call deadline expired"
            )))
        );
        assert_eq!(
            resolve_process_timeout(Some(1), sixty),
            Ok(Duration::from_millis(1))
        );
        assert_eq!(
            resolve_process_timeout(Some(25_000), sixty),
            Ok(Duration::from_secs(25))
        );
        assert_eq!(resolve_process_timeout(Some(60_000), fifteen), Ok(fifteen));
        assert_eq!(resolve_process_timeout(Some(u64::MAX), sixty), Ok(sixty));
    }

    #[test]
    fn host_process_rejects_zero_timeout_and_expired_deadline_without_spawning() {
        let host = HostProcess::default();
        let mut req = granted("true", Vec::new());
        req.request.timeout_ms = Some(0);
        assert_eq!(
            host.execute(req),
            Err(ProcessFailure::Failed(String::from(
                "process request timeoutMs must be at least 1"
            )))
        );
        assert_eq!(host.take_runs(), Vec::<ChildRun>::new());

        let guard = host.enter_deadline(CallDeadline::start(Duration::ZERO));
        assert_eq!(
            host.execute(granted("true", Vec::new())),
            Err(ProcessFailure::Failed(String::from(
                "process timed out: call deadline expired"
            )))
        );
        assert_eq!(host.take_runs(), Vec::<ChildRun>::new());
        drop(guard);
        assert!(host.active_deadline().is_none());
        assert!(host.execute(granted("true", Vec::new())).is_ok());
    }

    #[test]
    fn host_process_skips_recording_pre_spawn_deadline_refusal() {
        let host = HostProcess::default();
        let req = granted("sleep-probe", vec![String::from("5")]).request;
        let _guard = host.enter_deadline(CallDeadline::start(Duration::ZERO));
        host.record_outcome(
            &req,
            100,
            105,
            &Err(ProcessError::DeadlineExpiredBeforeSpawn { timeout_ms: 1_000 }),
        );
        let skipped = host.take_runs();
        assert_eq!(skipped, Vec::<ChildRun>::new());
        assert_eq!(ran_summary(&skipped, 1_000), "ran: nothing");

        host.record_outcome(
            &req,
            100,
            1_050,
            &Err(ProcessError::TimedOut {
                timeout_ms: 1_000,
                stderr: String::new(),
            }),
        );
        let recorded = host.take_runs();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            ran_summary(&recorded, 1_000),
            "ran: sleep-probe 5 0.9s (running at deadline)"
        );
    }
}
