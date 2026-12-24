use super::config::{parse_disk_budget_bytes_from_value, parse_shared_caches_from_value};
use super::config_imports::ValueExports;
use super::config_modules::{
    SelectedInstallation, collect_modules_with, evaluate_for_check, local_import_hashes, lock_for,
    pinned_imports, select_installation,
};
use super::config_types::check_config_types;
use super::disposable_caches::check_disposable_caches;
use super::home::files_for_dir;
use super::installation::{
    CONFIG, LoadedImport, plugin_factory_with_declaration, plugin_factory_with_transport,
};
use super::js_transport::{JsFactory, JsPool, JsTransport, WorldStubs, installation_capabilities};
use super::observers::validate_observers_with_installation;
use super::refusal::cli_refusal;
use super::release::{CachePolicy, telar_cache, uncached_refusal};
use super::runner_impl::validate_seating_with_installation;
use super::seam_ids::{admit_installation_actions, admit_installation_upcasters, admit_seam_ids};
use super::sources::validate_sources_with_installation;
use core::str;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{
    ExactJson, InstallationSpec, Namespace, StoredInstallationSpec, sha256_bytes_hex, sha256_hex,
};
use telar_js::VerifiedModule;
use telar_powers::process::CallDeadline;
use telar_scenario::loader::LoadedScenario;
use telar_scenario::plugin::{
    DeclaredPlugin, PluginSet, PluginTransport, StdioFrame, decode_wire_frame, encode_wire_frame,
};

pub(super) enum ConfigFailure {
    Failed(String),
    Refused(Refusal),
}

impl From<String> for ConfigFailure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

pub(super) fn check_refusal(failure: ConfigFailure) -> Refusal {
    match failure {
        ConfigFailure::Refused(refusal) => refusal,
        ConfigFailure::Failed(error) => uncached_refusal(&error).unwrap_or_else(|| {
            cli_refusal(
                "CHECK_FAILED",
                error,
                "Fix the configuration or the installation and run telar check.",
            )
        }),
    }
}

pub(super) struct HostAdmitted {
    pub config: Value,
    pub spec: InstallationSpec,
    pub module: VerifiedModule,
    pub plugins: PluginSet,
    pub js_pool: Arc<JsPool>,
    pub loaded_imports: Vec<LoadedImport>,
    pub local_imports: BTreeMap<String, String>,
    pub config_hash: String,
}

pub(super) fn admit_config_for_host(dir: &Path) -> Result<HostAdmitted, Refusal> {
    let admitted = admitted_config(dir).map_err(check_refusal)?;
    let module = admitted.module.clone();
    let (plugins, js_pool) = configured_plugins_and_pool(
        &admitted.source,
        admitted.module,
        &admitted.declaration,
        admitted.transport,
    )
    .map_err(|err| check_refusal(ConfigFailure::Failed(err)))?;
    Ok(HostAdmitted {
        config: admitted.config,
        spec: admitted.spec,
        module,
        plugins,
        js_pool,
        loaded_imports: admitted.loaded_imports,
        local_imports: admitted.local_imports,
        config_hash: admitted.config_hash,
    })
}

