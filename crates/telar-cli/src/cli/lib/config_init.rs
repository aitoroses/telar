use super::Streams;
use super::config::{DEFAULT_DISK_BUDGET_BYTES, parse_seating};
use super::config_modules::{collect_modules, evaluate_for_check};
use super::config_types::{add_types_paths, write_editor_types};
use super::configuration::{ConfigFailure, admit_spec, installation_call, require_named_export};
use super::home::{CliEnv, files_for_dir, register_home};
use super::installation::{
    CONFIG, LOCK, candidate_lock, plugin_factory, prepare_module, read_module_in, verify_source,
};
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::release::GitHubRelease;
use super::runner_impl::uncovered_owing_roles;
use core::str;
use serde_json::json;
use std::io::{self, Write};
use std::path::Path;
use telar_core::protocol::{Namespace, parse_exact_json};
use telar_js::VerifiedModule;
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::{CallDeadline, ExitCode};

const TS_CONFIG_PATH: &str = "tsconfig.json";

pub(super) fn cmd_init(
    source: &str,
    cwd: &Path,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match init(source, cwd) {
        Ok(namespace) => {
            let registration = match register_home(
                namespace.as_str(),
                cwd,
                Some(DEFAULT_DISK_BUDGET_BYTES),
                cli_env,
            ) {
                Ok(registration) => registration,
                Err(error) => {
                    return streams.refused(&cli_refusal(
                        "INIT_FAILED",
                        error,
                        "Check HOME and the XDG directories.",
                    ));
                }
            };
            match registration.notice(namespace.as_str(), cwd) {
                Ok(Some(line)) => writeln!(streams.err, "{line}")?,
                Ok(None) => {}
                Err(refusal) => return streams.refused(&refusal),
            }
            writeln!(streams.out, "INITIALIZED {CONFIG}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(ConfigFailure::Refused(refusal)) => streams.refused(&refusal),
        Err(ConfigFailure::Failed(error)) => streams.refused(&cli_refusal(
            "INIT_FAILED",
            error,
            "Check the installation path and working directory.",
        )),
    }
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
        .and_then(|collected| {
            evaluate_for_check(
                minimal_config,
                &collected,
                super::release::CachePolicy::ReadWrite,
            )
        })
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
