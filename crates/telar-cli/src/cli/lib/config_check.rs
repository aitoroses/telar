use super::args::Format;
use super::case_moves::{
    format_adoption_delta, move_lines, trail_open_failure, verify_displaced_with_module,
};
use super::config::parse_seating;
use super::configuration::{
    ConfigFailure, ScenarioPlugins, admitted_config_with, check_refusal, installation_call,
};
use super::context::authorize_cross_instance;
use super::draft::{TrailMode, close_plugins, open_trail_with};
use super::home::{CliEnv, InstallationHome, PauseState, RegisteredEntry, register_home};
use super::installation::require_current_lock;
use super::js_transport::{HostBridges, JsPool};
use super::network_bridge::GrantedJsNetworkBridge;
use super::observers::{moved_check_refusals, verify_open_case_observers};
use super::query::admit_views_for_check;
use super::refusal::cli_refusal;
use super::release::CachePolicy;
use super::show::stuck_cases;
use super::{Streams, default_evaluators, default_validators, outcome_lines};
use core::str;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{
    CasesSpec, DisplaySectionSpec, InstallationSpec, Namespace, RosterSpec, parse_exact_json,
};
use telar_js::{JsNetworkBridge, VerifiedModule};
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::load_scenario_from_str;
use telar_scenario::plugin::{PluginHost, PluginSet, PluginTransport, StdioFrame};
use telar_scenario::runner::prepare_moves;
use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};
use telar_std::host::{GrantedBridge, PieceId};
use telar_view::doc::{ColumnRole, ViewMeta};
use telar_view::render::{render_table, truncate_cell};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CheckWarning {
    path: String,
    message: String,
    fix: String,
}

struct CheckedInstallation {
    pub name: Namespace,
    pub disk_budget_bytes: u64,
    pub spec: InstallationSpec,
    pub scenario_count: usize,
    pub delta_lines: Vec<String>,
    pub stuck_lines: Vec<String>,
    pub warnings: Vec<CheckWarning>,
}

type DeltaAndStuckLines = (Vec<String>, Vec<String>);

#[derive(Clone, Copy)]
struct CheckOptions<'a> {
    cache: CachePolicy,
    expected_name: Option<&'a str>,
    registered_home: Option<&'a InstallationHome>,
}

