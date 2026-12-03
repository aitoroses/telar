use super::config::parse_seating;
use super::config_imports::{ImportRef, exports_declare, exports_value, parse_imports};
use super::context::authorize_cross_instance;
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_with};
use super::home::{
    CliEnv, InstallationHome, PauseState, RegisteredEntry, files_for_dir, register_home,
};
use super::host_runner::check_displaced_cleanup_routes;
use super::installation::{
    CONFIG, LOCK, LoadedImport, candidate_lock, locked_hashes, plugin_factory,
    plugin_factory_with_transport, prepare_module, read_module_in, read_module_in_with,
    require_current_lock, verify_source,
};
use super::js_transport::{JsFactory, JsTransport, WorldStubs, installation_capabilities};
use super::observers::validate_observers_with_installation;
use super::refusal::{cli_refusal, render_refusal};
use super::release::{CachePolicy, GitHubRelease, telar_cache};
use super::runner_impl::{
    uncovered_owing_roles, validate_seating_with_installation, verify_runner_route_on_transport,
};
use super::sdk::{
    PathMapping, TYPES_DIR, add_sdk_types, is_sdk_module_key, is_sdk_specifier,
    materialize_sdk_types, sdk_js_modules,
};
use super::seam_ids::{admit_installation_actions, admit_seam_ids};
use super::sources::validate_sources_with_installation;
use super::table::{OutputFormat, render_table, truncate_cell, wants_json};
use super::typescript::{TS_CONFIG, TSRS_VERSION, check_types, strip_types};
use super::{
    Streams, default_evaluators, default_validators, grant_for_path, normalize_lexical,
    outcome_lines,
};
use core::str;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use telar_core::case::{AdoptionPlan, Refusal};
use telar_core::protocol::{
    InstallationSpec, Namespace, StoredInstallationSpec, parse_exact_json, sha256_bytes_hex,
    sha256_hex,
};
use telar_js::{Limits, ModuleSource, VerifiedModule, eval_config_module};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::{LoadedScenario, load_scenario_from_str};
use telar_scenario::plugin::{DeclaredPlugin, PluginHost, PluginSet, PluginTransport, StdioFrame};
use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

const TS_CONFIG_PATH: &str = "tsconfig.json";

pub(super) struct CheckedInstallation {
    pub name: Namespace,
    pub spec: InstallationSpec,
    pub scenario_count: usize,
    pub delta_lines: Vec<String>,
}

pub(super) enum ConfigFailure {
    Failed(String),
    Refused(Refusal),
}

impl From<String> for ConfigFailure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

struct CollectedModule {
    bytes: Vec<u8>,
    text: String,
    runtime: bool,
}

struct EvaluatedCheck {
    config: Value,
    loaded_imports: Vec<String>,
}

