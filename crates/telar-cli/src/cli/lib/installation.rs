use super::js_transport::JsTransportFactory;
use super::normalize_lexical;
use super::plugins::{PluginSpec, mint_process_power};
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::path::Path;
use std::rc::Rc;
use telar_core::protocol::{ExactJson, Namespace, Sha256Hex, parse_exact_json};
use telar_core::world::{GrantIssuer, PowerKind};
use telar_js::{JsError, Limits, VerifiedModule};
use telar_powers::files::{FilesError, FilesPower};
use telar_scenario::plugin::PluginSet;

const DEFAULT_MANIFEST: &str = "telar.json";
const EXPECTED_FORMAT: &str = "telar.installation/1";

#[derive(Debug, Clone)]
pub(super) struct LoadedInstallation {
    pub namespace: Namespace,
    pub module: VerifiedModule,
    pub config: Option<Value>,
}

struct ParsedManifest {
    namespace: Namespace,
    module_path: String,
    sha256: Sha256Hex,
    config_path: Option<String>,
}

pub(super) fn load_installation(
    explicit_path: Option<&str>,
) -> Result<Option<LoadedInstallation>, String> {
    let raw_path = explicit_path.unwrap_or(DEFAULT_MANIFEST);
    let (files, file_name) = grant_for_installation_file(raw_path)?;
    let raw_text = match files.read_to_string(&file_name) {
        Ok(text) => text,
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. })
            if explicit_path.is_none() =>
        {
            return Ok(None);
        }
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. }) => {
            return Err(format!(
                "INSTALLATION_NOT_FOUND: installation file {raw_path:?} was not found. Fix: check --installation path or create {DEFAULT_MANIFEST}."
            ));
        }
        Err(err) => {
            return Err(format!(
                "INSTALLATION_INVALID: cannot read {raw_path:?}: {err}. Fix: ensure {raw_path:?} is a readable file without symlinks."
            ));
        }
    };
    let manifest = parse_manifest(&raw_text, raw_path)?;
    let module = read_verified_module(&files, &manifest)?;
    let config = match &manifest.config_path {
        Some(path) => Some(read_config_file(&files, path)?),
        None => None,
    };
    Ok(Some(LoadedInstallation {
        namespace: manifest.namespace,
        module,
        config,
    }))
}

pub(super) fn build_plugin_set(
    plugin_specs: &[PluginSpec],
    installation: Option<&LoadedInstallation>,
) -> Result<Option<PluginSet>, String> {
    if plugin_specs.is_empty() && installation.is_none() {
        return Ok(None);
    }
    let mut set = if plugin_specs.is_empty() {
        PluginSet::empty()
    } else {
        let (power, cmds) = mint_process_power(plugin_specs)?;
        PluginSet::new(&power, cmds)
    };
    if let Some(inst) = installation {
        if set.contains_namespace(&inst.namespace) {
            return Err(format!(
                "INSTALLATION_NAMESPACE: namespace {} is configured by both telar.json and --plugin. Fix: remove --plugin {} or use a distinct namespace.",
                inst.namespace, inst.namespace
            ));
        }
        let factory = Rc::new(JsTransportFactory::new(
            inst.module.clone(),
            Limits::standard(),
        ));
        set.insert_module(inst.namespace.clone(), factory);
    }
    Ok(Some(set))
}

fn grant_for_installation_file(raw_path: &str) -> Result<(FilesPower, String), String> {
    let cwd =
        env::current_dir().map_err(|err| format!("failed to resolve working directory: {err}"))?;
    let path = Path::new(raw_path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let abs = normalize_lexical(&joined);
    let file_name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            format!(
                "INSTALLATION_NOT_FOUND: invalid installation path {raw_path:?}. Fix: pass a path to a {DEFAULT_MANIFEST} file."
            )
        })?
        .to_owned();
    let parent = abs.parent().ok_or_else(|| {
        format!(
            "INSTALLATION_NOT_FOUND: installation path {raw_path:?} has no parent directory. Fix: pass a path to a {DEFAULT_MANIFEST} file."
        )
    })?;
    let root_str = parent
        .to_str()
        .ok_or_else(|| String::from("INSTALLATION_INVALID: non-UTF-8 installation directory"))?
        .to_owned();
    let kind = PowerKind::Files { root: root_str };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let files = FilesPower::from_grant(grant).map_err(|err| err.to_string())?;
    Ok((files, file_name))
}

