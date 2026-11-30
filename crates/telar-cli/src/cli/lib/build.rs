use super::config_imports::parse_imports;
use super::configuration::{ConfigFailure, require_named_export};
use super::installation::{plugin_factory, verify_source};
use super::refusal::{cli_refusal, render_refusal};
use super::sdk::{add_sdk_types, is_sdk_specifier};
use super::typescript::{TS_CONFIG, check_types};
use super::{Streams, grant_for_path, req_flag_val};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::path::Path;
use telar_core::case::Refusal;
use telar_core::protocol::{Namespace, canonicalize_json, parse_exact_json, validate_json_schema};
use telar_powers::process::ExitCode;

const SCHEMA: &str = include_str!("../../../../../docs/design/telar.bundle.v1.schema.json");
const USAGE: &str = "usage: telar build <module.mjs> <types.d.mts> [--out <dir>]";
const SDK: &str = "telar/spec, telar/std and telar/scenario";
const SDK_PACKAGE: &str = "@aitoroses/telar";
const SDK_MANIFEST: &str = "node_modules/telar/package.json";

pub(super) struct BuildArgs {
    module: String,
    types: String,
    out: String,
}

pub(super) fn parse_build_args(args: &[String]) -> Result<BuildArgs, String> {
    let mut paths = Vec::new();
    let mut out = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--out" && out.is_none() {
            out = Some(req_flag_val(&mut iter, "--out")?.to_owned());
        } else if arg.starts_with('-') {
            return Err(String::from(USAGE));
        } else {
            paths.push(arg.clone());
        }
    }
    let [module, types] = <[String; 2]>::try_from(paths).map_err(|_paths| String::from(USAGE))?;
    Ok(BuildArgs {
        module,
        types,
        out: out.unwrap_or_else(|| String::from(".")),
    })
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
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

fn build(args: &BuildArgs) -> Result<String, Refusal> {
    installed_sdk()?;
    let module = read_input(&args.module)?;
    let types = read_input(&args.types)?;
    only_sdk_imports(&args.module, &module)?;
    only_sdk_imports(&args.types, &types)?;
    let name = declared_name(&args.module, &module)?;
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

fn installed_sdk() -> Result<(), Refusal> {
    let version = env!("CARGO_PKG_VERSION");
    let refused = |message: String| {
        cli_refusal(
            "BUILD_SDK",
            message,
            format!("pnpm add -D telar@npm:{SDK_PACKAGE}@{version}"),
        )
    };
    let text = grant_for_path(SDK_MANIFEST)
        .and_then(|(files, relative)| {
            files
                .read_to_string(&relative)
                .map_err(|err| err.to_string())
        })
        .map_err(|err| refused(format!("{SDK_MANIFEST}: {err}")))?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|err| refused(format!("{SDK_MANIFEST}: {err}")))?;
    let field = |key: &str| manifest.get(key).and_then(Value::as_str).unwrap_or("");
    let (name, found) = (field("name"), field("version"));
    if name == SDK_PACKAGE && found == version {
        return Ok(());
    }
    Err(refused(format!(
        "node_modules/telar is {name}@{found}, but telar {version} builds with {SDK_PACKAGE}@{version}"
    )))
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

fn only_sdk_imports(path: &str, text: &str) -> Result<(), Refusal> {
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
    let imports = parse_imports(path, text)
        .map_err(|message| refused(message.replace("CONFIG_IMPORT: ", "")))?;
    if let Some(item) = imports.iter().find(|item| !is_sdk_specifier(&item.source)) {
        return Err(refused(format!(
            "{path} imports {:?}, which is not the telar SDK",
            item.source
        )));
    }
    Ok(())
}

fn declared_name(path: &str, text: &str) -> Result<Namespace, Refusal> {
    let refused = |message: String| {
        cli_refusal(
            "BUILD_MODULE",
            message,
            "Make the module an ES module whose declare and call come from defineInstallation in telar/spec.",
        )
    };
    let module = verify_source(path, text.as_bytes()).map_err(refused)?;
    let (namespace, _) = plugin_factory(path, module).map_err(refused)?;
    require_named_export(path, text, namespace.as_str()).map_err(|failure| match failure {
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
    let mut files = vec![(format!("/team/{name}"), types.to_owned())];
    let mut mappings = Vec::new();
    add_sdk_types(&mut files, &mut mappings);
    let paths: Map<String, Value> = mappings
        .into_iter()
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
