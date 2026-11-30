use super::grant_for_path;
use super::home::files_for_dir;
use super::js_transport::{JsFactory, JsTransport};
use super::lock_schema::validate_lock_document;
use oxc::allocator::Allocator;
use oxc::ast::ast::{ImportDeclarationSpecifier, Statement};
use oxc::parser::Parser;
use oxc::span::SourceType;
use oxc::str::JSStr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::path::Path;
use std::sync::Arc;
use telar_core::protocol::{Namespace, Sha256Hex, sha256_bytes_hex};
use telar_js::plugin::{JsError, VerifiedModule};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::CallDeadline;
use telar_scenario::plugin::DeclaredPlugin;

const CONFIG: &str = "telar.config.ts";
const LOCK: &str = "telar.lock";

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
enum LockFormat {
    #[serde(rename = "telar.lock/1")]
    V1,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    format: LockFormat,
    imports: [LockedImport; 1],
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LockedImport {
    source: String,
    sha256: String,
}

type InstallationPlugin = (Namespace, Arc<JsFactory>);

pub(super) fn load_installation() -> Result<Option<InstallationPlugin>, String> {
    let cwd =
        env::current_dir().map_err(|err| format!("failed to resolve working directory: {err}"))?;
    load_installation_in(&cwd)
}

pub(super) fn load_installation_in(dir: &Path) -> Result<Option<InstallationPlugin>, String> {
    let files = files_for_dir(dir)?;
    let config = match files.read_to_string(CONFIG) {
        Ok(config) => config,
        Err(FilesError::NotFound { .. }) => return Ok(None),
        Err(err) => return Err(format!("INVALID_CONFIG: {CONFIG}: {err}")),
    };
    let source =
        installation_source(&config).map_err(|err| format!("INVALID_CONFIG: {CONFIG}: {err}"))?;
    let module_abs = dir.join(&source);
    let module_str = module_abs
        .to_str()
        .ok_or_else(|| format!("INSTALLATION_NOT_FOUND: {source}: non-UTF-8 path"))?;
    let (module_files, module_path) = grant_for_path(module_str)?;
    let bytes = module_files
        .read_bytes(&module_path)
        .map_err(|err| format!("INSTALLATION_NOT_FOUND: {source}: {err}"))?;
    let module = lock_module(&files, &source, &bytes)?;
    let failed = |err| format!("INSTALLATION_PLUGIN: {source}: {err}");
    let transport = JsTransport::open(&module, CallDeadline::default_call()).map_err(failed)?;
    let declared = transport.declaration();
    let namespace = DeclaredPlugin::installation_namespace(declared).map_err(failed)?;
    DeclaredPlugin::from_declare(&namespace, &BTreeSet::new(), declared.clone()).map_err(failed)?;
    Ok(Some((
        namespace,
        Arc::new(JsFactory::new(module, transport)),
    )))
}

fn installation_source(config: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, config, SourceType::ts().with_module(true)).parse();
    if let Some(err) = parsed.diagnostics.first() {
        return Err(err.to_string());
    }
    let mut imports = parsed.program.body.iter().filter_map(|statement| {
        let Statement::ImportDeclaration(import) = statement else {
            return None;
        };
        let has_value_specifier = import.specifiers.as_ref().is_none_or(|specifiers| {
            specifiers.is_empty()
                || specifiers.iter().any(|specifier| match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                        !specifier.import_kind.is_type()
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(_)
                    | ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => true,
                })
        });
        (!import.import_kind.is_type() && has_value_specifier).then_some(import.source.value)
    });
    match (imports.next().and_then(JSStr::as_str), imports.next()) {
        (Some(source), None) if source.starts_with("./") || source.starts_with("../") => {
            Ok(source.to_owned())
        }
        _ => Err(String::from("import one installation by relative path")),
    }
}

fn lock_module(files: &FilesPower, source: &str, bytes: &[u8]) -> Result<VerifiedModule, String> {
    let invalid_lock = |err| format!("INVALID_LOCK: {LOCK}: {err}");
    let lock = match files.read_to_string(LOCK) {
        Ok(lock) => lock,
        Err(FilesError::NotFound { .. }) => {
            let sha256 = Sha256Hex::new(sha256_bytes_hex(bytes)).map_err(|err| err.to_string())?;
            let module = verify_module(source, bytes, &sha256)?;
            let lock = LockFile {
                format: LockFormat::V1,
                imports: [LockedImport {
                    source: source.to_owned(),
                    sha256: sha256.as_str().to_owned(),
                }],
            };
            let serialized = serde_json::to_string_pretty(&lock)
                .map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
            if files
                .write_new_string(LOCK, &format!("{serialized}\n"))
                .map_err(invalid_lock)?
            {
                return Ok(module);
            }
            files.read_to_string(LOCK).map_err(invalid_lock)?
        }
        Err(err) => return Err(invalid_lock(err)),
    };
    validate_lock_document(&lock).map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    let LockFile {
        imports: [entry], ..
    } = serde_json::from_str(&lock).map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    if entry.source != source {
        return Err(format!(
            "INVALID_LOCK: {LOCK} pins {:?}; {CONFIG} imports {source:?}",
            entry.source
        ));
    }
    let sha256 =
        Sha256Hex::new(entry.sha256).map_err(|err| format!("INVALID_LOCK: {LOCK}: {err}"))?;
    verify_module(source, bytes, &sha256)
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
