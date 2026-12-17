use super::release::{CachePolicy, telar_cache};
use super::typescript::strip_types;
use core::iter;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use telar_core::protocol::sha256_hex;
use telar_js::ModuleSource;
use telar_powers::files::FilesPower;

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
        "contract.ts",
        include_str!("../../../../../packages/telar/src/contract.ts"),
    ),
    (
        "conversation.ts",
        include_str!("../../../../../packages/telar/src/conversation.ts"),
    ),
    (
        "conversation-stream.ts",
        include_str!("../../../../../packages/telar/src/conversation-stream.ts"),
    ),
    (
        "conversation-stream-number.ts",
        include_str!("../../../../../packages/telar/src/conversation-stream-number.ts"),
    ),
    (
        "conversation-stream-support.ts",
        include_str!("../../../../../packages/telar/src/conversation-stream-support.ts"),
    ),
    (
        "evaluator.ts",
        include_str!("../../../../../packages/telar/src/evaluator.ts"),
    ),
    (
        "evidence.ts",
        include_str!("../../../../../packages/telar/src/evidence.ts"),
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
        "iso.ts",
        include_str!("../../../../../packages/telar/src/iso.ts"),
    ),
    (
        "observer.ts",
        include_str!("../../../../../packages/telar/src/observer.ts"),
    ),
    (
        "pieces.ts",
        include_str!("../../../../../packages/telar/src/pieces.ts"),
    ),
    (
        "powers.ts",
        include_str!("../../../../../packages/telar/src/powers.ts"),
    ),
    (
        "query.ts",
        include_str!("../../../../../packages/telar/src/query.ts"),
    ),
    (
        "read.ts",
        include_str!("../../../../../packages/telar/src/read.ts"),
    ),
    (
        "view.ts",
        include_str!("../../../../../packages/telar/src/view.ts"),
    ),
    (
        "protocol.ts",
        include_str!("../../../../../packages/telar/src/protocol.ts"),
    ),
    (
        "runner.ts",
        include_str!("../../../../../packages/telar/src/runner.ts"),
    ),
    (
        "runtime.ts",
        include_str!("../../../../../packages/telar/src/runtime.ts"),
    ),
    (
        "runtime-history.ts",
        include_str!("../../../../../packages/telar/src/runtime-history.ts"),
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
        "scenario/cases-hash.ts",
        include_str!("../../../../../packages/telar/src/scenario/cases-hash.ts"),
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
        "show.ts",
        include_str!("../../../../../packages/telar/src/show.ts"),
    ),
    (
        "source.ts",
        include_str!("../../../../../packages/telar/src/source.ts"),
    ),
    (
        "spec.ts",
        include_str!("../../../../../packages/telar/src/spec.ts"),
    ),
    (
        "standard-schema.ts",
        include_str!("../../../../../packages/telar/src/standard-schema.ts"),
    ),
    (
        "std.ts",
        include_str!("../../../../../packages/telar/src/std.ts"),
    ),
    (
        "storage.ts",
        include_str!("../../../../../packages/telar/src/storage.ts"),
    ),
    (
        "surface.ts",
        include_str!("../../../../../packages/telar/src/surface.ts"),
    ),
    (
        "std/accuracy.ts",
        include_str!("../../../../../packages/telar/src/std/accuracy.ts"),
    ),
    (
        "std/actions.ts",
        include_str!("../../../../../packages/telar/src/std/actions.ts"),
    ),
    (
        "std/ack.ts",
        include_str!("../../../../../packages/telar/src/std/ack.ts"),
    ),
    (
        "std/acp-runtime.ts",
        include_str!("../../../../../packages/telar/src/std/acp-runtime.ts"),
    ),
    (
        "std/claude-transcript.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript.ts"),
    ),
    (
        "std/claude-transcript-delta.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript-delta.ts"),
    ),
    (
        "std/claude-transcript-reduce.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript-reduce.ts"),
    ),
    (
        "std/claude-transcript-fields.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript-fields.ts"),
    ),
    (
        "std/claude-transcript-scan.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript-scan.ts"),
    ),
    (
        "std/claude-transcript-stage.ts",
        include_str!("../../../../../packages/telar/src/std/claude-transcript-stage.ts"),
    ),
    (
        "std/brief.ts",
        include_str!("../../../../../packages/telar/src/std/brief.ts"),
    ),
    (
        "std/claude-code.ts",
        include_str!("../../../../../packages/telar/src/std/claude-code.ts"),
    ),
    (
        "std/compare.ts",
        include_str!("../../../../../packages/telar/src/std/compare.ts"),
    ),
    (
        "std/git-workspace.ts",
        include_str!("../../../../../packages/telar/src/std/git-workspace.ts"),
    ),
    (
        "std/github-api.ts",
        include_str!("../../../../../packages/telar/src/std/github-api.ts"),
    ),
    (
        "std/github-restart-runs.ts",
        include_str!("../../../../../packages/telar/src/std/github-restart-runs.ts"),
    ),
    (
        "std/github-runs.ts",
        include_str!("../../../../../packages/telar/src/std/github-runs.ts"),
    ),
    (
        "std/work-views.ts",
        include_str!("../../../../../packages/telar/src/std/work-views.ts"),
    ),
    (
        "std/host-cost.ts",
        include_str!("../../../../../packages/telar/src/std/host-cost.ts"),
    ),
    (
        "std/iso-utc.ts",
        include_str!("../../../../../packages/telar/src/std/iso-utc.ts"),
    ),
    (
        "std/judgment.ts",
        include_str!("../../../../../packages/telar/src/std/judgment.ts"),
    ),
    (
        "std/observe-command.ts",
        include_str!("../../../../../packages/telar/src/std/observe-command.ts"),
    ),
    (
        "std/observe-github-checks.ts",
        include_str!("../../../../../packages/telar/src/std/observe-github-checks.ts"),
    ),
    (
        "std/observe-github-pull.ts",
        include_str!("../../../../../packages/telar/src/std/observe-github-pull.ts"),
    ),
    (
        "std/observe-github-unstarted.ts",
        include_str!("../../../../../packages/telar/src/std/observe-github-unstarted.ts"),
    ),
    (
        "std/observe-http-status.ts",
        include_str!("../../../../../packages/telar/src/std/observe-http-status.ts"),
    ),
    (
        "std/observe-instance-case.ts",
        include_str!("../../../../../packages/telar/src/std/observe-instance-case.ts"),
    ),
    (
        "std/machine.ts",
        include_str!("../../../../../packages/telar/src/std/machine.ts"),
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
        "std/schedule.ts",
        include_str!("../../../../../packages/telar/src/std/schedule.ts"),
    ),
    (
        "std/terminal-surface.ts",
        include_str!("../../../../../packages/telar/src/std/terminal-surface.ts"),
    ),
    (
        "std/waived-findings.ts",
        include_str!("../../../../../packages/telar/src/std/waived-findings.ts"),
    ),
    (
        "types.ts",
        include_str!("../../../../../packages/telar/src/types.ts"),
    ),
    (
        "upcaster.ts",
        include_str!("../../../../../packages/telar/src/upcaster.ts"),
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

#[derive(Serialize, Deserialize)]
struct CachedModule {
    path: String,
    source: String,
}

pub(super) fn sdk_js_modules() -> Result<&'static [ModuleSource], String> {
    sdk_js_modules_with(CachePolicy::ReadOnly)
}

