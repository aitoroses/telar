use super::grant_for_path;
use super::typescript::strip_types;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use telar_core::protocol::sha256_hex;
use telar_js::ModuleSource;

const SDK_ENTRYPOINTS: &[(&str, &str)] = &[
    ("telar/spec", "spec.ts"),
    ("telar/std", "std.ts"),
    ("telar/scenario", "scenario.ts"),
];

const SDK_FILES: &[(&str, &str)] = &[
    (
        "compile.ts",
        include_str!("../../../../../packages/telar/src/compile.ts"),
    ),
    (
        "guide.ts",
        include_str!("../../../../../packages/telar/src/guide.ts"),
    ),
    (
        "install.ts",
        include_str!("../../../../../packages/telar/src/install.ts"),
    ),
    (
        "pieces.ts",
        include_str!("../../../../../packages/telar/src/pieces.ts"),
    ),
    (
        "query.ts",
        include_str!("../../../../../packages/telar/src/query.ts"),
    ),
    (
        "protocol.ts",
        include_str!("../../../../../packages/telar/src/protocol.ts"),
    ),
    (
        "scenario.ts",
        include_str!("../../../../../packages/telar/src/scenario.ts"),
    ),
    (
        "scenario/builder.ts",
        include_str!("../../../../../packages/telar/src/scenario/builder.ts"),
    ),
    (
        "scenario/templates.ts",
        include_str!("../../../../../packages/telar/src/scenario/templates.ts"),
    ),
    (
        "scenario/types.ts",
        include_str!("../../../../../packages/telar/src/scenario/types.ts"),
    ),
    (
        "scenario/validate.ts",
        include_str!("../../../../../packages/telar/src/scenario/validate.ts"),
    ),
    (
        "schema.ts",
        include_str!("../../../../../packages/telar/src/schema.ts"),
    ),
    (
        "send-hook.ts",
        include_str!("../../../../../packages/telar/src/send-hook.ts"),
    ),
    (
        "seating.ts",
        include_str!("../../../../../packages/telar/src/seating.ts"),
    ),
    (
        "spec.ts",
        include_str!("../../../../../packages/telar/src/spec.ts"),
    ),
    (
        "std.ts",
        include_str!("../../../../../packages/telar/src/std.ts"),
    ),
    (
        "std/accuracy.ts",
        include_str!("../../../../../packages/telar/src/std/accuracy.ts"),
    ),
    (
        "std/ack.ts",
        include_str!("../../../../../packages/telar/src/std/ack.ts"),
    ),
    (
        "std/brief.ts",
        include_str!("../../../../../packages/telar/src/std/brief.ts"),
    ),
    (
        "std/compare.ts",
        include_str!("../../../../../packages/telar/src/std/compare.ts"),
    ),
    (
        "std/judgment.ts",
        include_str!("../../../../../packages/telar/src/std/judgment.ts"),
    ),
    (
        "std/plan.ts",
        include_str!("../../../../../packages/telar/src/std/plan.ts"),
    ),
    (
        "std/reading.ts",
        include_str!("../../../../../packages/telar/src/std/reading.ts"),
    ),
    (
        "types.ts",
        include_str!("../../../../../packages/telar/src/types.ts"),
    ),
    (
        "values.ts",
        include_str!("../../../../../packages/telar/src/values.ts"),
    ),
];

type CompiledSdk = Result<Vec<ModuleSource>, String>;

static COMPILED_SDK: OnceLock<CompiledSdk> = OnceLock::new();

pub(super) fn is_sdk_specifier(spec: &str) -> bool {
    SDK_ENTRYPOINTS.iter().any(|(name, _)| *name == spec)
}

pub(super) fn is_sdk_module_key(key: &str) -> bool {
    is_sdk_specifier(key) || key.starts_with("telar/")
}

pub(super) fn sdk_js_modules() -> Result<&'static [ModuleSource], String> {
    COMPILED_SDK
        .get_or_init(build_sdk_js_modules)
        .as_deref()
        .map_err(Clone::clone)
}