struct InstallationBlock {
    namespace: Namespace,
    module_path: String,
    sha256: Sha256Hex,
}

fn parse_manifest(raw_text: &str, raw_path: &str) -> Result<ParsedManifest, String> {
    let exact = parse_exact_json(raw_text).map_err(|err| {
        format!(
            "INSTALLATION_INVALID: {raw_path} is not valid JSON: {err}. Fix: write a valid {EXPECTED_FORMAT} JSON object."
        )
    })?;
    let obj = exact.as_object().ok_or_else(|| {
        format!(
            "INSTALLATION_INVALID: {raw_path} must be a JSON object. Fix: wrap the manifest in {{ \"format\": \"{EXPECTED_FORMAT}\", \"installation\": ... }}."
        )
    })?;
    check_allowed_keys(obj, &["format", "installation", "config"], raw_path)?;
    match obj.get("format").and_then(ExactJson::as_str) {
        Some(EXPECTED_FORMAT) => {}
        _ => {
            return Err(format!(
                "INSTALLATION_INVALID: {raw_path} must set \"format\": \"{EXPECTED_FORMAT}\". Fix: update the format field to \"{EXPECTED_FORMAT}\"."
            ));
        }
    }
    let inst_obj = obj
        .get("installation")
        .and_then(ExactJson::as_object)
        .ok_or_else(|| {
            format!(
                "INSTALLATION_INVALID: {raw_path} missing \"installation\" object. Fix: add \"installation\": {{ \"namespace\", \"module\", \"sha256\" }}."
            )
        })?;
    let block = parse_installation_block(inst_obj, raw_path)?;
    let config_path = parse_optional_config(obj, raw_path)?;
    Ok(ParsedManifest {
        namespace: block.namespace,
        module_path: block.module_path,
        sha256: block.sha256,
        config_path,
    })
}

fn parse_installation_block(
    inst_obj: &BTreeMap<String, ExactJson>,
    raw_path: &str,
) -> Result<InstallationBlock, String> {
    check_allowed_keys(
        inst_obj,
        &["namespace", "module", "sha256"],
        &format!("{raw_path}.installation"),
    )?;
    let raw_ns = inst_obj
        .get("namespace")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| {
            format!(
                "INSTALLATION_NAMESPACE: {raw_path} missing installation.namespace string. Fix: set installation.namespace to a lowercase identifier."
            )
        })?;
    let namespace = Namespace::new(raw_ns).map_err(|err| {
        format!(
            "INSTALLATION_NAMESPACE: invalid installation.namespace {raw_ns:?}: {err}. Fix: use a lowercase identifier such as \"score\" or \"guild\"."
        )
    })?;
    let module_path = req_non_empty(inst_obj, "module", raw_path)?;
    let raw_sha = inst_obj
        .get("sha256")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| {
            format!(
                "INSTALLATION_HASH_MISMATCH: {raw_path} missing installation.sha256 string. Fix: set installation.sha256 to the 64-character lowercase SHA-256 hex digest of {module_path:?}."
            )
        })?;
    let sha256 = Sha256Hex::new(raw_sha).map_err(|err| {
        format!(
            "INSTALLATION_HASH_MISMATCH: invalid installation.sha256 {raw_sha:?}: {err}. Fix: set installation.sha256 to the 64-character lowercase SHA-256 hex digest of {module_path:?}."
        )
    })?;
    Ok(InstallationBlock {
        namespace,
        module_path,
        sha256,
    })
}

