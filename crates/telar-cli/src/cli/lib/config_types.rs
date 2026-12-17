use super::config_modules::CollectedModule;
use super::release::{CachePolicy, GitHubRelease, telar_cache};
use super::sdk::{
    PathMapping, TYPES_DIR, materialize_sdk_types, sdk_fingerprint, sdk_type_paths, with_sdk_types,
};
use super::typescript::{TS_CONFIG, TSRS_VERSION, check_types};
use super::{grant_for_path, normalize_lexical};
use core::str;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use telar_core::protocol::sha256_hex;
use telar_powers::files::{FilesError, FilesPower};

pub(super) fn write_editor_types<'a>(
    files: &FilesPower,
    sources: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<PathMapping>, String> {
    let mut path_mappings = materialize_sdk_types(files)?;
    for source in sources {
        let Some(release) = GitHubRelease::parse(source)? else {
            continue;
        };
        let (types, _) = release.declarations()?;
        let target = format!("{TYPES_DIR}/{}.d.mts", sha256_hex(source));
        files
            .write_string(&target, &types)
            .map_err(|err| err.to_string())?;
        path_mappings.push(PathMapping {
            specifier: source.to_owned(),
            target: format!("./{target}"),
        });
    }
    Ok(path_mappings)
}

pub(super) fn check_config_types(
    dir: &Path,
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
    cache_policy: CachePolicy,
) -> Result<(), String> {
    let mut files = Vec::new();
    let mut path_mappings: Vec<_> = sdk_type_paths().collect();
    for (source, module) in collected {
        if let Some(release) = GitHubRelease::parse(source)? {
            let (types, _) = release.declarations_with(cache_policy)?;
            let decl_path = format!("/team/.telar-types/{}.d.mts", sha256_hex(source));
            files.push((decl_path.clone(), types));
            path_mappings.push(PathMapping {
                specifier: source.clone(),
                target: decl_path,
            });
        } else {
            add_local_types(dir, &mut files, source, &module.text)?;
        }
    }
    let ts_config = add_types_paths(&path_mappings)?;
    let passed = telar_cache(&["types-passed", &types_key(text, &files, &ts_config)]).ok();
    if let Some((cache, marker)) = &passed
        && cache.probe_exists(marker).unwrap_or(false)
    {
        return Ok(());
    }
    let config = (String::from("/team/telar.config.ts"), text.to_owned());
    check_types(with_sdk_types(config).chain(files), ts_config)?;
    if cache_policy == CachePolicy::ReadWrite
        && let Some((cache, marker)) = &passed
    {
        drop(
            cache
                .ensure_root()
                .and_then(|()| cache.write_new_string(marker, "")),
        );
    }
    Ok(())
}

fn types_key(text: &str, files: &[(String, String)], ts_config: &str) -> String {
    let mut inputs = format!("{}\0{TSRS_VERSION}\0{text}", sdk_fingerprint());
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

pub(super) fn add_types_paths(mappings: &[PathMapping]) -> Result<String, String> {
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
    if let Some((stem, extension @ ("mjs" | "js"))) = source.rsplit_once('.') {
        let extension = if extension == "mjs" { "d.mts" } else { "d.ts" };
        let declarations = format!("{stem}.{extension}");
        let absolute = dir.join(&declarations);
        let (power, relative) =
            grant_for_path(absolute.to_str().ok_or("non-UTF-8 declarations path")?)?;
        match power.read_to_string(&relative) {
            Ok(text) => {
                files.push((virtual_path(&declarations), text));
                return Ok(());
            }
            Err(FilesError::NotFound { .. }) => {}
            Err(err) => return Err(err.to_string()),
        }
    }
    files.push((virtual_path(source), module_text.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use telar_scratch::scratch;

    #[test]
    fn type_check_key_tracks_each_project_input() {
        let key = |config: &str, path: &str, declaration: &str, options: &str| {
            types_key(
                config,
                &[(path.to_owned(), declaration.to_owned())],
                options,
            )
        };
        let base = key("team", "a.d.mts", "string", "strict");
        assert_ne!(base, key("other", "a.d.mts", "string", "strict"));
        assert_ne!(base, key("team", "b.d.mts", "string", "strict"));
        assert_ne!(base, key("team", "a.d.mts", "number", "strict"));
        assert_ne!(base, key("team", "a.d.mts", "string", "loose"));
    }

    #[test]
    fn local_declarations_omit_js_body_from_typecheck_inputs() {
        let dir = scratch("config-types-dmts").unwrap();
        let dts = "export declare const guild: { config(o: { name: string }): unknown };\n";
        fs::write(dir.join("installation.d.mts"), dts).unwrap();

        let mut first = Vec::new();
        add_local_types(
            &dir,
            &mut first,
            "./installation.mjs",
            "export const a = 1;",
        )
        .unwrap();
        let mut second = Vec::new();
        add_local_types(
            &dir,
            &mut second,
            "./installation.mjs",
            "export const b = 2;",
        )
        .unwrap();

        assert_eq!(
            first,
            vec![(String::from("/team/installation.d.mts"), dts.to_owned())]
        );
        assert_eq!(first, second);

        let mut fallback = Vec::new();
        add_local_types(&dir, &mut fallback, "./plain.mjs", "export const x = 1;").unwrap();
        assert_eq!(
            fallback,
            vec![(
                String::from("/team/plain.mjs"),
                String::from("export const x = 1;")
            )]
        );
    }
}