pub(super) fn cmd_init(
    source: &str,
    cwd: &Path,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match init(source, cwd) {
        Ok(namespace) => {
            if let Err(error) = register_home(namespace.as_str(), cwd, cli_env) {
                return refuse(
                    streams.err,
                    "INIT_FAILED",
                    &error,
                    "Check HOME and the XDG directories.",
                );
            }
            writeln!(streams.out, "INITIALIZED {CONFIG}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(ConfigFailure::Refused(refusal)) => refused(streams.err, &refusal),
        Err(ConfigFailure::Failed(error)) => refuse(
            streams.err,
            "INIT_FAILED",
            &error,
            "Check the installation path and working directory.",
        ),
    }
}

#[derive(Clone, Copy)]
struct CheckOptions<'a> {
    cache: CachePolicy,
    expected_name: Option<&'a str>,
    registered_home: Option<&'a InstallationHome>,
}

pub(super) fn cmd_check_config(
    dir: &Path,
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
            if cli_env.telar_seat.is_none()
                && let Err(error) = register_home(checked.name.as_str(), dir, cli_env)
            {
                return refused(streams.err, &check_refusal(ConfigFailure::Failed(error)));
            }
            for line in checked.delta_lines {
                writeln!(streams.out, "{line}")?;
            }
            writeln!(
                streams.out,
                "CHECKED {} ({} scenarios, replay ok, cases {})",
                checked.name,
                checked.scenario_count,
                checked.spec.version().cases_hash()
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => refused(streams.err, &check_refusal(failure)),
    }
}

enum InstanceCheckOutcome {
    Ok,
    Paused,
    Error(String),
}

struct InstanceCheck {
    instance: String,
    outcome: InstanceCheckOutcome,
}

pub(super) fn cmd_check_all<O: Write, E: Write>(
    format: OutputFormat,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = authorize_cross_instance(cli_env) {
        return refused(streams.err, &refusal);
    }
    let entries = match InstallationHome::list_registered(cli_env) {
        Ok(entries) => entries,
        Err(msg) => {
            return refused(
                streams.err,
                &cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."),
            );
        }
    };
    let items: Vec<InstanceCheck> = entries
        .iter()
        .map(|entry| check_registered_entry(entry, cli_env))
        .collect();
    let any_failed = items
        .iter()
        .any(|item| matches!(item.outcome, InstanceCheckOutcome::Error(_)));
    let rendered = if wants_json(format, cli_env.terminal) {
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
                Ok(_) => InstanceCheckOutcome::Ok,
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
        InstanceCheckOutcome::Ok => {
            map.insert(String::from("ok"), json!(true));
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

fn render_check_all_table(items: &[InstanceCheck]) -> String {
    if items.is_empty() {
        return String::from("No registered instances.");
    }
    let headers = ["INSTANCE", "STATUS", "ERROR"];
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let (status, error) = match &item.outcome {
                InstanceCheckOutcome::Ok => ("ok", String::from("-")),
                InstanceCheckOutcome::Paused => ("paused", String::from("-")),
                InstanceCheckOutcome::Error(e) => ("error", truncate_cell(e, 60)),
            };
            vec![item.instance.clone(), status.to_owned(), error]
        })
        .collect();
    render_table(&headers, &rows)
}

fn check_refusal(failure: ConfigFailure) -> Refusal {
    match failure {
        ConfigFailure::Refused(refusal) => refusal,
        ConfigFailure::Failed(error) => cli_refusal(
            "CHECK_FAILED",
            error,
            "Fix the configuration or the installation and run telar check.",
        ),
    }
}

pub(super) struct HostAdmitted {
    pub config: Value,
    pub spec: InstallationSpec,
    pub plugins: PluginSet,
    pub loaded_imports: Vec<LoadedImport>,
    pub local_imports: BTreeMap<String, String>,
    pub config_hash: String,
}

pub(super) fn admit_config_for_host(dir: &Path) -> Result<HostAdmitted, Refusal> {
    let admitted = admitted_config(dir).map_err(check_refusal)?;
    let plugins =
        configured_plugins_with_transport(&admitted.source, admitted.module, admitted.transport)
            .map_err(|err| check_refusal(ConfigFailure::Failed(err)))?;
    Ok(HostAdmitted {
        config: admitted.config,
        spec: admitted.spec,
        plugins,
        loaded_imports: admitted.loaded_imports,
        local_imports: admitted.local_imports,
        config_hash: admitted.config_hash,
    })
}

pub(super) fn refuse(
    err: &mut impl Write,
    code: &'static str,
    message: &str,
    fix: &'static str,
) -> io::Result<ExitCode> {
    refused(err, &cli_refusal(code, message, fix))
}

fn refused(err: &mut impl Write, refusal: &Refusal) -> io::Result<ExitCode> {
    writeln!(err, "{}", render_refusal(refusal))?;
    Ok(ExitCode::from(1))
}

pub(super) fn require_named_export(
    source: &str,
    text: &str,
    name: &str,
) -> Result<(), ConfigFailure> {
    if exports_value(text, name) {
        return Ok(());
    }
    let quoted = serde_json::to_string(name).map_err(|err| err.to_string())?;
    Err(ConfigFailure::Refused(cli_refusal(
        "INSTALLATION_EXPORT_MISSING",
        format!("{source} declares installation {quoted} but exports nothing under that name"),
        format!(
            "Export the installation under its own name: export {{ installation as {quoted} }};"
        ),
    )))
}

fn init(source: &str, cwd: &Path) -> Result<Namespace, ConfigFailure> {
    let files = files_for_dir(cwd)?;
    let path = CONFIG;
    match files.read_to_string(path) {
        Err(FilesError::NotFound { .. }) => {}
        Ok(_) => return Err(format!("{CONFIG} already exists").into()),
        Err(err) => return Err(err.to_string().into()),
    }
    let bytes = read_module_in(cwd, source).map_err(|err| unreadable_installation(source, err))?;
    let module = prepare_module(source, verify_source(source, &bytes)?)?;
    let lock = candidate_lock([(source, bytes.as_slice())])?;
    let (namespace, _) = plugin_factory(source, module.clone())?;
    let text = str::from_utf8(&bytes).map_err(|err| format!("{source}: {err}"))?;
    require_named_export(source, text, namespace.as_str())?;
    let name = serde_json::to_string(namespace.as_str()).map_err(|err| err.to_string())?;
    let specifier = serde_json::to_string(source).map_err(|err| err.to_string())?;
    let minimal = format!(
        "import {{ {name} as installation }} from {specifier};\n\nexport default installation.config({{ name: {name} }});\n"
    );
    let uncovered = init_uncovered_roles(cwd, &minimal, &module, namespace.as_str());
    let config = render_init_config(&name, &specifier, &uncovered)?;
    let path_mappings = write_editor_types(&files, [source])?;
    let ts_config = add_types_paths(&path_mappings)?;
    write_if_same(&files, TS_CONFIG_PATH, &ts_config)?;
    write_if_same(&files, LOCK, &lock)?;
    write_if_same(&files, path, &config)?;
    Ok(namespace)
}

fn init_uncovered_roles(
    cwd: &Path,
    minimal_config: &str,
    module: &VerifiedModule,
    namespace: &str,
) -> Vec<String> {
    let config = collect_modules(cwd, minimal_config)
        .and_then(|collected| evaluate_for_check(minimal_config, &collected))
        .map_or_else(|_| json!({ "name": namespace }), |ev| ev.config);
    let Ok(mut transport) = JsTransport::open(module, CallDeadline::default_call()) else {
        return Vec::new();
    };
    let Ok(raw_spec) = installation_call(&mut transport, "install:spec", &config) else {
        return Vec::new();
    };
    let Ok(spec) = admit_spec(&raw_spec) else {
        return Vec::new();
    };
    let seating = parse_exact_json(&config.to_string())
        .ok()
        .and_then(|exact| parse_seating(exact.get("seating")).ok())
        .unwrap_or_default();
    uncovered_owing_roles(&seating, &spec)
}

fn is_ts_ident(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn render_init_config(
    quoted_name: &str,
    quoted_specifier: &str,
    uncovered: &[String],
) -> Result<String, String> {
    if uncovered.is_empty() {
        return Ok(format!(
            "import {{ {quoted_name} as installation }} from {quoted_specifier};\n\nexport default installation.config({{ name: {quoted_name} }});\n"
        ));
    }
    let mut role_lines = Vec::with_capacity(uncovered.len());
    for role in uncovered {
        let key = if is_ts_ident(role) {
            role.clone()
        } else {
            serde_json::to_string(role).map_err(|err| err.to_string())?
        };
        role_lines.push(format!("      {key}: {{ manual: true }},"));
    }
    let roles = role_lines.join("\n");
    Ok(format!(
        "import {{ {quoted_name} as installation }} from {quoted_specifier};\n\nexport default installation.config({{\n  name: {quoted_name},\n  seating: {{\n    roles: {{\n{roles}\n    }},\n  }},\n}});\n"
    ))
}

fn write_editor_types<'a>(
    files: &FilesPower,
    sources: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<PathMapping>, String> {
    let mut path_mappings = materialize_sdk_types(files)?;
    for source in sources {
        let Some(release) = GitHubRelease::parse(source)? else {
            continue;
        };
        let (types, _) = release.declarations()?;
        let target = format!("{TYPES_DIR}/{}.d.mts", sha256_hex(source));
        files
            .write_string(&target, &types)
            .map_err(|err| err.to_string())?;
        path_mappings.push(PathMapping {
            specifier: source.to_owned(),
            target: format!("./{target}"),
        });
    }
    Ok(path_mappings)
}

fn unreadable_installation(source: &str, error: String) -> ConfigFailure {
    match GitHubRelease::parse(source) {
        Ok(Some(release)) => ConfigFailure::Refused(cli_refusal(
            "INSTALLATION_RELEASE",
            error,
            release.missing_fix(),
        )),
        _ => ConfigFailure::Failed(error),
    }
}

fn write_if_same(files: &FilesPower, path: &str, text: &str) -> Result<(), String> {
    let created = files
        .write_new_string(path, text)
        .map_err(|err| err.to_string())?;
    if created || files.read_to_string(path).map_err(|err| err.to_string())? == text {
        Ok(())
    } else {
        Err(format!("{path} already exists with different contents"))
    }
}

struct AdmittedConfig {
    name: Namespace,
    config: Value,
    source: String,
    module: VerifiedModule,
    transport: JsTransport,
    raw_spec: Value,
    spec: InstallationSpec,
    lock: String,
    loaded_imports: Vec<LoadedImport>,
    local_imports: BTreeMap<String, String>,
    config_hash: String,
}

fn admit_world(
    transport: &mut JsTransport,
    config: &Value,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    admit_seam_ids(spec)?;
    validate_seating_with_installation(transport, config, spec)?;
    validate_sources_with_installation(transport, config, spec)?;
    validate_observers_with_installation(transport, spec)?;
    admit_installation_actions(transport, spec)
}

fn admitted_config(dir: &Path) -> Result<AdmittedConfig, ConfigFailure> {
    admitted_config_with(dir, CachePolicy::ReadWrite)
}

fn admitted_config_with(dir: &Path, cache: CachePolicy) -> Result<AdmittedConfig, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let config_text = files
        .read_to_string(CONFIG)
        .map_err(|err| format!("{CONFIG}: {err}"))?;
    let config_hash = sha256_bytes_hex(config_text.as_bytes());
    let collected = collect_modules_with(dir, &config_text, cache)?;
    check_config_types(dir, &config_text, &collected, cache)?;
    let evaluated = evaluate_for_check(&config_text, &collected)?;
    for source in &evaluated.loaded_imports {
        if !collected.contains_key(source) {
            return Err(format!("CONFIG_EVALUATION: unknown loaded module {source:?}").into());
        }
    }
    let loaded_imports = pinned_imports(&collected, &evaluated.loaded_imports);
    let local_imports = local_import_hashes(&collected);
    let lock = lock_for(&loaded_imports)?;
    let (source, module) = select_installation(&evaluated.loaded_imports, &collected)?;
    let text = collected
        .get(&source)
        .map_or("", |collected_module| collected_module.text.as_str());
    let config = evaluated.config;
    let name = config_name(&config)?;
    let mut transport =
        JsTransport::open(&module, CallDeadline::default_call()).map_err(|err| err.to_string())?;
    let declared = DeclaredPlugin::installation_namespace(transport.declaration())
        .map_err(|err| format!("INSTALLATION_PLUGIN: {source}: {err}"))?;
    require_named_export(&source, text, declared.as_str())?;
    admit_configuration(&mut transport, &config)?;
    let raw_spec = installation_call(&mut transport, "install:spec", &config)?;
    let spec = admit_spec(&raw_spec)?;
    admit_world(&mut transport, &config, &spec).map_err(ConfigFailure::Refused)?;
    Ok(AdmittedConfig {
        name,
        config,
        source,
        module,
        transport,
        raw_spec,
        spec,
        lock,
        loaded_imports,
        local_imports,
        config_hash,
    })
}

fn local_import_hashes(collected: &BTreeMap<String, CollectedModule>) -> BTreeMap<String, String> {
    collected
        .iter()
        .filter(|(source, _)| source.starts_with("./") || source.starts_with("../"))
        .map(|(source, module)| (source.clone(), sha256_bytes_hex(&module.bytes)))
        .collect()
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
    let pack = installation_call(&mut admitted.transport, "install:pack", &admitted.config)?;
    let plugins = ScenarioPlugins::from_transport(
        &admitted.source,
        admitted.module.clone(),
        admitted.transport,
    )?;
    let scenario_count = run_pack(&admitted.raw_spec, &admitted.config, pack, &plugins)?;
    let delta_lines = check_trail_compatibility(
        (&admitted.name, &admitted.spec, &admitted.module),
        &plugins.default,
        options.registered_home,
        cli_env,
        err,
    )?;
    Ok(CheckedInstallation {
        name: admitted.name,
        spec: admitted.spec,
        scenario_count,
        delta_lines,
    })
}

fn check_trail_compatibility(
    (name, spec, module): (&Namespace, &InstallationSpec, &VerifiedModule),
    plugin_set: &PluginSet,
    registered_home: Option<&InstallationHome>,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<Vec<String>, ConfigFailure> {
    let home = match registered_home {
        Some(home) => home.clone(),
        None => match InstallationHome::resolve(name.as_str(), cli_env) {
            Ok(home) => home,
            Err(_) => return Ok(Vec::new()),
        },
    };
    match home.probe_trail() {
        Ok(false) => return Ok(Vec::new()),
        Ok(true) => {}
        Err(msg) => return Err(ConfigFailure::Failed(msg)),
    }
    let trail = home.trail_path_str()?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let opened = open_trail_with(&trail, TrailMode::ReadOnly, plugins, Some(spec))
        .map_err(trail_open_failure)?;
    let plan = opened.engine.plan_adoption(spec);
    let preflight = if plan.as_ref().is_ok_and(AdoptionPlan::has_changes) {
        verify_displaced_for_check(module, &home, &opened)
    } else {
        Ok(None)
    };
    drop(close_plugins(&opened.plugins, err));
    let plan = plan.map_err(|e| ConfigFailure::Refused(e.to_refusal()))?;
    if let Some(refusal) = preflight? {
        return Err(ConfigFailure::Refused(refusal));
    }
    Ok(format_adoption_delta(&plan))
}

fn verify_displaced_for_check(
    module: &VerifiedModule,
    home: &InstallationHome,
    opened: &OpenedTrail,
) -> Result<Option<Refusal>, String> {
    let mut transport: Option<JsTransport> = None;
    check_displaced_cleanup_routes(home, opened, |path, route| {
        if transport.is_none() {
            transport = Some(
                JsTransport::open(module, CallDeadline::default_call())
                    .map_err(|e| e.to_string())?,
            );
        }
        let Some(active) = transport.as_mut() else {
            return Err(String::from("RUNNER_ERROR: failed to initialize JS runner"));
        };
        verify_runner_route_on_transport(active, path, &route.runner, &route.options)
            .map_err(|r| render_refusal(&r))
    })
}

fn trail_open_failure(msg: String) -> ConfigFailure {
    if let Some(detail) = msg.strip_prefix("PLUGIN_REQUIRED: ") {
        return ConfigFailure::Refused(cli_refusal(
            "PLUGIN_REQUIRED",
            detail,
            "Keep open cases' send hook plugin filled, or wait for open cases on the older version to close.",
        ));
    }
    ConfigFailure::Failed(msg)
}

fn format_adoption_delta(plan: &AdoptionPlan) -> Vec<String> {
    let mut lines = Vec::new();
    if plan.previous != plan.next {
        lines.push(format!("cases {} -> {}", plan.previous, plan.next));
    }
    match &plan.previous_roster {
        Some(prev) if prev != &plan.roster => {
            lines.push(format!("roster {prev} -> {}", plan.roster));
        }
        None => lines.push(format!("roster new {}", plan.roster)),
        Some(_) => {}
    }
    if plan.previous_rules != plan.rules {
        lines.push(format!("rules {} -> {}", plan.previous_rules, plan.rules));
    }
    let open_total: usize = plan.open_by_version.values().sum();
    if !lines.is_empty() && open_total > 0 {
        lines.push(format!("open cases: {open_total}"));
    }
    lines
}

pub(super) fn cmd_update(
    dir: &Path,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match update(dir) {
        Ok(lines) => {
            for line in lines {
                writeln!(streams.out, "{line}")?;
            }
            writeln!(streams.out, "UPDATED {LOCK}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => refused(streams.err, &check_refusal(failure)),
    }
}

fn update(dir: &Path) -> Result<Vec<String>, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let text = match files.read_to_string(CONFIG) {
        Ok(text) => text,
        Err(FilesError::NotFound { .. }) => {
            return Err(ConfigFailure::Refused(cli_refusal(
                "CONFIG_NOT_FOUND",
                format!("{CONFIG} is missing"),
                "run telar init <installation>",
            )));
        }
        Err(err) => return Err(format!("{CONFIG}: {err}").into()),
    };
    let collected = collect_modules(dir, &text)?;
    let runtime: Vec<String> = collected
        .iter()
        .filter(|(_, module)| module.runtime)
        .map(|(source, _)| source.clone())
        .collect();
    let pinned = pinned_imports(&collected, &runtime);
    let lock = lock_for(&pinned)?;
    let previous = locked_hashes(dir);
    let lines = pinned
        .iter()
        .map(|item| {
            let now = sha256_bytes_hex(&item.bytes);
            match previous.get(&item.source) {
                Some(was) if *was == now => format!("{} {now}", item.source),
                Some(was) => format!("{} {was} -> {now}", item.source),
                None => format!("{} new {now}", item.source),
            }
        })
        .collect();
    files
        .replace_string(LOCK, &lock)
        .map_err(|err| err.to_string())?;
    if files.exists(TYPES_DIR).map_err(|err| err.to_string())? {
        write_editor_types(&files, collected.keys().map(String::as_str))?;
    }
    Ok(lines)
}

fn pinned_imports(
    collected: &BTreeMap<String, CollectedModule>,
    sources: &[String],
) -> Vec<LoadedImport> {
    sources
        .iter()
        .filter_map(|source| {
            let module = collected.get(source)?;
            exports_declare(&module.text).then(|| LoadedImport {
                source: source.clone(),
                bytes: module.bytes.clone(),
            })
        })
        .collect()
}

fn lock_for(pinned: &[LoadedImport]) -> Result<String, String> {
    candidate_lock(
        pinned
            .iter()
            .map(|item| (item.source.as_str(), item.bytes.as_slice())),
    )
}

fn collect_modules(dir: &Path, config: &str) -> Result<BTreeMap<String, CollectedModule>, String> {
    collect_modules_with(dir, config, CachePolicy::ReadWrite)
}

fn collect_modules_with(
    dir: &Path,
    config: &str,
    cache: CachePolicy,
) -> Result<BTreeMap<String, CollectedModule>, String> {
    let mut modules: BTreeMap<String, CollectedModule> = BTreeMap::new();
    let mut visited = BTreeSet::from([String::from(CONFIG)]);
    let mut queue = VecDeque::new();
    for item in parse_imports(CONFIG, config)? {
        queue.push_back(item);
    }
    while let Some(item) = queue.pop_front() {
        if is_sdk_specifier(&item.source) {
            continue;
        }
        if let Some(existing) = modules.get_mut(&item.source) {
            existing.runtime |= item.runtime;
            continue;
        }
        if !visited.insert(item.source.clone()) {
            continue;
        }
        let bytes = read_module_in_with(dir, &item.source, cache)?;
        let text = str::from_utf8(&bytes)
            .map_err(|err| format!("{}: {err}", item.source))?
            .to_owned();
        if !item.source.starts_with("github:") {
            for child in parse_imports(&item.source, &text)? {
                queue.push_back(ImportRef {
                    source: child.source,
                    runtime: item.runtime && child.runtime,
                });
            }
        }
        modules.insert(
            item.source,
            CollectedModule {
                bytes,
                text,
                runtime: item.runtime,
            },
        );
    }
    Ok(modules)
}

fn evaluate_for_check(
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
) -> Result<EvaluatedCheck, String> {
    let compiled = strip_types(CONFIG, text)?;
    let mut sources = vec![ModuleSource {
        path: CONFIG.to_owned(),
        source: compiled,
    }];
    sources.extend_from_slice(sdk_js_modules()?);
    for (source, module) in collected {
        if !module.runtime {
            continue;
        }
        let verified = verify_source(source, &module.bytes)?;
        let prepared = prepare_module(source, verified)?;
        sources.push(ModuleSource {
            path: source.clone(),
            source: prepared.source().to_owned(),
        });
    }
    let deadline = CallDeadline::default_call();
    let evaluated = eval_config_module(CONFIG, &sources, Limits::standard(), move || {
        deadline.is_expired()
    })
    .map_err(|err| format!("CONFIG_EVALUATION: {err}"))?;
    let config: Value =
        serde_json::from_str(&evaluated.value.to_json_string()).map_err(|err| err.to_string())?;
    let loaded_imports = evaluated
        .loaded_imports
        .into_iter()
        .filter(|source| !is_sdk_module_key(source))
        .collect();
    Ok(EvaluatedCheck {
        config,
        loaded_imports,
    })
}

fn select_installation(
    loaded_imports: &[String],
    collected: &BTreeMap<String, CollectedModule>,
) -> Result<(String, VerifiedModule), String> {
    let mut found = Vec::new();
    for source in loaded_imports {
        let Some(module) = collected.get(source) else {
            continue;
        };
        if exports_declare(&module.text) {
            let prepared = prepare_module(source, verify_source(source, &module.bytes)?)?;
            found.push((source.clone(), prepared));
        }
    }
    let mut iter = found.into_iter();
    let Some(first) = iter.next() else {
        return Err(String::from(
            "import the installation and use its config function in the default export",
        ));
    };
    if iter.next().is_some() {
        return Err(String::from(
            "configuration imports more than one installation",
        ));
    }
    Ok(first)
}

fn check_config_types(
    dir: &Path,
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
    cache_policy: CachePolicy,
) -> Result<(), String> {
    let mut files = vec![(String::from("/team/telar.config.ts"), text.to_owned())];
    let mut path_mappings = Vec::new();
    add_sdk_types(&mut files, &mut path_mappings);
    for (source, module) in collected {
        if let Some(release) = GitHubRelease::parse(source)? {
            let (types, _) = release.declarations_with(cache_policy)?;
            let decl_path = format!("/team/.telar-types/{}.d.mts", sha256_hex(source));
            files.push((decl_path.clone(), types));
            path_mappings.push(PathMapping {
                specifier: source.clone(),
                target: decl_path,
            });
        } else {
            add_local_types(dir, &mut files, source, &module.text)?;
        }
    }
    let ts_config = add_types_paths(&path_mappings)?;
    let passed = telar_cache(&["types-passed", &types_key(&files, &ts_config)]).ok();
    if let Some((cache, marker)) = &passed
        && cache.probe_exists(marker).unwrap_or(false)
    {
        return Ok(());
    }
    check_types(files, ts_config)?;
    if cache_policy == CachePolicy::ReadWrite
        && let Some((cache, marker)) = &passed
    {
        drop(
            cache
                .ensure_root()
                .and_then(|()| cache.write_new_string(marker, "")),
        );
    }
    Ok(())
}

fn types_key(files: &[(String, String)], ts_config: &str) -> String {
    let mut inputs = format!("{}\0{TSRS_VERSION}", env!("CARGO_PKG_VERSION"));
    for (path, text) in files {
        inputs.extend(["\0", path, "\0", text]);
    }
    inputs.extend(["\0", ts_config]);
    sha256_hex(&inputs)
}

fn virtual_path(path: &str) -> String {
    normalize_lexical(&Path::new("/team").join(path))
        .display()
        .to_string()
}

fn add_types_paths(mappings: &[PathMapping]) -> Result<String, String> {
    let mut options: Value = serde_json::from_str(TS_CONFIG).map_err(|err| err.to_string())?;
    let compiler = options
        .get_mut("compilerOptions")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| String::from("missing compiler options"))?;
    let mut paths = Map::new();
    for mapping in mappings {
        paths.insert(mapping.specifier.clone(), json!([mapping.target]));
    }
    compiler.insert(String::from("paths"), Value::Object(paths));
    serde_json::to_string_pretty(&options).map_err(|err| err.to_string())
}

fn add_local_types(
    dir: &Path,
    files: &mut Vec<(String, String)>,
    source: &str,
    module_text: &str,
) -> Result<(), String> {
    files.push((virtual_path(source), module_text.to_owned()));
    if let Some((stem, extension @ ("mjs" | "js"))) = source.rsplit_once('.') {
        let extension = if extension == "mjs" { "d.mts" } else { "d.ts" };
        let declarations = format!("{stem}.{extension}");
        let absolute = dir.join(&declarations);
        let (power, relative) =
            grant_for_path(absolute.to_str().ok_or("non-UTF-8 declarations path")?)?;
        match power.read_to_string(&relative) {
            Ok(text) => {
                files.push((virtual_path(&declarations), text));
            }
            Err(FilesError::NotFound { .. }) => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

pub(super) fn config_name(config: &Value) -> Result<Namespace, String> {
    config
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("configuration must have a string name"))
        .and_then(|name| {
            Namespace::new(name).map_err(|err| format!("invalid configuration name: {err}"))
        })
}

#[derive(Debug, Deserialize)]
struct AdmissionProblem {
    path: String,
    message: String,
    fix: String,
}

pub(super) fn admit_configuration(
    transport: &mut JsTransport,
    config: &Value,
) -> Result<(), String> {
    let value = installation_call(transport, "install:admit", config)?;
    let problems: Vec<AdmissionProblem> =
        serde_json::from_value(value).map_err(|err| format!("install:admit: {err}"))?;
    if problems.is_empty() {
        return Ok(());
    }
    Err(problems
        .into_iter()
        .map(|problem| format!("{}: {} ({})", problem.path, problem.message, problem.fix))
        .collect::<Vec<_>>()
        .join("\n"))
}

pub(super) fn installation_call(
    transport: &mut JsTransport,
    point: &str,
    config: &Value,
) -> Result<Value, String> {
    installation_call_with(transport, point, json!({ "config": config }))
}

pub(super) fn installation_call_with(
    transport: &mut JsTransport,
    point: &str,
    args: Value,
) -> Result<Value, String> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
        args: Some(args),
        wrap: None,
    };
    match transport
        .exchange(&call, CallDeadline::default_call())
        .map_err(|err| format!("{point}: {err}"))?
    {
        StdioFrame::Answer { id, value } if id == point => Ok(value),
        StdioFrame::Error { id, code, message } if id == point => {
            Err(format!("{point}: {code}: {message}"))
        }
        StdioFrame::Answer { .. }
        | StdioFrame::Error { .. }
        | StdioFrame::Call { .. }
        | StdioFrame::Declare { .. } => {
            Err(format!("{point}: expected an answer with the call id"))
        }
    }
}

pub(super) fn admit_spec(spec: &Value) -> Result<InstallationSpec, String> {
    let spec = parse_exact_json(&spec.to_string()).map_err(|err| err.to_string())?;
    StoredInstallationSpec::from_exact(spec)
        .admit()
        .map_err(|problems| {
            problems
                .into_iter()
                .map(|p| format!("{}: {}", p.path, p.message))
                .collect::<Vec<_>>()
                .join("\n")
        })
}

pub(super) struct ScenarioPlugins {
    pub(super) default: PluginSet,
    namespace: Namespace,
    module: VerifiedModule,
}

impl ScenarioPlugins {
    fn build(namespace: Namespace, factory: Arc<JsFactory>, module: VerifiedModule) -> Self {
        Self {
            default: plugin_set(namespace.clone(), factory),
            namespace,
            module,
        }
    }

    pub(super) fn from_module(source: &str, module: VerifiedModule) -> Result<Self, String> {
        let (ns, factory) = plugin_factory(source, module.clone())?;
        Ok(Self::build(ns, factory, module))
    }

    fn from_transport(
        source: &str,
        module: VerifiedModule,
        transport: JsTransport,
    ) -> Result<Self, String> {
        let (ns, factory) = plugin_factory_with_transport(source, module.clone(), transport)?;
        Ok(Self::build(ns, factory, module))
    }

    pub(super) fn for_scenario(&self, scenario: &LoadedScenario) -> Option<PluginSet> {
        if scenario.world.network.is_empty() && scenario.world.process.is_none() {
            return None;
        }
        let factory = Arc::new(JsFactory::with_world_stubs(
            self.module.clone(),
            scenario.spec.roster().clone(),
            WorldStubs {
                network: scenario.world.network.clone(),
                process: scenario.world.process.clone(),
            },
        ));
        Some(plugin_set(self.namespace.clone(), factory))
    }
}

fn plugin_set(namespace: Namespace, factory: Arc<JsFactory>) -> PluginSet {
    let mut plugins = PluginSet::empty();
    plugins.insert_module_with_capabilities(namespace, factory, installation_capabilities());
    plugins
}

fn configured_plugins_with_transport(
    source: &str,
    module: VerifiedModule,
    transport: JsTransport,
) -> Result<PluginSet, String> {
    let (namespace, factory) = plugin_factory_with_transport(source, module, transport)?;
    Ok(plugin_set(namespace, factory))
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