pub(super) fn cmd_check_config(
    dir: &Path,
    format: Format,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    let cache = if cli_env.telar_seat.is_some() {
        CachePolicy::ReadOnly
    } else {
        CachePolicy::ReadWrite
    };
    let expected_name = cli_env.explicit_instance.as_deref();
    let registered_home =
        expected_name.and_then(|name| InstallationHome::resolve(name, cli_env).ok());
    let options = CheckOptions {
        cache,
        expected_name,
        registered_home: registered_home.as_ref(),
    };
    match check_config(dir, cli_env, options, streams.err) {
        Ok(checked) => {
            if cli_env.telar_seat.is_none() {
                let notice = register_home(
                    checked.name.as_str(),
                    dir,
                    Some(checked.disk_budget_bytes),
                    cli_env,
                )
                .map_err(|error| check_refusal(ConfigFailure::Failed(error)))
                .and_then(|registration| registration.notice(checked.name.as_str(), dir));
                match notice {
                    Ok(Some(line)) => writeln!(streams.err, "{line}")?,
                    Ok(None) => {}
                    Err(refusal) => return streams.refused(&refusal),
                }
            }
            write_checked_output(&checked, format, streams.out)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => streams.refused(&check_refusal(failure)),
    }
}

fn format_warning(warning: &CheckWarning) -> String {
    if warning.fix.trim().is_empty() {
        format!("WARN {}: {}", warning.path, warning.message)
    } else {
        format!(
            "WARN {}: {} (fix: {})",
            warning.path, warning.message, warning.fix
        )
    }
}

fn write_checked_output(
    checked: &CheckedInstallation,
    format: Format,
    out: &mut impl Write,
) -> io::Result<()> {
    if format == Format::Json {
        let doc = json!({
            "instance": checked.name.as_str(),
            "ok": true,
            "scenarios": checked.scenario_count,
            "cases": checked.spec.version().cases_hash().to_string(),
            "warnings": checked.warnings,
        });
        return writeln!(out, "{doc}");
    }
    for line in &checked.delta_lines {
        writeln!(out, "{line}")?;
    }
    writeln!(
        out,
        "CHECKED {} ({} scenarios, replay ok, cases {})",
        checked.name,
        checked.scenario_count,
        checked.spec.version().cases_hash()
    )?;
    for warning in &checked.warnings {
        writeln!(out, "{}", format_warning(warning))?;
    }
    for line in &checked.stuck_lines {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

enum InstanceCheckOutcome {
    Ok(Vec<CheckWarning>),
    Paused,
    Error(String),
}

struct InstanceCheck {
    instance: String,
    outcome: InstanceCheckOutcome,
}

pub(super) fn cmd_check_all<O: Write, E: Write>(
    format: Format,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = authorize_cross_instance(cli_env) {
        return streams.refused(&refusal);
    }
    let entries = match InstallationHome::list_registered(cli_env) {
        Ok(entries) => entries,
        Err(msg) => {
            return streams.refused(&cli_refusal(
                "HOME_ERROR",
                msg,
                "Check HOME and the XDG directories.",
            ));
        }
    };
    let items: Vec<InstanceCheck> = entries
        .iter()
        .map(|entry| check_registered_entry(entry, cli_env))
        .collect();
    let any_failed = items
        .iter()
        .any(|item| matches!(item.outcome, InstanceCheckOutcome::Error(_)));
    let rendered = if format == Format::Json {
        let rows: Vec<Value> = items.iter().map(instance_check_json).collect();
        json!({ "instances": rows }).to_string()
    } else {
        render_check_all_table(&items)
    };
    writeln!(streams.out, "{rendered}")?;
    Ok(if any_failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn check_registered_entry(entry: &RegisteredEntry, cli_env: &CliEnv) -> InstanceCheck {
    match entry {
        RegisteredEntry::Invalid { home, error } => InstanceCheck {
            instance: home.name.clone(),
            outcome: InstanceCheckOutcome::Error(format!("INVALID_REGISTRATION: {error}")),
        },
        RegisteredEntry::Valid(reg) if reg.paused == PauseState::Paused => InstanceCheck {
            instance: reg.home.name.clone(),
            outcome: InstanceCheckOutcome::Paused,
        },
        RegisteredEntry::Valid(reg) => {
            let mut scratch_err = Vec::new();
            let options = CheckOptions {
                cache: CachePolicy::ReadOnly,
                expected_name: Some(&reg.home.name),
                registered_home: Some(&reg.home),
            };
            let outcome = match check_config(&reg.config_dir, cli_env, options, &mut scratch_err) {
                Ok(checked) => InstanceCheckOutcome::Ok(checked.warnings),
                Err(failure) => {
                    let refusal = check_refusal(failure);
                    InstanceCheckOutcome::Error(format!(
                        "{}: {}",
                        refusal.code(),
                        refusal.message()
                    ))
                }
            };
            InstanceCheck {
                instance: reg.home.name.clone(),
                outcome,
            }
        }
    }
}

fn instance_check_json(item: &InstanceCheck) -> Value {
    let mut map = Map::new();
    map.insert(String::from("instance"), json!(item.instance));
    match &item.outcome {
        InstanceCheckOutcome::Ok(warnings) => {
            map.insert(String::from("ok"), json!(true));
            map.insert(String::from("warnings"), json!(warnings));
        }
        InstanceCheckOutcome::Paused => {
            map.insert(String::from("ok"), json!(true));
            map.insert(String::from("paused"), json!(true));
        }
        InstanceCheckOutcome::Error(error) => {
            map.insert(String::from("ok"), json!(false));
            map.insert(String::from("error"), json!(error));
        }
    }
    Value::Object(map)
}

fn format_warn_status(count: usize) -> String {
    if count == 1 {
        String::from("ok (1 warning)")
    } else {
        format!("ok ({count} warnings)")
    }
}

fn check_all_warning_lines(items: &[InstanceCheck]) -> Vec<String> {
    let mut lines = Vec::new();
    for item in items {
        if let InstanceCheckOutcome::Ok(warnings) = &item.outcome {
            for warning in warnings {
                lines.push(format!("{}: {}", item.instance, format_warning(warning)));
            }
        }
    }
    lines
}

fn render_check_all_table(items: &[InstanceCheck]) -> String {
    if items.is_empty() {
        return String::from("No registered instances.");
    }
    let headers = ["INSTANCE", "STATUS", "ERROR"];
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let (status, error) = match &item.outcome {
                InstanceCheckOutcome::Ok(warnings) if warnings.is_empty() => {
                    (String::from("ok"), String::from("-"))
                }
                InstanceCheckOutcome::Ok(warnings) => {
                    (format_warn_status(warnings.len()), String::from("-"))
                }
                InstanceCheckOutcome::Paused => (String::from("paused"), String::from("-")),
                InstanceCheckOutcome::Error(e) => (String::from("error"), truncate_cell(e, 60)),
            };
            vec![item.instance.clone(), status, error]
        })
        .collect();
    let mut out = render_table(&headers, &rows);
    let warn_lines = check_all_warning_lines(items);
    if !warn_lines.is_empty() {
        out.push('\n');
        out.push_str(&warn_lines.join("\n"));
    }
    out
}

fn check_config(
    dir: &Path,
    cli_env: &CliEnv,
    options: CheckOptions<'_>,
    err: &mut impl Write,
) -> Result<CheckedInstallation, ConfigFailure> {
    let mut admitted = admitted_config_with(dir, options.cache)?;
    if let Some(expected) = options.expected_name
        && admitted.name.as_str() != expected
    {
        return Err(ConfigFailure::Refused(cli_refusal(
            "CONFIG_NAME_CHANGED",
            format!(
                "host.json names {expected} but telar.config.ts names {}",
                admitted.name
            ),
            "Run telar check in the configuration directory to re-register it.",
        )));
    }
    require_current_lock(dir, &admitted.lock).map_err(ConfigFailure::Refused)?;
    if cli_env.telar_seat.is_none() {
        super::host_lease::check_links(cli_env, admitted.name.as_str(), &admitted.config)?;
    }
    let mut transport = admitted.take_or_open_transport()?;
    let views = admit_views_for_check(&mut transport).map_err(ConfigFailure::Refused)?;
    validate_declared_sections(admitted.spec.cases(), &views).map_err(ConfigFailure::Refused)?;
    let pack = installation_call(&mut transport, "install:pack", &admitted.config)?;
    let warn_mode = warn_mode_of(transport.declaration());
    let plugins =
        ScenarioPlugins::from_transport(&admitted.source, admitted.module.clone(), transport)?;
    let scenario_count = run_pack(&admitted.raw_spec, &admitted.config, pack, &plugins)?;
    let (delta_lines, stuck_lines) = check_trail_compatibility(
        (&admitted.name, &admitted.spec, &admitted.module),
        &admitted.config,
        &plugins.default,
        (options.registered_home, cli_env),
        err,
    )?;
    let warnings = collect_check_warnings(
        WarnContext {
            pool: plugins.pool(),
            config: &admitted.config,
            declared: &admitted.declared,
            roster: admitted.spec.roster(),
        },
        warn_mode,
    );
    Ok(CheckedInstallation {
        name: admitted.name,
        disk_budget_bytes: admitted.disk_budget_bytes,
        spec: admitted.spec,
        scenario_count,
        delta_lines,
        stuck_lines,
        warnings,
    })
}

#[derive(Clone, Copy)]
enum WarnMode {
    Disabled,
    Isolated,
    WithNetwork,
}

#[derive(Clone, Copy)]
struct WarnContext<'a> {
    pool: &'a Arc<JsPool>,
    config: &'a Value,
    declared: &'a Namespace,
    roster: &'a RosterSpec,
}

fn warn_mode_of(declaration: &StdioFrame) -> WarnMode {
    let StdioFrame::Declare {
        capabilities,
        fills,
        ..
    } = declaration
    else {
        return WarnMode::Disabled;
    };
    if !fills.iter().any(|f| f == "install:warn") {
        return WarnMode::Disabled;
    }
    if capabilities.iter().any(|c| c == "network") {
        WarnMode::WithNetwork
    } else {
        WarnMode::Isolated
    }
}

fn collect_check_warnings(ctx: WarnContext<'_>, mode: WarnMode) -> Vec<CheckWarning> {
    if matches!(mode, WarnMode::Disabled) {
        return Vec::new();
    }
    let call = StdioFrame::Call {
        id: String::from("install:warn"),
        point: String::from("install:warn"),
        args: Some(json!({ "config": ctx.config })),
        wrap: None,
    };
    let reply = match mode {
        WarnMode::Disabled => return Vec::new(),
        WarnMode::Isolated => call_warn_isolated(ctx.pool, &call),
        WarnMode::WithNetwork => call_warn_with_network(ctx, &call),
    };
    decode_warn_reply(reply)
}

fn call_warn_isolated(pool: &Arc<JsPool>, call: &StdioFrame) -> Result<StdioFrame, String> {
    let mut transport = pool
        .acquire_powers(HostBridges::default(), CallDeadline::default_call())
        .map_err(|err| err.to_string())?;
    let reply = transport
        .exchange(call, CallDeadline::default_call())
        .map_err(|err| err.to_string());
    pool.release(transport);
    reply
}

fn dyn_network(bridge: Arc<GrantedJsNetworkBridge>) -> Arc<dyn JsNetworkBridge> {
    bridge
}

fn call_warn_with_network(ctx: WarnContext<'_>, call: &StdioFrame) -> Result<StdioFrame, String> {
    let bridge = Arc::new(GrantedJsNetworkBridge::new_read_only(ctx.roster.clone()));
    let bridges = HostBridges {
        network: Some(dyn_network(Arc::clone(&bridge))),
        ..HostBridges::default()
    };
    let mut transport = ctx
        .pool
        .acquire_powers(bridges, CallDeadline::default_call())
        .map_err(|err| err.to_string())?;
    bridge.call_as(Some(PieceId::install_warn(ctx.declared.as_str())));
    let reply = transport
        .exchange(call, CallDeadline::default_call())
        .map_err(|err| err.to_string());
    bridge.call_as(None);
    ctx.pool.release(transport);
    reply
}

fn is_unhandled_point(code: &str) -> bool {
    matches!(
        code,
        "UNKNOWN_POINT" | "UNHANDLED_POINT" | "UNSUPPORTED_POINT"
    )
}

fn warn_probe_degraded(message: String) -> Vec<CheckWarning> {
    vec![CheckWarning {
        path: String::from("check.warn"),
        message,
        fix: String::from(
            "Retry when the warning probe or network is available, or fix the installation's warn hook.",
        ),
    }]
}

fn decode_warn_reply(reply: Result<StdioFrame, String>) -> Vec<CheckWarning> {
    match reply {
        Ok(StdioFrame::Answer { id, value }) if id == "install:warn" => {
            match serde_json::from_value::<Vec<CheckWarning>>(value) {
                Ok(warnings) => warnings,
                Err(err) => warn_probe_degraded(format!("invalid install:warn reply: {err}")),
            }
        }
        Ok(StdioFrame::Error { id, code, .. })
            if id == "install:warn" && is_unhandled_point(&code) =>
        {
            Vec::new()
        }
        Ok(StdioFrame::Error { id, code, message }) if id == "install:warn" => {
            warn_probe_degraded(format!("{code}: {message}"))
        }
        Ok(
            StdioFrame::Answer { .. }
            | StdioFrame::Error { .. }
            | StdioFrame::Call { .. }
            | StdioFrame::Declare { .. },
        ) => warn_probe_degraded(String::from("install:warn returned an unexpected frame")),
        Err(err) => warn_probe_degraded(format!("warning probe failed: {err}")),
    }
}

fn validate_declared_sections(cases: &CasesSpec, views: &[ViewMeta]) -> Result<(), Refusal> {
    for (pname, proto) in cases.protocols() {
        if let Some(display) = &proto.display {
            for (idx, sec) in display.sections.iter().enumerate() {
                let loc = format!("protocols.{pname}.display.sections[{idx}]");
                validate_one_section(&loc, sec, views)?;
            }
        }
    }
    for (rname, per_proto) in cases.role_protocol_briefs() {
        for (pname, brief) in per_proto {
            for (idx, sec) in brief.sections.iter().enumerate() {
                let loc = format!("roles.{rname}.brief.{pname}.sections[{idx}]");
                validate_one_section(&loc, sec, views)?;
            }
        }
    }
    Ok(())
}

fn validate_one_section(
    loc: &str,
    sec: &DisplaySectionSpec,
    views: &[ViewMeta],
) -> Result<(), Refusal> {
    let Some(meta) = views.iter().find(|v| v.name == sec.view.as_str()) else {
        return Err(cli_refusal(
            "INVALID_SECTION",
            format!("{loc}: unknown view {:?}", sec.view.as_str()),
            "Reference a view declared by the installation.",
        ));
    };
    for arg_name in sec.args.keys() {
        if !meta.args.iter().any(|a| &a.name == arg_name) {
            return Err(cli_refusal(
                "INVALID_SECTION",
                format!(
                    "{loc}: unknown argument {arg_name:?} for view {:?}",
                    meta.name
                ),
                format!("Pass only arguments declared by view {:?}.", meta.name),
            ));
        }
    }
    for req in &meta.args {
        if !sec.args.contains_key(&req.name) {
            return Err(cli_refusal(
                "INVALID_SECTION",
                format!(
                    "{loc}: missing argument {:?} for view {:?}",
                    req.name, meta.name
                ),
                format!(
                    "Bind argument {:?} in {loc}.args (using \"$case\", \"$parent\", or {{ \"$field\": ... }}).",
                    req.name
                ),
            ));
        }
    }
    validate_section_show(loc, sec, meta)
}

fn validate_section_show(
    loc: &str,
    sec: &DisplaySectionSpec,
    meta: &ViewMeta,
) -> Result<(), Refusal> {
    let Some(cols) = &sec.show else {
        return Ok(());
    };
    for col in cols {
        match meta.columns.get(col) {
            None => {
                return Err(cli_refusal(
                    "INVALID_SECTION",
                    format!(
                        "{loc}: unknown show column {col:?} for view {:?}",
                        meta.name
                    ),
                    format!("Use column names declared by view {:?}.", meta.name),
                ));
            }
            Some(role) if ColumnRole::is_json(role) => {
                return Err(cli_refusal(
                    "INVALID_SECTION",
                    format!(
                        "{loc}: show column {col:?} has role \"json\" on view {:?}",
                        meta.name
                    ),
                    "Remove json-only columns from section show.",
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn check_trail_compatibility(
    (name, spec, module): (&Namespace, &InstallationSpec, &VerifiedModule),
    config: &Value,
    plugin_set: &PluginSet,
    (registered_home, cli_env): (Option<&InstallationHome>, &CliEnv),
    err: &mut impl Write,
) -> Result<DeltaAndStuckLines, ConfigFailure> {
    let home = match registered_home {
        Some(home) => home.clone(),
        None => match InstallationHome::resolve(name.as_str(), cli_env) {
            Ok(home) => home,
            Err(_) => return Ok((Vec::new(), Vec::new())),
        },
    };
    match home.probe_trail() {
        Ok(false) => return Ok((Vec::new(), Vec::new())),
        Ok(true) => {}
        Err(msg) => return Err(ConfigFailure::Failed(msg)),
    }
    let seating = parse_exact_json(&config.to_string())
        .ok()
        .and_then(|exact| parse_seating(exact.get("seating")).ok())
        .unwrap_or_default();
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let opened = open_trail_with(&home, TrailMode::ReadOnly, plugins, Some(spec))
        .map_err(trail_open_failure)?;
    let plan = opened.engine.plan_adoption(spec);
    let preflight = verify_displaced_with_module(module, &home, &opened, Some(&seating));
    let observers = verify_open_case_observers(module, &opened);
    let stuck = stuck_cases(&opened.engine, &home.read_gate_faults(err));
    let prepared = prepare_moves(&opened.engine, &opened.plugins, spec.cases());
    let refused = moved_check_refusals(module, &opened, (&prepared.moves, spec.cases()));
    drop(close_plugins(&opened.plugins, err));
    let plan = plan.map_err(|e| ConfigFailure::Refused(e.to_refusal()))?;
    if let Some(refusal) = preflight?.or(observers?) {
        return Err(ConfigFailure::Refused(refusal));
    }
    let moves = move_lines(&opened.engine, prepared, (spec.cases(), &refused?));
    let stuck_lines = (stuck.into_iter())
        .filter(|s| !s.waits.is_empty())
        .map(|s| format!("STUCK {} {}", s.case, s.waits.join("; ")))
        .chain(moves)
        .collect();
    Ok((format_adoption_delta(&plan), stuck_lines))
}

fn run_pack(
    spec: &Value,
    config: &Value,
    pack: Value,
    plugins: &ScenarioPlugins,
) -> Result<usize, String> {
    let Value::Array(scenarios) = pack else {
        return Err(String::from("install:pack: expected an array of scenarios"));
    };
    let count = scenarios.len();
    for scenario in scenarios {
        let Value::Object(mut scenario) = scenario else {
            return Err(String::from("install:pack: expected a scenario object"));
        };
        scenario.insert(String::from("spec"), spec.clone());
        scenario.insert(String::from("config"), config.clone());
        let loaded = load_scenario_from_str(&Value::Object(scenario).to_string(), None, "")
            .map_err(|issues| {
                issues
                    .into_iter()
                    .map(|issue| issue.to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
        let scoped = plugins.for_scenario(&loaded);
        let active = scoped.as_ref().unwrap_or(&plugins.default);
        let options = RunOptions::in_memory(default_validators())
            .with_evaluators(default_evaluators())
            .with_plugins(Some(active));
        let outcome = run_loaded_scenario(&loaded, options);
        if !matches!(outcome, ScenarioOutcome::Passed { .. }) {
            let (label, lines) = outcome_lines(&outcome);
            return Err(format!("{label} {}: {}", loaded.id, lines.join("; ")));
        }
    }
    Ok(count)
}
