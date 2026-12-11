use super::config::parse_disk_budget_bytes_from_value;
use super::config_imports::exports_value;
use super::config_modules::{
    collect_modules_with, evaluate_for_check, local_import_hashes, lock_for, pinned_imports,
    select_installation,
};
use super::config_types::check_config_types;
use super::home::files_for_dir;
use super::installation::{CONFIG, LoadedImport, plugin_factory, plugin_factory_with_transport};
use super::js_transport::{JsFactory, JsPool, JsTransport, WorldStubs, installation_capabilities};
use super::observers::validate_observers_with_installation;
use super::refusal::cli_refusal;
use super::release::CachePolicy;
use super::runner_impl::validate_seating_with_installation;
use super::seam_ids::{admit_installation_actions, admit_installation_upcasters, admit_seam_ids};
use super::sources::validate_sources_with_installation;
use core::str;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{
    InstallationSpec, Namespace, StoredInstallationSpec, parse_exact_json, sha256_bytes_hex,
};
use telar_js::VerifiedModule;
use telar_powers::process::CallDeadline;
use telar_scenario::loader::LoadedScenario;
use telar_scenario::plugin::{DeclaredPlugin, PluginSet, PluginTransport, StdioFrame};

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
    let (plugins, js_pool) =
        configured_plugins_and_pool(&admitted.source, admitted.module, admitted.transport)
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

pub(super) struct AdmittedConfig {
    pub(super) name: Namespace,
    pub(super) disk_budget_bytes: u64,
    pub(super) declared: Namespace,
    pub(super) config: Value,
    pub(super) source: String,
    pub(super) module: VerifiedModule,
    pub(super) transport: JsTransport,
    pub(super) raw_spec: Value,
    pub(super) spec: InstallationSpec,
    pub(super) lock: String,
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
    let (source, module) = select_installation(&evaluated.loaded_imports, &collected)?;
    let text = collected
        .get(&source)
        .map_or("", |collected_module| collected_module.text.as_str());
    let config = evaluated.config;
    let name = config_name(&config)?;
    let disk_budget_bytes = validate_disk_budget(&config)?;
    let mut transport =
        JsTransport::open(&module, CallDeadline::default_call()).map_err(|err| err.to_string())?;
    let declared = DeclaredPlugin::installation_namespace(transport.declaration())
        .map_err(|err| format!("INSTALLATION_PLUGIN: {source}: {err}"))?;
    require_named_export(&source, text, declared.as_str())?;
    admit_configuration(&mut transport, &config)?;
    let mut raw_spec = installation_call(&mut transport, "install:spec", &config)?;
    merge_config_slots(&config, &mut raw_spec)?;
    let spec = admit_spec(&raw_spec)?;
    admit_world(&mut transport, &config, &spec).map_err(ConfigFailure::Refused)?;
    Ok(AdmittedConfig {
        name,
        disk_budget_bytes,
        declared,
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

    pub(super) fn from_module(source: &str, module: VerifiedModule) -> Result<Self, String> {
        let (ns, factory) = plugin_factory(source, module)?;
        Ok(Self::build(ns, factory))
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
    transport: JsTransport,
) -> Result<ConfiguredPlugins, String> {
    let (namespace, factory) = plugin_factory_with_transport(source, module, transport)?;
    let pool = factory.pool();
    Ok((plugin_set(namespace, factory), pool))
}

pub(super) fn configured_plugins_with_transport(
    source: &str,
    module: VerifiedModule,
    transport: JsTransport,
) -> Result<PluginSet, String> {
    configured_plugins_and_pool(source, module, transport).map(|(plugins, _)| plugins)
}