fn build_sdk_js_modules() -> Result<Vec<ModuleSource>, String> {
    let mut modules = Vec::with_capacity(SDK_ENTRYPOINTS.len().saturating_add(SDK_FILES.len()));
    for (specifier, entry) in SDK_ENTRYPOINTS {
        let js_entry = entry.strip_suffix(".ts").unwrap_or(entry);
        modules.push(ModuleSource {
            path: (*specifier).to_owned(),
            source: format!("export * from \"./{js_entry}.js\";\n"),
        });
    }
    for (rel, ts_source) in SDK_FILES {
        let stem = rel.strip_suffix(".ts").unwrap_or(rel);
        let stripped = strip_types(rel, ts_source)?;
        modules.push(ModuleSource {
            path: format!("telar/{stem}.js"),
            source: stripped,
        });
    }
    Ok(modules)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PathMapping {
    pub specifier: String,
    pub target: String,
}

pub(super) fn add_sdk_types(
    files: &mut Vec<(String, String)>,
    path_mappings: &mut Vec<PathMapping>,
) {
    for (rel, source) in SDK_FILES {
        files.push((format!("/telar-sdk/{rel}"), (*source).to_owned()));
    }
    for (specifier, entry) in SDK_ENTRYPOINTS {
        path_mappings.push(PathMapping {
            specifier: (*specifier).to_owned(),
            target: format!("/telar-sdk/{entry}"),
        });
    }
}

pub(super) fn materialize_sdk_types() -> Result<Vec<PathMapping>, String> {
    let Some(cache_root) = resolve_cache_dir() else {
        return Ok(Vec::new());
    };
    let cache_str = cache_root
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 cache path"))?;
    let (files, root_rel) = grant_for_path(cache_str)?;
    let sdk_dir = Path::new(&root_rel)
        .join("telar")
        .join("sdk")
        .join(sdk_content_hash());
    for (rel, source) in SDK_FILES {
        let file_rel = sdk_dir
            .join(rel)
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 cache path"))?
            .to_owned();
        let _ = files
            .write_new_string(&file_rel, source)
            .map_err(|err| err.to_string())?;
    }
    let abs_dir = files.root().join(&sdk_dir);
    Ok(SDK_ENTRYPOINTS
        .iter()
        .map(|(specifier, entry)| PathMapping {
            specifier: (*specifier).to_owned(),
            target: abs_dir.join(entry).display().to_string(),
        })
        .collect())
}

fn resolve_cache_dir() -> Option<PathBuf> {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".cache"))
        })
}

fn sdk_content_hash() -> String {
    let mut combined = String::new();
    for (rel, source) in SDK_FILES {
        combined.push_str(rel);
        combined.push('\0');
        combined.push_str(source);
        combined.push('\0');
    }
    sha256_hex(&combined)
}

#[cfg(test)]
mod tests {
    use super::SDK_FILES;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn collect_ts_files(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read sdk source dir")
            .collect::<Result<Vec<_>, _>>()
            .expect("list sdk source dir");
        entries.sort_by_key(fs::DirEntry::path);
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                collect_ts_files(root, &path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("ts") {
                let rel = path
                    .strip_prefix(root)
                    .expect("relative sdk path")
                    .to_str()
                    .expect("utf-8 sdk path")
                    .replace('\\', "/");
                assert!(out.insert(rel), "duplicate path collected");
            }
        }
    }

    #[test]
    fn sdk_files_matches_packages_telar_src_tree() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("packages")
            .join("telar")
            .join("src");
        let mut on_disk = BTreeSet::new();
        collect_ts_files(&root, &root, &mut on_disk);

        let embedded: BTreeSet<String> =
            SDK_FILES.iter().map(|(rel, _)| (*rel).to_owned()).collect();
        assert_eq!(
            SDK_FILES.len(),
            embedded.len(),
            "SDK_FILES contains duplicate entries"
        );
        assert_eq!(
            embedded, on_disk,
            "SDK_FILES must match every .ts file under packages/telar/src"
        );
    }
}
