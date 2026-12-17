use super::config_imports::{ImportRef, ValueExports, imported_module, parse_module};
use super::installation::{
    CONFIG, LoadedImport, candidate_lock, prepare_module, read_module_in_with, verify_source,
};
use super::release::{CachePolicy, telar_cache};
use super::sdk::{is_sdk_module_key, is_sdk_specifier, sdk_js_modules_with};
use super::typescript::strip_types;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use telar_core::protocol::{parse_exact_json, sha256_bytes_hex, sha256_hex};
use telar_js::{EvaluatedConfig, Limits, ModuleSource, VerifiedModule, eval_config_module};
use telar_powers::process::CallDeadline;

#[derive(Serialize, Deserialize)]
struct CachedConfigEval {
    value_json: String,
    loaded_imports: Vec<String>,
}

pub(super) fn config_eval_key(
    config_text: &str,
    runtime_hashes: &BTreeMap<String, String>,
) -> String {
    let mut inputs = format!("{}\0{config_text}", env!("CARGO_PKG_VERSION"));
    for (source, hash) in runtime_hashes {
        inputs.extend(["\0", source.as_str(), "\0", hash.as_str()]);
    }
    sha256_hex(&inputs)
}

pub(super) fn read_cached_config_eval(key: &str) -> Option<EvaluatedConfig> {
    let (cache, entry) = telar_cache(&["config-eval", key]).ok()?;
    let raw = cache.read_to_string(&entry).ok()?;
    let cached: CachedConfigEval = serde_json::from_str(&raw).ok()?;
    let value = parse_exact_json(&cached.value_json).ok()?;
    Some(EvaluatedConfig {
        value,
        loaded_imports: cached.loaded_imports,
    })
}

pub(super) fn write_cached_config_eval(
    key: &str,
    evaluated: &EvaluatedConfig,
    policy: CachePolicy,
) {
    if policy != CachePolicy::ReadWrite {
        return;
    }
    let Ok((cache, entry)) = telar_cache(&["config-eval", key]) else {
        return;
    };
    let payload = CachedConfigEval {
        value_json: evaluated.value.to_json_string(),
        loaded_imports: evaluated.loaded_imports.clone(),
    };
    if let Ok(encoded) = serde_json::to_string(&payload) {
        drop(
            cache
                .ensure_root()
                .and_then(|()| cache.write_new_string(&entry, &encoded)),
        );
    }
}

pub(super) struct CollectedModule {
    exports: ValueExports,
    pub(super) text: String,
    pub(super) runtime: bool,
}

pub(super) struct EvaluatedCheck {
    pub(super) config: Value,
    pub(super) loaded_imports: Vec<String>,
}

pub(super) fn local_import_hashes(
    collected: &BTreeMap<String, CollectedModule>,
) -> BTreeMap<String, String> {
    collected
        .iter()
        .filter(|(source, _)| source.starts_with("./") || source.starts_with("../"))
        .map(|(source, module)| (source.clone(), sha256_bytes_hex(module.text.as_bytes())))
        .collect()
}

pub(super) fn pinned_imports(
    collected: &BTreeMap<String, CollectedModule>,
    sources: &[String],
) -> Vec<LoadedImport> {
    sources
        .iter()
        .filter_map(|source| {
            let module = collected.get(source)?;
            module.exports.contains("declare").then(|| LoadedImport {
                source: source.clone(),
                bytes: module.text.as_bytes().to_vec(),
            })
        })
        .collect()
}

pub(super) fn lock_for(pinned: &[LoadedImport]) -> Result<String, String> {
    candidate_lock(
        pinned
            .iter()
            .map(|item| (item.source.as_str(), item.bytes.as_slice())),
    )
}

pub(super) fn collect_modules(
    dir: &Path,
    config: &str,
) -> Result<BTreeMap<String, CollectedModule>, String> {
    collect_modules_with(dir, config, CachePolicy::ReadWrite)
}