pub(super) fn require_named_export(
    source: &str,
    exports: &ValueExports,
    name: &str,
) -> Result<(), ConfigFailure> {
    if exports.contains(name) {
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

pub(super) struct AdmittedConfig {
    pub(super) name: Namespace,
    pub(super) disk_budget_bytes: u64,
    pub(super) declared: Namespace,
    pub(super) config: Value,
    pub(super) source: String,
    pub(super) module: VerifiedModule,
    pub(super) declaration: StdioFrame,
    pub(super) transport: Option<JsTransport>,
    pub(super) spec: InstallationSpec,
    pub(super) lock: String,
    loaded_imports: Vec<LoadedImport>,
    local_imports: BTreeMap<String, String>,
    config_hash: String,
}

impl AdmittedConfig {
    pub(super) fn take_or_open_transport(&mut self) -> Result<JsTransport, String> {
        match self.transport.take() {
            Some(transport) => Ok(transport),
            None => JsTransport::open(&self.module, CallDeadline::default_call())
                .map_err(|err| err.to_string()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct CachedHostAdmit {
    declare_line: String,
    raw_spec: Value,
}

fn host_admit_key(module: &VerifiedModule, config: &Value) -> String {
    let input = format!(
        "{}\0{}\0{config}",
        env!("CARGO_PKG_VERSION"),
        module.sha256().as_str()
    );
    sha256_hex(&input)
}

fn read_cached_host_admit(key: &str) -> Option<(StdioFrame, Value)> {
    let (cache, entry) = telar_cache(&["host-admit", key]).ok()?;
    let raw = cache.read_to_string(&entry).ok()?;
    let cached: CachedHostAdmit = serde_json::from_str(&raw).ok()?;
    let declaration = decode_wire_frame(&cached.declare_line).ok()?;
    Some((declaration, cached.raw_spec))
}

fn write_cached_host_admit(
    key: &str,
    declaration: &StdioFrame,
    raw_spec: &Value,
    policy: CachePolicy,
) {
    if policy != CachePolicy::ReadWrite {
        return;
    }
    let Ok((cache, entry)) = telar_cache(&["host-admit", key]) else {
        return;
    };
    let Ok(declare_line) = encode_wire_frame(declaration) else {
        return;
    };
    let payload = CachedHostAdmit {
        declare_line,
        raw_spec: raw_spec.clone(),
    };
    if let Ok(encoded) = serde_json::to_string(&payload) {
        drop(
            cache
                .ensure_root()
                .and_then(|()| cache.write_new_string(&entry, &encoded)),
        );
    }
}

type AdmittedRuntime = (Namespace, StdioFrame, Option<JsTransport>, InstallationSpec);

fn admit_runtime_with_cache(
    selected: &SelectedInstallation<'_>,
    config: &Value,
    cache: CachePolicy,
) -> Result<AdmittedRuntime, ConfigFailure> {
    let SelectedInstallation {
        source,
        exports,
        module,
    } = selected;
    let key = host_admit_key(module, config);
    if let Some((declaration, raw_spec)) = read_cached_host_admit(&key)
        && let Ok(declared) = DeclaredPlugin::installation_namespace(&declaration)
        && require_named_export(source, exports, declared.as_str()).is_ok()
        && let Ok(spec) = admit_spec(&raw_spec)
    {
        return Ok((declared, declaration, None, spec));
    }
    let mut transport =
        JsTransport::open(module, CallDeadline::default_call()).map_err(|err| err.to_string())?;
    let declaration = transport.declaration().clone();
    let declared = DeclaredPlugin::installation_namespace(&declaration)
        .map_err(|err| format!("INSTALLATION_PLUGIN: {source}: {err}"))?;
    require_named_export(source, exports, declared.as_str())?;
    admit_configuration(&mut transport, config)?;
    let mut raw_spec = installation_call(&mut transport, "install:spec", config)?;
    merge_config_slots(config, &mut raw_spec)?;
    let spec = admit_spec(&raw_spec)?;
    admit_world(&mut transport, config, &spec).map_err(ConfigFailure::Refused)?;
    write_cached_host_admit(&key, &declaration, &raw_spec, cache);
    Ok((declared, declaration, Some(transport), spec))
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
    admit_installation_upcasters(transport, spec)?;
    admit_installation_actions(transport, spec)
}

fn admitted_config(dir: &Path) -> Result<AdmittedConfig, ConfigFailure> {
    admitted_config_with(dir, CachePolicy::ReadWrite)
}

pub(super) fn admitted_config_with(
    dir: &Path,
    cache: CachePolicy,
) -> Result<AdmittedConfig, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let config_text = files
        .read_to_string(CONFIG)
        .map_err(|err| format!("{CONFIG}: {err}"))?;
    let config_hash = sha256_bytes_hex(config_text.as_bytes());
    let collected = collect_modules_with(dir, &config_text, cache)?;
    check_config_types(dir, &config_text, &collected, cache)?;
    let evaluated = evaluate_for_check(&config_text, &collected, cache)?;
    for source in &evaluated.loaded_imports {
        if !collected.contains_key(source) {
            return Err(format!("CONFIG_EVALUATION: unknown loaded module {source:?}").into());
        }
    }
    let loaded_imports = pinned_imports(&collected, &evaluated.loaded_imports);
    let local_imports = local_import_hashes(&collected);
    let lock = lock_for(&loaded_imports)?;
    let selected = select_installation(&evaluated.loaded_imports, &collected)?;
    let config = evaluated.config;
    let name = config_name(&config)?;
    let disk_budget_bytes = validate_disk_budget(&config)?;
    validate_shared_caches(&config)?;
    let (declared, declaration, transport, spec) =
        admit_runtime_with_cache(&selected, &config, cache)?;
    refuse_disposable_caches(&config, &spec)?;
    Ok(AdmittedConfig {
        name,
        disk_budget_bytes,
        declared,
        config,
        source: selected.source,
        module: selected.module,
        declaration,
        transport,
        spec,
        lock,
        loaded_imports,
        local_imports,
        config_hash,
    })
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

fn validate_disk_budget(config: &Value) -> Result<u64, ConfigFailure> {
    parse_disk_budget_bytes_from_value(config).map_err(|msg| {
        let clean = msg.strip_prefix("INVALID_CONFIG: ").unwrap_or(&msg);
        ConfigFailure::Refused(cli_refusal(
            "INVALID_CONFIG",
            clean.to_owned(),
            "Set diskBudgetBytes to a positive integer in telar.config.ts.",
        ))
    })
}

fn validate_shared_caches(config: &Value) -> Result<(), ConfigFailure> {
    parse_shared_caches_from_value(config)
        .map(drop)
        .map_err(|msg| {
            let clean = msg.strip_prefix("INVALID_CONFIG: ").unwrap_or(&msg);
            ConfigFailure::Refused(cli_refusal(
                "INVALID_CONFIG",
                clean.to_owned(),
                "Set each sharedCaches.<name>.maxBytes to a positive integer in telar.config.ts.",
            ))
        })
}

fn refuse_disposable_caches(config: &Value, spec: &InstallationSpec) -> Result<(), ConfigFailure> {
    let caches = check_disposable_caches(config, &spec.roster().grants).map_err(|problem| {
        ConfigFailure::Refused(cli_refusal(
            "INVALID_CONFIG",
            problem,
            "Fix the named disposableCaches entry in telar.config.ts, or remove disposableCaches.",
        ))
    })?;
    if caches.is_empty() {
        return Ok(());
    }
    Err(ConfigFailure::Refused(cli_refusal(
        "DISPOSABLE_CACHES_INACTIVE",
        format!(
            "disposableCaches declares {} valid cache(s), but disposable cache reclamation is not enabled in this telar",
            caches.len()
        ),
        "Set disposableCaches to [] or remove it from telar.config.ts until a telar release enables reclamation.",
    )))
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
    installation_call_before(transport, point, args, CallDeadline::default_call())
}

pub(super) fn installation_call_before(
    transport: &mut JsTransport,
    point: &str,
    args: Value,
    deadline: CallDeadline,
) -> Result<Value, String> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
        args: Some(args),
        wrap: None,
    };
    match transport
        .exchange(&call, deadline)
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
    let exact = ExactJson::from_value(spec).map_err(|err| err.to_string())?;
    StoredInstallationSpec::from_exact(exact)
        .admit()
        .map_err(|problems| {
            problems
                .into_iter()
                .map(|p| format!("{}: {}", p.path, p.message))
                .collect::<Vec<_>>()
                .join("\n")
        })
}

fn merge_config_slots(config: &Value, raw_spec: &mut Value) -> Result<(), String> {
    let Some(raw_slots) = config.get("slots") else {
        return Ok(());
    };
    if raw_slots.is_null() {
        return Ok(());
    }
    let slots = raw_slots
        .as_object()
        .ok_or_else(|| String::from("config.slots: slots must be an object"))?;
    let filtered: serde_json::Map<String, Value> = slots
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if filtered.is_empty() {
        return Ok(());
    }
    let Some(roster) = raw_spec.get_mut("roster").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let target = roster
        .entry(String::from("slots"))
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let target_map = target
        .as_object_mut()
        .ok_or_else(|| String::from("roster.slots: slots must be an object"))?;
    for (k, v) in filtered {
        target_map.insert(k, v);
    }
    Ok(())
}

pub(super) struct ScenarioPlugins {
    pub(super) default: PluginSet,
    namespace: Namespace,
    pool: Arc<JsPool>,
}

impl ScenarioPlugins {
    fn build(namespace: Namespace, factory: Arc<JsFactory>) -> Self {
        let pool = factory.pool();
        Self {
            default: plugin_set(namespace.clone(), factory),
            namespace,
            pool,
        }
    }

    pub(super) const fn pool(&self) -> &Arc<JsPool> {
        &self.pool
    }

    pub(super) fn from_transport(
        source: &str,
        module: VerifiedModule,
        transport: JsTransport,
    ) -> Result<Self, String> {
        let (ns, factory) = plugin_factory_with_transport(source, module, transport)?;
        Ok(Self::build(ns, factory))
    }

    pub(super) fn for_scenario(&self, scenario: &LoadedScenario) -> Option<PluginSet> {
        if scenario.world.network.is_empty()
            && scenario.world.process.is_none()
            && scenario.spec.cases().actions().is_empty()
        {
            return None;
        }
        let factory = Arc::new(JsFactory::with_pool_and_stubs(
            Arc::clone(&self.pool),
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

pub(super) type ConfiguredPlugins = (PluginSet, Arc<JsPool>);

pub(super) fn configured_plugins_and_pool(
    source: &str,
    module: VerifiedModule,
    declared: &StdioFrame,
    transport: Option<JsTransport>,
) -> Result<ConfiguredPlugins, String> {
    let (namespace, factory) =
        plugin_factory_with_declaration(source, module, declared, transport)?;
    let pool = factory.pool();
    Ok((plugin_set(namespace, factory), pool))
}

pub(super) fn configured_plugins_with_declaration(
    source: &str,
    module: VerifiedModule,
    declared: &StdioFrame,
    transport: Option<JsTransport>,
) -> Result<PluginSet, String> {
    configured_plugins_and_pool(source, module, declared, transport).map(|(plugins, _)| plugins)
}