fn parse_optional_config(
    obj: &BTreeMap<String, ExactJson>,
    raw_path: &str,
) -> Result<Option<String>, String> {
    match obj.get("config") {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => Err(format!(
            "INSTALLATION_INVALID: {raw_path} field \"config\" must be a non-empty relative path string. Fix: set \"config\" to a JSON file path or omit it."
        )),
    }
}

fn check_allowed_keys(
    obj: &BTreeMap<String, ExactJson>,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "INSTALLATION_INVALID: unexpected key {key:?} in {context}. Fix: remove {key:?}; allowed keys are {}.",
                allowed.join(", ")
            ));
        }
    }
    Ok(())
}

fn req_non_empty(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    raw_path: &str,
) -> Result<String, String> {
    match obj.get(key).and_then(ExactJson::as_str) {
        Some(s) if !s.is_empty() => Ok(s.to_owned()),
        _ => Err(format!(
            "INSTALLATION_INVALID: {raw_path} missing non-empty installation.{key}. Fix: set installation.{key} to a non-empty string."
        )),
    }
}

fn read_verified_module(
    files: &FilesPower,
    manifest: &ParsedManifest,
) -> Result<VerifiedModule, String> {
    let bytes = files.read_bytes(&manifest.module_path).map_err(|err| match err {
        FilesError::NotFound { .. } => format!(
            "INSTALLATION_NOT_FOUND: installation module {:?} was not found. Fix: place the bundled module at {:?} relative to {DEFAULT_MANIFEST}.",
            manifest.module_path, manifest.module_path
        ),
        FilesError::InvalidRoot { .. }
        | FilesError::PathEscape { .. }
        | FilesError::SymlinkRejected { .. }
        | FilesError::Io { .. }
        | FilesError::Sqlite { .. } => format!(
            "INSTALLATION_INVALID: cannot read installation module {:?}: {err}. Fix: ensure {:?} is a local relative file inside the installation directory.",
            manifest.module_path, manifest.module_path
        ),
    })?;
    VerifiedModule::from_bytes(&bytes, &manifest.sha256).map_err(|err| match err {
        JsError::HashMismatch { expected, actual } => format!(
            "INSTALLATION_HASH_MISMATCH: module {:?} sha256 mismatch (expected {expected}, got {actual}). Fix: update installation.sha256 in {DEFAULT_MANIFEST} or restore the expected module.",
            manifest.module_path
        ),
        JsError::InvalidUtf8 { .. }
        | JsError::TimedOut
        | JsError::Runtime { .. }
        | JsError::MissingExport { .. }
        | JsError::InvalidReply { .. } => format!(
            "INSTALLATION_INVALID: module {:?}: {err}. Fix: ensure the module is valid UTF-8 JavaScript.",
            manifest.module_path
        ),
    })
}

fn read_config_file(files: &FilesPower, path: &str) -> Result<Value, String> {
    let raw = files.read_to_string(path).map_err(|err| match err {
        FilesError::NotFound { .. } => format!(
            "INSTALLATION_NOT_FOUND: installation config {path:?} was not found. Fix: create {path:?} relative to {DEFAULT_MANIFEST} or remove \"config\"."
        ),
        FilesError::InvalidRoot { .. }
        | FilesError::PathEscape { .. }
        | FilesError::SymlinkRejected { .. }
        | FilesError::Io { .. }
        | FilesError::Sqlite { .. } => format!(
            "INSTALLATION_INVALID: cannot read installation config {path:?}: {err}. Fix: ensure {path:?} is a readable relative file."
        ),
    })?;
    parse_exact_json(&raw)
        .map(|exact| exact.to_value())
        .map_err(|err| {
            format!(
                "INSTALLATION_INVALID: installation config {path:?} is not valid JSON: {err}. Fix: correct the JSON syntax in {path:?}."
            )
        })
}