pub(super) fn collect_modules_with(
    dir: &Path,
    config: &str,
    cache: CachePolicy,
) -> Result<BTreeMap<String, CollectedModule>, String> {
    let mut modules: BTreeMap<String, CollectedModule> = BTreeMap::new();
    let mut visited = BTreeSet::from([String::from(CONFIG)]);
    let mut queue = VecDeque::from(parse_module(CONFIG, config)?.imports);
    while let Some(item) = queue.pop_front() {
        if is_sdk_specifier(&item.source) {
            continue;
        }
        if let Some(existing) = modules.get_mut(&item.source) {
            existing.runtime |= item.runtime;
            continue;
        }
        if !visited.insert(item.source.clone()) {
            continue;
        }
        let bytes = read_module_in_with(dir, &item.source, cache)?;
        let text = String::from_utf8(bytes).map_err(|err| format!("{}: {err}", item.source))?;
        let info = imported_module(&item.source, &text)?;
        for child in info.imports {
            queue.push_back(ImportRef {
                source: child.source,
                runtime: item.runtime && child.runtime,
            });
        }
        modules.insert(
            item.source,
            CollectedModule {
                exports: info.exports,
                text,
                runtime: item.runtime,
            },
        );
    }
    Ok(modules)
}

pub(super) fn evaluate_for_check(
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
    cache: CachePolicy,
) -> Result<EvaluatedCheck, String> {
    let runtime_hashes: BTreeMap<String, String> = collected
        .iter()
        .filter(|(_, module)| module.runtime)
        .map(|(source, module)| (source.clone(), sha256_bytes_hex(module.text.as_bytes())))
        .collect();
    let eval_key = config_eval_key(text, &runtime_hashes);
    let evaluated = if let Some(cached) = read_cached_config_eval(&eval_key) {
        cached
    } else {
        eval_uncached_check(text, collected, &eval_key, cache)?
    };
    let config = evaluated.value.to_value();
    let loaded_imports = evaluated
        .loaded_imports
        .into_iter()
        .filter(|source| !is_sdk_module_key(source))
        .collect();
    Ok(EvaluatedCheck {
        config,
        loaded_imports,
    })
}

fn eval_uncached_check(
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
    eval_key: &str,
    cache: CachePolicy,
) -> Result<EvaluatedConfig, String> {
    let compiled = strip_types(CONFIG, text)?;
    let mut needs_sdk = compiled.contains("telar/");
    let mut sources = vec![ModuleSource {
        path: CONFIG.to_owned(),
        source: compiled,
    }];
    for (source, module) in collected {
        if !module.runtime {
            continue;
        }
        let verified = verify_source(source, module.text.as_bytes())?;
        let prepared = prepare_module(source, verified)?;
        let prepared_source = prepared.source().to_owned();
        if prepared_source.contains("telar/") {
            needs_sdk = true;
        }
        sources.push(ModuleSource {
            path: source.clone(),
            source: prepared_source,
        });
    }
    if needs_sdk {
        sources.extend_from_slice(sdk_js_modules_with(cache)?);
    }
    let deadline = CallDeadline::default_call();
    let evaluated = eval_config_module(CONFIG, &sources, Limits::standard(), move || {
        deadline.is_expired()
    })
    .map_err(|err| format!("CONFIG_EVALUATION: {err}"))?;
    write_cached_config_eval(eval_key, &evaluated, cache);
    Ok(evaluated)
}

pub(super) struct SelectedInstallation<'a> {
    pub source: String,
    pub module: VerifiedModule,
    pub exports: &'a ValueExports,
}

pub(super) fn select_installation<'a>(
    loaded_imports: &[String],
    collected: &'a BTreeMap<String, CollectedModule>,
) -> Result<SelectedInstallation<'a>, String> {
    let mut found = Vec::new();
    for source in loaded_imports {
        let Some(module) = collected.get(source) else {
            continue;
        };
        if module.exports.contains("declare") {
            let prepared = prepare_module(source, verify_source(source, module.text.as_bytes())?)?;
            found.push(SelectedInstallation {
                source: source.clone(),
                module: prepared,
                exports: &module.exports,
            });
        }
    }
    let mut iter = found.into_iter();
    let Some(first) = iter.next() else {
        return Err(String::from(
            "import the installation and use its config function in the default export",
        ));
    };
    if iter.next().is_some() {
        return Err(String::from(
            "configuration imports more than one installation",
        ));
    }
    Ok(first)
}
