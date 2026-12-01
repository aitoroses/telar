use super::bundle::{is_bundle_source, parse_bundle, read_bundle_in};
use super::config_imports::{ImportRef, exports_declare, exports_value, parse_imports};
use super::home::files_for_dir;
use super::installation::{
    CONFIG, LOCK, LoadedImport, candidate_lock, locked_hashes, plugin_factory,
    plugin_factory_with_transport, prepare_module, read_module_in, refuse_unbundled,
    require_current_lock, verify_source,
};
use super::js_transport::{JsFactory, JsTransport, WorldStubs, installation_capabilities};
use super::observers::validate_observers_with_installation;
use super::refusal::{cli_refusal, render_refusal};
use super::release::telar_cache;
use super::runner_impl::validate_seating_with_installation;
use super::sdk::{
    PathMapping, TYPES_DIR, add_sdk_types, is_sdk_module_key, is_sdk_specifier,
    materialize_sdk_types, sdk_js_modules,
};
use super::seam_ids::{admit_installation_actions, admit_seam_ids};
use super::sources::validate_sources_with_installation;
use super::typescript::{TS_CONFIG, TSRS_VERSION, check_types, strip_types};
use super::{
    Streams, default_evaluators, default_validators, grant_for_path, normalize_lexical,
    outcome_lines,
};
use core::str;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{
    InstallationSpec, Namespace, Sha256Hex, StoredInstallationSpec, parse_exact_json,
    sha256_bytes_hex, sha256_hex,
};
use telar_js::{Limits, ModuleSource, VerifiedModule, eval_config_module};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::{LoadedScenario, load_scenario_from_str};
use telar_scenario::plugin::{DeclaredPlugin, PluginSet, PluginTransport, StdioFrame};
use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

const TS_CONFIG_PATH: &str = "tsconfig.json";

pub(super) struct CheckedInstallation {
    pub name: Namespace,
    pub spec: InstallationSpec,
    pub scenario_count: usize,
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
    types: Option<String>,
    runtime: bool,
}

struct EvaluatedCheck {
    config: Value,
    loaded_imports: Vec<String>,
}

