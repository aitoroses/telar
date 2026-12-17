use super::config_imports::{ValueExports, parse_module};
use super::configuration::{ConfigFailure, require_named_export};
use super::installation::{open_installation, verify_source};
use super::refusal::cli_refusal;
use super::sdk::{is_sdk_specifier, sdk_type_paths, with_sdk_types};
use super::typescript::{TS_CONFIG, check_types};
use super::{Streams, grant_for_path};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::path::Path;
use telar_core::case::Refusal;
use telar_core::protocol::{Namespace, canonicalize_json, parse_exact_json, validate_json_schema};
use telar_powers::process::ExitCode;

const SCHEMA: &str = include_str!("../../../../../docs/design/telar.bundle.v1.schema.json");
const SDK: &str = "telar/spec, telar/std and telar/scenario";
const SDK_PACKAGE: &str = "@aitoroses/telar";
const SDK_STAMP: &str = "// telar-sdk ";

#[derive(clap::Args)]
pub(super) struct BuildArgs {
    #[arg(value_name = "MODULE.MJS", help = "The installation module")]
    module: String,
    #[arg(
        value_name = "TYPES.D.MTS",
        help = "The installation's type declarations"
    )]
    types: String,
    #[arg(
        long,
        value_name = "DIR",
        default_value = ".",
        help = "Directory to write <name>.telar.json in"
    )]
    out: String,
}

pub(super) fn cmd_build(
    args: &BuildArgs,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match build(args) {
        Ok(path) => {
            writeln!(streams.out, "BUILT {path}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => streams.refused(&refusal),
    }
}

fn build(args: &BuildArgs) -> Result<String, Refusal> {
    let module = read_input(&args.module)?;
    sdk_stamp(&args.module, &module)?;
    let types = read_input(&args.types)?;
    let exports = only_sdk_imports(&args.module, &module)?;
    only_sdk_imports(&args.types, &types)?;
    let name = declared_name(&args.module, &module, &exports)?;
    check_declarations(&args.types, &types)?;
    let bundle = canonical_bundle(&name, &module, &types).map_err(write_refusal)?;
    let target = Path::new(&args.out).join(format!("{name}.telar.json"));
    let target = target
        .to_str()
        .ok_or_else(|| write_refusal(String::from("the output path is not UTF-8")))?;
    let (files, relative) = grant_for_path(target).map_err(write_refusal)?;
    files
        .ensure_root()
        .and_then(|()| files.replace_string(&relative, &bundle))
        .map_err(|err| write_refusal(format!("{target}: {err}")))?;
    Ok(target.to_owned())
}

fn sdk_stamp(path: &str, module: &str) -> Result<(), Refusal> {
    let version = env!("CARGO_PKG_VERSION");
    let expected = format!("{SDK_PACKAGE}@{version}");
    let found = module
        .lines()
        .next()
        .and_then(|line| line.strip_prefix(SDK_STAMP));
    if found == Some(expected.as_str()) {
        return Ok(());
    }
    let message = found.map_or_else(
        || format!("{path} has no telar-sdk stamp, so telar-module did not make it"),
        |found| format!("{path} was made with {found}, but telar {version} builds with {expected}"),
    );
    Err(cli_refusal(
        "BUILD_SDK",
        message,
        format!("pnpm add -D telar@npm:{expected}, then rebuild the module with telar-module"),
    ))
}

fn read_input(path: &str) -> Result<String, Refusal> {
    grant_for_path(path)
        .and_then(|(files, relative)| {
            files
                .read_to_string(&relative)
                .map_err(|err| err.to_string())
        })
        .map_err(|err| {
            cli_refusal(
                "BUILD_INPUT",
                format!("{path}: {err}"),
                "Pass the installation module and its type declarations: telar build <module.mjs> <types.d.mts>",
            )
        })
}

fn only_sdk_imports(path: &str, text: &str) -> Result<ValueExports, Refusal> {
    let refused = |message: String| {
        cli_refusal(
            "BUILD_IMPORT",
            message,
            format!(
                "Import only {SDK}, and bundle everything else into the module with telar-module from {SDK_PACKAGE}, installed as telar: pnpm add -D telar@npm:{SDK_PACKAGE}@{}",
                env!("CARGO_PKG_VERSION")
            ),
        )
    };
    let info = parse_module(path, text)
        .map_err(|message| refused(message.replace("CONFIG_IMPORT: ", "")))?;
    if let Some(item) = info
        .imports
        .iter()
        .find(|item| !is_sdk_specifier(&item.source))
    {
        return Err(refused(format!(
            "{path} imports {:?}, which is not the telar SDK",
            item.source
        )));
    }
    Ok(info.exports)
}

fn declared_name(path: &str, text: &str, exports: &ValueExports) -> Result<Namespace, Refusal> {
    let refused = |message: String| {
        cli_refusal(
            "BUILD_MODULE",
            message,
            "Make the module an ES module whose declare and call come from defineInstallation in telar/spec.",
        )
    };
    let module = verify_source(path, text.as_bytes()).map_err(refused)?;
    let (namespace, _) = open_installation(path, &module).map_err(refused)?;
    require_named_export(path, exports, namespace.as_str()).map_err(|failure| match failure {
        ConfigFailure::Refused(refusal) => refusal,
        ConfigFailure::Failed(message) => refused(message),
    })?;
    Ok(namespace)
}

fn check_declarations(path: &str, types: &str) -> Result<(), Refusal> {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("types.d.mts");
    let files = with_sdk_types((format!("/team/{name}"), types.to_owned()));
    let paths: Map<String, Value> = sdk_type_paths()
        .map(|mapping| (mapping.specifier, json!([mapping.target])))
        .collect();
    let checked = types_config(name, paths).and_then(|config| check_types(files, config));
    checked.map_err(|message| {
        cli_refusal(
            "BUILD_TYPES",
            message.replace("CONFIG_TYPES: ", ""),
            format!("Fix the declarations so they type-check against {SDK}."),
        )
    })
}

fn types_config(file: &str, paths: Map<String, Value>) -> Result<String, String> {
    let mut config: Value = serde_json::from_str(TS_CONFIG).map_err(|err| err.to_string())?;
    let root = config
        .as_object_mut()
        .ok_or_else(|| String::from("the TypeScript configuration is not an object"))?;
    root.insert(String::from("files"), json!([file]));
    root.get_mut("compilerOptions")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| String::from("missing compiler options"))?
        .insert(String::from("paths"), Value::Object(paths));
    Ok(config.to_string())
}

fn canonical_bundle(name: &Namespace, module: &str, types: &str) -> Result<String, String> {
    let bundle = json!({
        "format": "telar.bundle/1",
        "name": name.as_str(),
        "telarVersion": env!("CARGO_PKG_VERSION"),
        "module": module,
        "types": types,
    });
    let text = canonicalize_json(&bundle).map_err(|err| err.to_string())?;
    let schema = parse_exact_json(SCHEMA).map_err(|err| err.to_string())?;
    let document = parse_exact_json(&text).map_err(|err| err.to_string())?;
    if let Some(error) = validate_json_schema(&schema, &[], &document).first() {
        return Err(format!("{}: {}", error.path, error.message));
    }
    Ok(text)
}

fn write_refusal(message: String) -> Refusal {
    cli_refusal(
        "BUILD_WRITE",
        message,
        "Pass an --out directory you can write to.",
    )
}
