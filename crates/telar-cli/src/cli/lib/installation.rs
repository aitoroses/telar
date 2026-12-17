use super::config_imports::{ImportRef, exports_declare, imported_module, parse_module};
use super::config_modules::{config_eval_key, read_cached_config_eval, write_cached_config_eval};
use super::grant_for_path;
use super::home::files_for_dir;
use super::js_transport::{JsFactory, JsTransport, installation_capabilities};
use super::lock_schema::validate_lock_document;
use super::refusal::cli_refusal;
use super::release::{CachePolicy, GitHubRelease, uncached_refusal};
use super::sdk::{is_sdk_module_key, is_sdk_specifier, sdk_js_modules_with};
use super::typescript::strip_types;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{Namespace, Sha256Hex, sha256_bytes_hex};
use telar_js::{
    EvaluatedConfig, JsError, Limits, ModuleSource, VerifiedModule, eval_config_module,
};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::CallDeadline;
use telar_scenario::plugin::{DeclaredPlugin, StdioFrame};

pub(super) const CONFIG: &str = "telar.config.ts";
pub(super) const LOCK: &str = "telar.lock";

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
enum LockFormat {
    #[serde(rename = "telar.lock/1")]
    V1,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    format: LockFormat,
    imports: Vec<LockedImport>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LockedImport {
    source: String,
    sha256: String,
}

struct LockedModule {
    source: String,
    verified: VerifiedModule,
    declares: bool,
}

type InstallationPlugin = (Namespace, Arc<JsFactory>);
type VerifiedInstallation = (String, VerifiedModule);
type LoadedConfig = (String, LockFile, Vec<LockedModule>);

pub(super) fn load_installation_in(dir: &Path) -> Result<Option<InstallationPlugin>, Refusal> {
    let Some((source, module)) = verified_installation_in(dir)? else {
        return Ok(None);
    };
    let (namespace, transport) = open_installation(&source, &module).map_err(installation_error)?;
    Ok(Some((
        namespace,
        Arc::new(JsFactory::new(module, transport)),
    )))
}

pub(super) fn verified_installation_in(
    dir: &Path,
) -> Result<Option<VerifiedInstallation>, Refusal> {
    verified_installation_in_with(dir, CachePolicy::ReadWrite)
}

pub(super) fn verified_installation_in_with(
    dir: &Path,
    cache: CachePolicy,
) -> Result<Option<VerifiedInstallation>, Refusal> {
    let files = files_for_dir(dir).map_err(installation_error)?;
    let config = match files.read_to_string(CONFIG) {
        Ok(config) => config,
        Err(FilesError::NotFound { .. }) => return Ok(None),
        Err(err) => return Err(installation_error(format!("{CONFIG}: {err}"))),
    };
    let lock = read_lock(&files)?;
    let modules = load_locked_modules(dir, &config, &lock, cache)?;
    select_installation(&modules)
}

fn select_installation(modules: &[LockedModule]) -> Result<Option<VerifiedInstallation>, Refusal> {
    let mut plugins = modules.iter().filter(|module| module.declares);
    let Some(first) = plugins.next() else {
        return Ok(None);
    };
    if plugins.next().is_some() {
        return Err(installation_error(String::from(
            "configuration imports more than one installation",
        )));
    }
    let prepared =
        prepare_module(&first.source, first.verified.clone()).map_err(installation_error)?;
    Ok(Some((first.source.clone(), prepared)))
}

pub(super) fn verified_locked_installation_in_with(
    dir: &Path,
    cache: CachePolicy,
) -> Result<Option<VerifiedInstallation>, Refusal> {
    let files = files_for_dir(dir).map_err(installation_error)?;
    let lock = read_lock(&files)?;
    let mut found = None;
    for entry in &lock.imports {
        let bytes = read_module_in_with(dir, &entry.source, cache).map_err(installation_error)?;
        let verified = pinned_module(&lock, &entry.source, &bytes)?;
        if !exports_declare(verified.source()) {
            continue;
        }
        let prepared = prepare_module(&entry.source, verified).map_err(installation_error)?;
        if found.replace((entry.source.clone(), prepared)).is_some() {
            return Err(installation_error(String::from(
                "configuration imports more than one installation",
            )));
        }
    }
    Ok(found)
}

pub(super) fn evaluate_locked_config_in(dir: &Path) -> Result<EvaluatedConfig, Refusal> {
    evaluate_locked_config_in_with(dir, CachePolicy::ReadWrite)
}

fn evaluate_locked_config_in_with(
    dir: &Path,
    cache: CachePolicy,
) -> Result<EvaluatedConfig, Refusal> {
    let (config, _, loaded) = load_locked_config(dir, cache)?;
    evaluate_loaded(&config, loaded, cache)
}

pub(super) fn evaluate_locked_installation_in(
    dir: &Path,
    cache: CachePolicy,
) -> Result<(EvaluatedConfig, VerifiedInstallation), Refusal> {
    let (config, lock, loaded) = load_locked_config(dir, cache)?;
    let installation = select_installation(&loaded)?
        .ok_or_else(|| installation_error(format!("{CONFIG} imports no installation")))?;
    let pins: BTreeMap<String, String> = loaded
        .iter()
        .filter(|module| module.declares)
        .map(|m| (m.source.clone(), m.verified.sha256().as_str().to_owned()))
        .collect();
    let evaluated = evaluate_loaded(&config, loaded, cache)?;
    let wanted = evaluated.loaded_imports.iter().filter_map(|source| {
        let sha256 = pins.get(source)?.clone();
        Some(LockedImport {
            source: source.clone(),
            sha256,
        })
    });
    require_lock_pins(&lock, &wanted.collect::<Vec<_>>())?;
    Ok((evaluated, installation))
}

fn load_locked_config(dir: &Path, cache: CachePolicy) -> Result<LoadedConfig, Refusal> {
    let files = files_for_dir(dir).map_err(installation_error)?;
    let config = match files.read_to_string(CONFIG) {
        Ok(config) => config,
        Err(FilesError::NotFound { .. }) => {
            return Err(cli_refusal(
                "CONFIG_NOT_FOUND",
                format!("{CONFIG} is missing"),
                "run telar init <installation>",
            ));
        }
        Err(err) => return Err(installation_error(format!("{CONFIG}: {err}"))),
    };
    let lock = read_lock(&files)?;
    let loaded = load_locked_modules(dir, &config, &lock, cache)?;
    Ok((config, lock, loaded))
}

fn evaluate_loaded(
    config: &str,
    loaded: Vec<LockedModule>,
    cache: CachePolicy,
) -> Result<EvaluatedConfig, Refusal> {
    let loaded_keys: BTreeSet<String> = loaded.iter().map(|m| m.source.clone()).collect();
    let runtime_hashes: BTreeMap<String, String> = loaded
        .iter()
        .map(|m| (m.source.clone(), m.verified.sha256().as_str().to_owned()))
        .collect();
    let eval_key = config_eval_key(config, &runtime_hashes);
    let evaluated = match read_cached_config_eval(&eval_key) {
        Some(cached) => cached,
        None => eval_and_cache_locked_config(config, loaded, &eval_key, cache)?,
    };
    for imported in &evaluated.loaded_imports {
        if !is_sdk_module_key(imported) && !loaded_keys.contains(imported) {
            return Err(installation_error(format!(
                "{imported:?} was imported at run time but is not a static import"
            )));
        }
    }
    Ok(evaluated)
}

fn eval_and_cache_locked_config(
    config: &str,
    loaded: Vec<LockedModule>,
    eval_key: &str,
    cache: CachePolicy,
) -> Result<EvaluatedConfig, Refusal> {
    let compiled = strip_types(CONFIG, config).map_err(installation_error)?;
    let mut needs_sdk = compiled.contains("telar/");
    let mut sources = vec![ModuleSource {
        path: CONFIG.to_owned(),
        source: compiled,
    }];
    for module in loaded {
        let prepared =
            prepare_module(&module.source, module.verified).map_err(installation_error)?;
        let prepared_source = prepared.source().to_owned();
        if prepared_source.contains("telar/") {
            needs_sdk = true;
        }
        sources.push(ModuleSource {
            path: module.source,
            source: prepared_source,
        });
    }
    if needs_sdk {
        sources.extend_from_slice(sdk_js_modules_with(cache).map_err(installation_error)?);
    }
    let deadline = CallDeadline::default_call();
    let evaluated = eval_config_module(CONFIG, &sources, Limits::standard(), move || {
        deadline.is_expired()
    })
    .map_err(|err| installation_error(format!("INVALID_CONFIG: {CONFIG}: {err}")))?;
    write_cached_config_eval(eval_key, &evaluated, cache);
    Ok(evaluated)
}

fn load_locked_modules(
    dir: &Path,
    config: &str,
    lock: &LockFile,
    cache: CachePolicy,
) -> Result<Vec<LockedModule>, Refusal> {
    let mut seen = BTreeSet::from([String::from(CONFIG)]);
    let mut queue = VecDeque::new();
    let root = parse_module(CONFIG, config).map_err(installation_error)?;
    enqueue_runtime_imports(root.imports, &mut seen, &mut queue);
    let mut modules = Vec::new();
    while let Some(source) = queue.pop_front() {
        let bytes = read_module_in_with(dir, &source, cache).map_err(installation_error)?;
        let verified = pinned_module(lock, &source, &bytes)?;
        let info = imported_module(&source, verified.source()).map_err(installation_error)?;
        enqueue_runtime_imports(info.imports, &mut seen, &mut queue);
        modules.push(LockedModule {
            source,
            verified,
            declares: info.exports.contains("declare"),
        });
    }
    Ok(modules)
}

fn pinned_module(lock: &LockFile, source: &str, bytes: &[u8]) -> Result<VerifiedModule, Refusal> {
    let pinned = lock.imports.iter().any(|entry| entry.source == source);
    if pinned || exports_declare(&String::from_utf8_lossy(bytes)) {
        let hash = locked_hash(lock, source)?;
        return VerifiedModule::from_bytes(bytes, &hash).map_err(|err| js_refusal(source, &err));
    }
    verify_source(source, bytes).map_err(installation_error)
}

fn enqueue_runtime_imports(
    imports: Vec<ImportRef>,
    seen: &mut BTreeSet<String>,
    queue: &mut VecDeque<String>,
) {
    for item in imports {
        if item.runtime && !is_sdk_specifier(&item.source) && seen.insert(item.source.clone()) {
            queue.push_back(item.source);
        }
    }
}

pub(super) fn installation_error(message: String) -> Refusal {
    uncached_refusal(&message).unwrap_or_else(|| {
        cli_refusal(
            "INSTALLATION_ERROR",
            message,
            "Check the installation and run telar check.",
        )
    })
}

fn js_refusal(source: &str, err: &JsError) -> Refusal {
    let message = format!("{source}: {err}");
    if matches!(err, JsError::HashMismatch { .. }) {
        cli_refusal(
            "INSTALLATION_HASH_MISMATCH",
            message,
            "the installation changed since telar.lock was written; review it, then run telar update to lock it again",
        )
    } else {
        installation_error(message)
    }
}

pub(super) fn open_installation(
    source: &str,
    module: &VerifiedModule,
) -> Result<(Namespace, JsTransport), String> {
    let transport = JsTransport::open(module, CallDeadline::default_call())
        .map_err(|err| format!("INSTALLATION_PLUGIN: {source}: {err}"))?;
    let namespace = validate_declaration(source, transport.declaration())?;
    Ok((namespace, transport))
}

fn validate_declaration(source: &str, declared: &StdioFrame) -> Result<Namespace, String> {
    let failed = |err| format!("INSTALLATION_PLUGIN: {source}: {err}");
    let namespace = DeclaredPlugin::installation_namespace(declared).map_err(failed)?;
    DeclaredPlugin::from_declare(&namespace, &installation_capabilities(), declared.clone())
        .map_err(failed)?;
    Ok(namespace)
}

pub(super) fn plugin_factory_with_transport(
    source: &str,
    module: VerifiedModule,
    transport: JsTransport,
) -> Result<InstallationPlugin, String> {
    let namespace = validate_declaration(source, transport.declaration())?;
    Ok((namespace, Arc::new(JsFactory::new(module, transport))))
}

pub(super) fn plugin_factory_with_declaration(
    source: &str,
    module: VerifiedModule,
    declared: &StdioFrame,
    first: Option<JsTransport>,
) -> Result<InstallationPlugin, String> {
    let namespace = validate_declaration(source, declared)?;
    let factory = match first {
        Some(transport) => JsFactory::new(module, transport),
        None => JsFactory::lazy(module, Some(declared.clone())),
    };
    Ok((namespace, Arc::new(factory)))
}

pub(super) struct LoadedImport {
    pub source: String,
    pub bytes: Vec<u8>,
}

pub(super) fn verify_locked_imports(dir: &Path, imports: &[LoadedImport]) -> Result<(), Refusal> {
    let files = files_for_dir(dir).map_err(installation_error)?;
    let lock = read_lock(&files)?;
    for item in imports {
        let hash = locked_hash(&lock, &item.source)?;
        drop(
            VerifiedModule::from_bytes(&item.bytes, &hash)
                .map_err(|err| js_refusal(&item.source, &err))?,
        );
    }
    Ok(())
}

fn read_lock(files: &FilesPower) -> Result<LockFile, Refusal> {
    let lock = match files.read_to_string(LOCK) {
        Ok(lock) => lock,
        Err(FilesError::NotFound { .. }) => {
            return Err(cli_refusal(
                "LOCK_MISSING",
                format!("{LOCK} is missing"),
                "run telar update",
            ));
        }
        Err(err) => return Err(invalid_lock(err.to_string())),
    };
    validate_lock_document(&lock).map_err(invalid_lock)?;
    serde_json::from_str(&lock).map_err(|err| invalid_lock(err.to_string()))
}

fn locked_hash(lock: &LockFile, source: &str) -> Result<Sha256Hex, Refusal> {
    let mut matches = lock.imports.iter().filter(|entry| entry.source == source);
    let entry = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or_else(|| invalid_lock(format!("{LOCK} must pin {source:?} exactly once")))?;
    Sha256Hex::new(entry.sha256.clone()).map_err(|err| invalid_lock(err.to_string()))
}

pub(super) fn locked_hashes(dir: &Path) -> BTreeMap<String, String> {
    files_for_dir(dir)
        .ok()
        .and_then(|files| read_lock(&files).ok())
        .map_or_default(|lock| {
            lock.imports
                .into_iter()
                .map(|entry| (entry.source, entry.sha256))
                .collect()
        })
}

pub(super) fn require_current_lock(dir: &Path, candidate: &str) -> Result<(), Refusal> {
    let files = files_for_dir(dir).map_err(installation_error)?;
    let current = read_lock(&files)?;
    let wanted: LockFile =
        serde_json::from_str(candidate).map_err(|err| invalid_lock(err.to_string()))?;
    require_lock_pins(&current, &wanted.imports)
}

fn require_lock_pins(current: &LockFile, wanted: &[LockedImport]) -> Result<(), Refusal> {
    if current.imports == wanted {
        return Ok(());
    }
    Err(cli_refusal(
        "LOCK_STALE",
        format!("{LOCK} does not pin the installation imports of {CONFIG} as they are now"),
        "run telar update, review the hashes it prints, then run telar check",
    ))
}

fn invalid_lock(message: String) -> Refusal {
    cli_refusal("INVALID_LOCK", message, "run telar update")
}

pub(super) fn read_module_in(dir: &Path, source: &str) -> Result<Vec<u8>, String> {
    read_module_in_with(dir, source, CachePolicy::ReadWrite)
}

pub(super) fn read_module_in_with(
    dir: &Path,
    source: &str,
    cache: CachePolicy,
) -> Result<Vec<u8>, String> {
    if let Some(release) = GitHubRelease::parse(source)? {
        return release.module_with(cache);
    }
    if !source.starts_with("./") && !source.starts_with("../") {
        return Err(String::from(
            "INVALID_INSTALLATION: use a relative module path",
        ));
    }
    let abs = dir.join(source);
    let raw = abs
        .to_str()
        .ok_or_else(|| format!("INSTALLATION_NOT_FOUND: {source}: non-UTF-8 path"))?;
    let (files, path) = grant_for_path(raw)?;
    files
        .read_bytes(&path)
        .map_err(|err| format!("INSTALLATION_NOT_FOUND: {source}: {err}"))
}

pub(super) fn candidate_lock<'a>(
    imports: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<String, String> {
    let entries = imports
        .into_iter()
        .map(|(source, bytes)| LockedImport {
            source: source.to_owned(),
            sha256: sha256_bytes_hex(bytes),
        })
        .collect();
    let lock = LockFile {
        format: LockFormat::V1,
        imports: entries,
    };
    let rendered = serde_json::to_string_pretty(&lock)
        .map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    let rendered = format!("{rendered}\n");
    validate_lock_document(&rendered).map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    Ok(rendered)
}

pub(super) fn prepare_module(
    source: &str,
    module: VerifiedModule,
) -> Result<VerifiedModule, String> {
    if !matches!(source.rsplit_once('.'), Some((_, "ts" | "mts"))) {
        return Ok(module);
    }
    let compiled = strip_types(source, module.source())?;
    verify_source(source, compiled.as_bytes())
}

pub(super) fn verify_source(source: &str, bytes: &[u8]) -> Result<VerifiedModule, String> {
    let hash = Sha256Hex::new(sha256_bytes_hex(bytes)).map_err(|err| err.to_string())?;
    VerifiedModule::from_bytes(bytes, &hash).map_err(|err| {
        let code = if matches!(err, JsError::HashMismatch { .. }) {
            "INSTALLATION_HASH_MISMATCH"
        } else {
            "INSTALLATION_PLUGIN"
        };
        format!("{code}: {source}: {err}")
    })
}