pub(super) fn cmd_init(
    source: &str,
    cwd: &Path,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match init(source, cwd) {
        Ok(()) => {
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

pub(super) fn cmd_check_config(
    dir: &Path,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match check_config(dir) {
        Ok(checked) => {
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

fn init(source: &str, cwd: &Path) -> Result<(), ConfigFailure> {
    let files = files_for_dir(cwd)?;
    let path = CONFIG;
    match files.read_to_string(path) {
        Err(FilesError::NotFound { .. }) => {}
        Ok(_) => return Err(format!("{CONFIG} already exists").into()),
        Err(err) => return Err(err.to_string().into()),
    }
    let bundle = init_bundle(source, cwd)?;
    let module = verify_source(source, bundle.module.as_bytes())?;
    let lock = candidate_lock([(source, bundle.bytes.as_slice())])?;
    let (namespace, _) = plugin_factory(source, module)?;
    require_named_export(source, &bundle.module, namespace.as_str())?;
    let name = serde_json::to_string(namespace.as_str()).map_err(|err| err.to_string())?;
    let specifier = serde_json::to_string(source).map_err(|err| err.to_string())?;
    let config = format!(
        "import {{ {name} as installation }} from {specifier};\n\nexport default installation.config({{ name: {name} }});\n"
    );
    write_editor_types(cwd, &files, [(source, bundle.types.as_str())])?;
    write_if_same(&files, LOCK, &lock)?;
    Ok(write_if_same(&files, path, &config)?)
}

struct InitBundle {
    bytes: Vec<u8>,
    module: String,
    types: String,
}

fn init_bundle(source: &str, cwd: &Path) -> Result<InitBundle, ConfigFailure> {
    if !is_bundle_source(source) {
        return Err(ConfigFailure::Refused(cli_refusal(
            "INSTALLATION_NOT_BUNDLED",
            format!("{source} is not a bundle, and telar loads an installation only from a bundle"),
            "Run telar build <module.mjs> <types.d.mts> to write <name>.telar.json, then telar init ./<name>.telar.json, or init from github:<owner>/<repo>@<tag>.",
        )));
    }
    let bytes = read_bundle_in(cwd, source, None).map_err(ConfigFailure::Refused)?;
    let bundle = parse_bundle(source, &bytes).map_err(ConfigFailure::Refused)?;
    Ok(InitBundle {
        bytes,
        module: bundle.module,
        types: bundle.types,
    })
}

fn write_editor_types<'a>(
    dir: &Path,
    files: &FilesPower,
    bundles: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<(), String> {
    let mut path_mappings = materialize_sdk_types(files)?;
    for (source, types) in bundles {
        if source.starts_with("github:") {
            let target = format!("{TYPES_DIR}/{}.d.mts", sha256_hex(source));
            files
                .write_string(&target, types)
                .map_err(|err| err.to_string())?;
            path_mappings.push(PathMapping {
                specifier: source.to_owned(),
                target: format!("./{target}"),
            });
        } else {
            let beside = normalize_lexical(&dir.join(bundle_declarations(source)));
            let (power, relative) =
                grant_for_path(beside.to_str().ok_or("non-UTF-8 declarations path")?)?;
            power
                .replace_string(&relative, types)
                .map_err(|err| err.to_string())?;
        }
    }
    merge_ts_config(files, &path_mappings)
}

fn merge_ts_config(files: &FilesPower, mappings: &[PathMapping]) -> Result<(), String> {
    let existing = match files.read_to_string(TS_CONFIG_PATH) {
        Ok(text) => Some(text),
        Err(FilesError::NotFound { .. }) => None,
        Err(err) => return Err(err.to_string()),
    };
    let mut config: Value = match &existing {
        Some(text) => serde_json::from_str(text)
            .map_err(|err| format!("{TS_CONFIG_PATH} is not plain JSON ({err}); add allowArbitraryExtensions and the telar paths to it by hand"))?,
        None => serde_json::from_str(TS_CONFIG).map_err(|err| err.to_string())?,
    };
    let compiler = config
        .as_object_mut()
        .ok_or_else(|| format!("{TS_CONFIG_PATH} is not a JSON object"))?
        .entry("compilerOptions")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("{TS_CONFIG_PATH}: compilerOptions is not an object"))?;
    compiler.insert(String::from("allowArbitraryExtensions"), Value::Bool(true));
    let paths = compiler
        .entry("paths")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("{TS_CONFIG_PATH}: compilerOptions.paths is not an object"))?;
    for mapping in mappings {
        paths.insert(mapping.specifier.clone(), json!([mapping.target]));
    }
    let text = serde_json::to_string_pretty(&config).map_err(|err| err.to_string())?;
    if existing.as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    files
        .replace_string(TS_CONFIG_PATH, &text)
        .map_err(|err| err.to_string())
}

fn bundle_declarations(source: &str) -> String {
    let stem = source.strip_suffix(".json").unwrap_or(source);
    format!("{stem}.d.json.ts")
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
}

fn admit_world(
    transport: &mut JsTransport,
    config: &Value,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    admit_seam_ids(spec)?;
    validate_seating_with_installation(transport, config)?;
    validate_sources_with_installation(transport, config, spec)?;
    validate_observers_with_installation(transport, spec)?;
    admit_installation_actions(transport, spec)
}

fn admitted_config(dir: &Path) -> Result<AdmittedConfig, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let text = files
        .read_to_string(CONFIG)
        .map_err(|err| format!("{CONFIG}: {err}"))?;
    let collected = collect_modules(dir, &text, &locked_hashes(dir))?;
    check_config_types(dir, &text, &collected)?;
    let evaluated = evaluate_for_check(&text, &collected)?;
    for source in &evaluated.loaded_imports {
        if !collected.contains_key(source) {
            return Err(format!("CONFIG_EVALUATION: unknown loaded module {source:?}").into());
        }
    }
    let loaded_imports = pinned_imports(&collected, &evaluated.loaded_imports);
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
    })
}

fn check_config(dir: &Path) -> Result<CheckedInstallation, ConfigFailure> {
    let mut admitted = admitted_config(dir)?;
    require_current_lock(dir, &admitted.lock).map_err(ConfigFailure::Refused)?;
    let pack = installation_call(&mut admitted.transport, "install:pack", &admitted.config)?;
    let plugins =
        ScenarioPlugins::from_transport(&admitted.source, admitted.module, admitted.transport)?;
    let scenario_count = run_pack(&admitted.raw_spec, &admitted.config, pack, &plugins)?;
    Ok(CheckedInstallation {
        name: admitted.name,
        spec: admitted.spec,
        scenario_count,
    })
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
    let collected = collect_modules(dir, &text, &BTreeMap::new())?;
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
        let bundles = collected.iter().filter_map(|(source, module)| {
            module
                .types
                .as_deref()
                .map(|types| (source.as_str(), types))
        });
        write_editor_types(dir, &files, bundles)?;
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
            module.types.is_some().then(|| LoadedImport {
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

fn collect_bundle(
    dir: &Path,
    item: &ImportRef,
    locked: &BTreeMap<String, String>,
) -> Result<CollectedModule, Refusal> {
    let hash = locked
        .get(&item.source)
        .and_then(|hash| Sha256Hex::new(hash.clone()).ok());
    let bytes = read_bundle_in(dir, &item.source, hash.as_ref())?;
    let bundle = parse_bundle(&item.source, &bytes)?;
    Ok(CollectedModule {
        bytes,
        text: bundle.module,
        types: Some(bundle.types),
        runtime: item.runtime,
    })
}

fn collect_modules(
    dir: &Path,
    config: &str,
    locked: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, CollectedModule>, ConfigFailure> {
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
        if is_bundle_source(&item.source) {
            let module = collect_bundle(dir, &item, locked).map_err(ConfigFailure::Refused)?;
            modules.insert(item.source, module);
            continue;
        }
        let bytes = read_module_in(dir, &item.source)?;
        let text = str::from_utf8(&bytes)
            .map_err(|err| format!("{}: {err}", item.source))?
            .to_owned();
        refuse_unbundled(&item.source, &text).map_err(ConfigFailure::Refused)?;
        for child in parse_imports(&item.source, &text)? {
            queue.push_back(ImportRef {
                source: child.source,
                runtime: item.runtime && child.runtime,
            });
        }
        modules.insert(
            item.source,
            CollectedModule {
                bytes,
                text,
                types: None,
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
        let verified = verify_source(source, module.text.as_bytes())?;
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
        if module.types.is_some() && exports_declare(&module.text) {
            let prepared = verify_source(source, module.text.as_bytes())?;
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
) -> Result<(), String> {
    let mut files = vec![(String::from("/team/telar.config.ts"), text.to_owned())];
    let mut path_mappings = Vec::new();
    add_sdk_types(&mut files, &mut path_mappings);
    for (source, module) in collected {
        match &module.types {
            Some(types) if source.starts_with("github:") => {
                let decl_path = format!("/team/.telar-types/{}.d.mts", sha256_hex(source));
                files.push((decl_path.clone(), types.clone()));
                path_mappings.push(PathMapping {
                    specifier: source.clone(),
                    target: decl_path,
                });
            }
            Some(types) => files.push((virtual_path(&bundle_declarations(source)), types.clone())),
            None => add_local_types(dir, &mut files, source, &module.text)?,
        }
    }
    let ts_config = add_types_paths(&path_mappings)?;
    let passed = telar_cache(&["types-passed", &types_key(&files, &ts_config)]).ok();
    if let Some((cache, marker)) = &passed
        && cache.exists(marker).unwrap_or(false)
    {
        return Ok(());
    }
    check_types(files, ts_config)?;
    if let Some((cache, marker)) = &passed {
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
