use super::config_imports::installation_source;
use super::grant_for_path;
use super::js_transport::{JsFactory, JsTransport};
use super::lock_schema::validate_lock_document;
use super::refusal::Refusal;
use super::release::GitHubRelease;
use super::typescript::strip_types;
use core::iter;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use telar_core::protocol::{Namespace, Sha256Hex, sha256_bytes_hex};
use telar_js::plugin::{JsError, VerifiedModule};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::CallDeadline;
use telar_scenario::plugin::DeclaredPlugin;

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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LockedImport {
    source: String,
    sha256: String,
}

type InstallationPlugin = (Namespace, Arc<JsFactory>);
type VerifiedInstallation = (String, VerifiedModule);

pub(super) fn load_installation() -> Result<Option<InstallationPlugin>, Refusal> {
    let Some((source, module)) = verified_installation()? else {
        return Ok(None);
    };
    plugin_factory(&source, module)
        .map(Some)
        .map_err(installation_error)
}

pub(super) fn verified_installation() -> Result<Option<VerifiedInstallation>, Refusal> {
    let (files, config_path) = grant_for_path(CONFIG).map_err(installation_error)?;
    let config = match files.read_to_string(&config_path) {
        Ok(config) => config,
        Err(FilesError::NotFound { .. }) => return Ok(None),
        Err(err) => return Err(installation_error(format!("{CONFIG}: {err}"))),
    };
    let lock = read_lock(&files)?;
    let source = installation_source(&config).map_err(installation_error)?;
    let hash = locked_hash(lock, &source)?;
    let bytes = read_module(&source).map_err(installation_error)?;
    let verified =
        VerifiedModule::from_bytes(&bytes, &hash).map_err(|err| js_refusal(&source, &err))?;
    let module = prepare_module(&source, verified).map_err(installation_error)?;
    Ok(Some((source, module)))
}

fn installation_error(message: String) -> Refusal {
    Refusal::new(
        "INSTALLATION_ERROR",
        message,
        "Check the installation and run telar check.",
    )
}

fn js_refusal(source: &str, err: &JsError) -> Refusal {
    let message = format!("{source}: {err}");
    if matches!(err, JsError::HashMismatch { .. }) {
        Refusal::new(
            "INSTALLATION_HASH_MISMATCH",
            message,
            "the installation changed since telar.lock was written; review it, then run telar check to lock it again",
        )
    } else {
        installation_error(message)
    }
}

pub(super) fn plugin_factory(
    source: &str,
    module: VerifiedModule,
) -> Result<InstallationPlugin, String> {
    let failed = |err| format!("INSTALLATION_PLUGIN: {source}: {err}");
    let transport = JsTransport::open(&module, CallDeadline::default_call()).map_err(failed)?;
    let declared = transport.declaration();
    let namespace = DeclaredPlugin::installation_namespace(declared).map_err(failed)?;
    DeclaredPlugin::from_declare(&namespace, &BTreeSet::new(), declared.clone()).map_err(failed)?;
    Ok((namespace, Arc::new(JsFactory::new(module, transport))))
}

fn read_lock(files: &FilesPower) -> Result<LockFile, Refusal> {
    let lock = match files.read_to_string(LOCK) {
        Ok(lock) => lock,
        Err(FilesError::NotFound { .. }) => {
            return Err(Refusal::new(
                "LOCK_MISSING",
                format!("{LOCK} is missing"),
                "run telar check",
            ));
        }
        Err(err) => return Err(invalid_lock(err.to_string())),
    };
    validate_lock_document(&lock).map_err(invalid_lock)?;
    serde_json::from_str(&lock).map_err(|err| invalid_lock(err.to_string()))
}

fn locked_hash(lock: LockFile, source: &str) -> Result<Sha256Hex, Refusal> {
    let mut matches = lock
        .imports
        .into_iter()
        .filter(|entry| entry.source == source);
    let entry = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or_else(|| invalid_lock(format!("{LOCK} must pin {source:?} exactly once")))?;
    Sha256Hex::new(entry.sha256).map_err(|err| invalid_lock(err.to_string()))
}

fn invalid_lock(message: String) -> Refusal {
    Refusal::new("INVALID_LOCK", message, "run telar check")
}

pub(super) fn read_module(source: &str) -> Result<Vec<u8>, String> {
    if let Some(release) = GitHubRelease::parse(source)? {
        return release.module();
    }
    if !source.starts_with("./") && !source.starts_with("../") {
        return Err(String::from(
            "INVALID_INSTALLATION: use a relative module path",
        ));
    }
    let (files, path) = grant_for_path(source)?;
    files
        .read_bytes(&path)
        .map_err(|err| format!("INSTALLATION_NOT_FOUND: {source}: {err}"))
}

pub(super) fn candidate<'a>(
    source: &str,
    bytes: &[u8],
    imports: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Result<(VerifiedModule, String), String> {
    let hash = hash_bytes(bytes)?;
    let module = verify_module(source, bytes, &hash)?;
    let entry = LockedImport {
        source: source.to_owned(),
        sha256: hash.as_str().to_owned(),
    };
    let imports = iter::once(entry)
        .chain(imports.into_iter().map(|(path, text)| LockedImport {
            source: path.clone(),
            sha256: sha256_bytes_hex(text.as_bytes()),
        }))
        .collect();
    let lock = LockFile {
        format: LockFormat::V1,
        imports,
    };
    let lock = serde_json::to_string_pretty(&lock)
        .map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    Ok((module, format!("{lock}\n")))
}

pub(super) fn prepare_module(
    source: &str,
    module: VerifiedModule,
) -> Result<VerifiedModule, String> {
    if !matches!(source.rsplit_once('.'), Some((_, "ts" | "mts"))) {
        return Ok(module);
    }
    let compiled = strip_types(source, module.source())?;
    verify_module(
        source,
        compiled.as_bytes(),
        &hash_bytes(compiled.as_bytes())?,
    )
}

pub(super) fn verify_source(source: &str, bytes: &[u8]) -> Result<VerifiedModule, String> {
    verify_module(source, bytes, &hash_bytes(bytes)?)
}

fn hash_bytes(bytes: &[u8]) -> Result<Sha256Hex, String> {
    Sha256Hex::new(sha256_bytes_hex(bytes)).map_err(|err| err.to_string())
}

fn verify_module(source: &str, bytes: &[u8], sha256: &Sha256Hex) -> Result<VerifiedModule, String> {
    VerifiedModule::from_bytes(bytes, sha256).map_err(|err| {
        let code = if matches!(err, JsError::HashMismatch { .. }) {
            "INSTALLATION_HASH_MISMATCH"
        } else {
            "INSTALLATION_PLUGIN"
        };
        format!("{code}: {source}: {err}")
    })
}
