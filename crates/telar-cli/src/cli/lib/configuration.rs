use super::config_imports::{installation_source, read_dependencies};
use super::installation::{
    CONFIG, LOCK, candidate, plugin_factory, prepare_module, read_module, verify_source,
};
use super::js_transport::JsTransport;
use super::release::GitHubRelease;
use super::typescript::{TS_CONFIG, check_types, strip_types};
use super::{Streams, default_evaluators, default_validators, grant_for_path, normalize_lexical};
use core::str;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use telar_core::protocol::{InstallationSpec, Namespace, StoredInstallationSpec, parse_exact_json};
use telar_js::plugin::{VerifiedModule, evaluate_config};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::load_scenario_from_str;
use telar_scenario::plugin::{PluginSet, PluginTransport, StdioFrame};
use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

const TS_CONFIG_PATH: &str = "tsconfig.json";

pub(super) struct CheckedInstallation {
    pub name: Namespace,
    pub spec: InstallationSpec,
    pub scenario_count: usize,
}

pub(super) fn cmd_init(
    source: &str,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match init(source) {
        Ok(()) => {
            writeln!(streams.out, "INITIALIZED {CONFIG}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => refuse(
            streams.err,
            "INIT_FAILED",
            &error,
            "Check the installation path and working directory.",
        ),
    }
}

pub(super) fn cmd_check_config(
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match check_config() {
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
        Err(error) => refuse(
            streams.err,
            "CHECK_FAILED",
            &error,
            "Fix the configuration or the installation and run telar check.",
        ),
    }
}

pub(super) fn refuse(
    err: &mut impl Write,
    code: &str,
    message: &str,
    fix: &str,
) -> io::Result<ExitCode> {
    writeln!(
        err,
        "{}",
        json!({ "code": code, "message": message, "fix": fix })
    )?;
    Ok(ExitCode::from(1))
}

fn init(source: &str) -> Result<(), String> {
    let (files, path) = grant_for_path(CONFIG)?;
    match files.read_to_string(&path) {
        Err(FilesError::NotFound { .. }) => {}
        Ok(_) => return Err(format!("{CONFIG} already exists")),
        Err(err) => return Err(err.to_string()),
    }
    let bytes = read_module(source)?;
    let (module, lock) = candidate(source, &bytes, [])?;
    let module = prepare_module(source, module)?;
    let (namespace, _) = plugin_factory(source, module)?;
    let exported = namespace.as_str();
    let specifier = serde_json::to_string(source).map_err(|err| err.to_string())?;
    let config = format!(
        "import {{ {exported} as installation }} from {specifier};\n\nexport default installation.config({{ name: \"{exported}\" }});\n"
    );
    let ts_config = if let Some(release) = GitHubRelease::parse(source)? {
        let (_, path) = release.declarations()?;
        add_types_path(source, &path)?
    } else {
        TS_CONFIG.to_owned()
    };
    write_if_same(&files, TS_CONFIG_PATH, &ts_config)?;
    write_if_same(&files, LOCK, &lock)?;
    write_if_same(&files, &path, &config)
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

pub(super) fn check_config() -> Result<CheckedInstallation, String> {
    let (files, path) = grant_for_path(CONFIG)?;
    let text = files
        .read_to_string(&path)
        .map_err(|err| format!("{CONFIG}: {err}"))?;
    let source = installation_source(&text)?;
    let bytes = read_module(&source)?;
    let dependencies = read_dependencies(&text, &source)?;
    let (module, lock) = candidate(&source, &bytes, &dependencies)?;
    let checked = check_installation(&text, &source, &bytes, module, &dependencies)?;
    files
        .replace_string(LOCK, &lock)
        .map_err(|err| err.to_string())?;
    Ok(checked)
}

fn check_installation(
    text: &str,
    source: &str,
    bytes: &[u8],
    module: VerifiedModule,
    dependencies: &BTreeMap<String, String>,
) -> Result<CheckedInstallation, String> {
    check_config_types(text, source, bytes, dependencies)?;
    let compiled = strip_types(CONFIG, text)?;
    let module = prepare_module(source, module)?;
    let deadline = CallDeadline::default_call();
    let module_name = source.strip_prefix("./").unwrap_or(source).to_owned();
    let mut modules = vec![(module_name, module.clone())];
    for (path, text) in dependencies {
        let dependency = prepare_module(path, verify_source(path, text.as_bytes())?)?;
        modules.push((path.clone(), dependency));
    }
    let config = evaluate_config(&compiled, modules, move || deadline.is_expired())
        .map_err(|err| format!("CONFIG_EVALUATION: {err}"))?;
    let config: Value = serde_json::from_str(&config).map_err(|err| err.to_string())?;
    let name = config_name(&config)?;
    let mut transport =
        JsTransport::open(&module, CallDeadline::default_call()).map_err(|err| err.to_string())?;
    admit_configuration(&mut transport, &config)?;
    let raw_spec = installation_call(&mut transport, "install:spec", &config)?;
    let spec = admit_spec(&raw_spec)?;
    let pack = installation_call(&mut transport, "install:pack", &config)?;
    let plugins = configured_plugins(source, module)?;
    let scenario_count = run_pack(&raw_spec, &config, pack, &plugins)?;
    Ok(CheckedInstallation {
        name,
        spec,
        scenario_count,
    })
}

fn check_config_types(
    text: &str,
    source: &str,
    bytes: &[u8],
    dependencies: &BTreeMap<String, String>,
) -> Result<(), String> {
    let mut files = vec![(String::from("/team/telar.config.ts"), text.to_owned())];
    files.extend(
        dependencies
            .iter()
            .map(|(path, text)| (virtual_path(path), text.clone())),
    );

    if let Some(release) = GitHubRelease::parse(source)? {
        let (types, _) = release.declarations()?;
        let declaration_path = "/team/installation.d.mts";
        files.push((declaration_path.to_owned(), types));
        return check_types(files, add_types_path(source, Path::new(declaration_path))?);
    }
    add_local_types(&mut files, source, bytes)?;
    check_types(files, TS_CONFIG.to_owned())
}

fn virtual_path(path: &str) -> String {
    normalize_lexical(&Path::new("/team").join(path))
        .display()
        .to_string()
}

fn add_types_path(source: &str, path: &Path) -> Result<String, String> {
    let mut options: Value = serde_json::from_str(TS_CONFIG).map_err(|err| err.to_string())?;
    let compiler = options
        .get_mut("compilerOptions")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| String::from("missing compiler options"))?;
    compiler.insert(String::from("paths"), json!({ (source): [path] }));
    serde_json::to_string_pretty(&options).map_err(|err| err.to_string())
}

fn add_local_types(
    files: &mut Vec<(String, String)>,
    source: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let vpath = virtual_path(source);
    let module_text = str::from_utf8(bytes).map_err(|err| err.to_string())?;
    files.push((vpath, module_text.to_owned()));
    if let Some((stem, extension @ ("mjs" | "js"))) = source.rsplit_once('.') {
        let extension = if extension == "mjs" { "d.mts" } else { "d.ts" };
        let declarations = format!("{stem}.{extension}");
        let (power, relative) = grant_for_path(&declarations)?;
        match power.read_to_string(&relative) {
            Ok(text) => {
                let path = normalize_lexical(&Path::new("/team").join(declarations));
                files.push((path.display().to_string(), text));
            }
            Err(FilesError::NotFound { .. }) => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

fn config_name(config: &Value) -> Result<Namespace, String> {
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

fn admit_configuration(transport: &mut JsTransport, config: &Value) -> Result<(), String> {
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

fn installation_call(
    transport: &mut JsTransport,
    point: &str,
    config: &Value,
) -> Result<Value, String> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
        args: Some(json!({ "config": config })),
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

fn admit_spec(spec: &Value) -> Result<InstallationSpec, String> {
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

fn configured_plugins(source: &str, module: VerifiedModule) -> Result<PluginSet, String> {
    let (namespace, factory) = plugin_factory(source, module)?;
    let mut plugins = PluginSet::empty();
    plugins.insert_module(namespace, factory);
    Ok(plugins)
}

fn run_pack(
    spec: &Value,
    config: &Value,
    pack: Value,
    plugins: &PluginSet,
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
                    .map(|issue| format!("{}: {}", issue.path, issue.message))
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
        let options = RunOptions::in_memory(default_validators())
            .with_evaluators(default_evaluators())
            .with_plugins(Some(plugins));
        let outcome = run_loaded_scenario(&loaded, options);
        if !matches!(outcome, ScenarioOutcome::Passed { .. }) {
            return Err(format!("{}: {outcome:?}", loaded.id));
        }
    }
    Ok(count)
}