pub(super) fn sdk_js_modules_with(policy: CachePolicy) -> Result<&'static [ModuleSource], String> {
    COMPILED_SDK
        .get_or_init(|| load_or_build_sdk_js_modules(policy))
        .as_deref()
        .map_err(Clone::clone)
}

pub(super) fn sdk_fingerprint() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(sdk_cache_key)
}

fn sdk_cache_key() -> String {
    let mut inputs = String::from(env!("CARGO_PKG_VERSION"));
    for (specifier, entry) in SDK_ENTRYPOINTS {
        inputs.extend(["\0", *specifier, "\0", *entry]);
    }
    for (rel, source) in SDK_FILES {
        inputs.extend(["\0", *rel, "\0", *source]);
    }
    sha256_hex(&inputs)
}

fn load_or_build_sdk_js_modules(policy: CachePolicy) -> Result<Vec<ModuleSource>, String> {
    let key = sdk_fingerprint();
    if let Ok((cache, entry)) = telar_cache(&["sdk-js", key])
        && let Ok(raw) = cache.read_to_string(&entry)
        && let Ok(cached) = serde_json::from_str::<Vec<CachedModule>>(&raw)
    {
        return Ok(cached
            .into_iter()
            .map(|item| ModuleSource {
                path: item.path,
                source: item.source,
            })
            .collect());
    }
    let built = build_sdk_js_modules()?;
    if policy == CachePolicy::ReadWrite
        && let Ok((cache, entry)) = telar_cache(&["sdk-js", key])
    {
        let payload: Vec<CachedModule> = built
            .iter()
            .map(|item| CachedModule {
                path: item.path.clone(),
                source: item.source.clone(),
            })
            .collect();
        if let Ok(encoded) = serde_json::to_string(&payload) {
            drop(
                cache
                    .ensure_root()
                    .and_then(|()| cache.write_new_string(&entry, &encoded)),
            );
        }
    }
    Ok(built)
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

pub(super) fn with_sdk_types(entry: (String, String)) -> impl Iterator<Item = (String, String)> {
    let sdk = SDK_FILES
        .iter()
        .map(|(rel, source)| (format!("/telar-sdk/{rel}"), (*source).to_owned()));
    iter::once(entry).chain(sdk)
}

pub(super) fn sdk_type_paths() -> impl Iterator<Item = PathMapping> {
    SDK_ENTRYPOINTS
        .iter()
        .map(|(specifier, entry)| PathMapping {
            specifier: (*specifier).to_owned(),
            target: format!("/telar-sdk/{entry}"),
        })
}

pub(super) const TYPES_DIR: &str = ".telar/types";

pub(super) fn materialize_sdk_types(files: &FilesPower) -> Result<Vec<PathMapping>, String> {
    for (rel, source) in SDK_FILES {
        files
            .write_string(&format!("{TYPES_DIR}/telar/{rel}"), source)
            .map_err(|err| err.to_string())?;
    }
    Ok(SDK_ENTRYPOINTS
        .iter()
        .map(|(specifier, entry)| PathMapping {
            specifier: (*specifier).to_owned(),
            target: format!("./{TYPES_DIR}/telar/{entry}"),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::SDK_FILES;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    #[test]
    fn embedded_scenario_hash_matches_utf8_with_a_bounded_native_call() {
        use telar_core::protocol::sha256_bytes_hex;

        let source = r#"
          import { casesHashOf } from "telar/scenario";
          const native = globalThis.__telar_sha256_utf8;
          if (typeof native !== "function") throw Error("missing SHA-256");
          const text = "é漢🙂\u0000";
          if (native(text) !== "TEXT_HASH") throw Error("UTF-8 drift");
          if (native("\ud800") != null) throw Error("lone surrogate accepted");
          if (native("é".repeat(524289)) != null) throw Error("over byte limit");
          if (native("é".repeat(524288)) == null) throw Error("at byte limit");
          const spec = { roster: {}, z: [false, null], rules: {}, a: text };
          if (casesHashOf(spec) !== "CASES_HASH") throw Error("cases hash drift");
          export const declare = {};
          export function call(frame) { return frame; }
        "#
        .replace("TEXT_HASH", &sha256_bytes_hex("é漢🙂\0".as_bytes()))
        .replace(
            "CASES_HASH",
            &sha256_bytes_hex(r#"{"a":"é漢🙂\u0000","z":[false,null]}"#.as_bytes()),
        );
        load_sdk_probe(&source);
    }

    #[test]
    fn embedded_digest_matches_the_sdk_across_chunk_boundaries() {
        let source = r#"
          import { newDigest, updateDigestUnit, digestRange } from "telar/std/claude-transcript-stage.js";
          const native = globalThis.__telar_digest_utf16;
          if (typeof native !== "function") throw Error("missing block digest");
          const block = "a".repeat(16384);
          for (const text of [block + "x", "é".repeat(16385), "🙂".repeat(8193), "\ud800", "\udc00"]) {
            if (native(text, 0, [0, 0, 0, 0]) != null) throw Error("missing scalar fallback");
          }
          for (const part of ["é".repeat(16384), "漢".repeat(16384), "🙂".repeat(8192)]) {
            if (!Array.isArray(native(part, 0, [0, 0, 0, 0]))) throw Error("unicode block declined");
          }
          const fast = newDigest(), slow = newDigest();
          const ascii = Array.from({length: 128}, (_, i) => String.fromCharCode(i)).join("");
          for (const part of ["x", ascii.slice(1), ascii, block, block + ascii,
                              "é".repeat(16384), "漢".repeat(16384), "🙂".repeat(8192), "xé漢🙂".repeat(1024),
                              block.slice(1) + "🙂" + block, "\ud800" + block, block + "\udc00"]) {
            const text = "!" + part + "?";
            digestRange(fast, text, 1, text.length - 1);
            for (let i = 0; i < part.length; i++) updateDigestUnit(slow, part.charCodeAt(i));
            if (JSON.stringify(fast) !== JSON.stringify(slow)) throw Error("digest drift");
          }
          if (!Array.isArray(native(ascii, 0, [0, 0, 0, 0]))) throw Error("block declined");
          export const declare = {};
          export function call(frame) { return frame; }
        "#;
        load_sdk_probe(source);
    }

    fn load_sdk_probe(source: &str) {
        use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
        use telar_js::{JsPlugin, Limits, VerifiedModule};

        let hash = Sha256Hex::new(sha256_bytes_hex(source.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(source.as_bytes(), &hash).unwrap();
        JsPlugin::load_with_modules(
            &module,
            super::sdk_js_modules().unwrap(),
            Limits::standard(),
            || false,
        )
        .unwrap();
    }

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
