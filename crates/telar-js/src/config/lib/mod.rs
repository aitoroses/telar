use crate::plugin::{JsError, Limits};
use rquickjs::context::intrinsic;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::promise::PromiseState;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Error, Module, Runtime, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telar_core::protocol::{ExactJson, parse_exact_json};

type PureIntrinsics = (
    intrinsic::Eval,
    intrinsic::RegExpCompiler,
    intrinsic::RegExp,
    intrinsic::Json,
    intrinsic::Proxy,
    intrinsic::MapSet,
    intrinsic::TypedArrays,
    intrinsic::Promise,
    intrinsic::WeakRef,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSource {
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedConfig {
    pub value: ExactJson,
    pub loaded_imports: Vec<String>,
}

struct MemoryResolver {
    known: BTreeSet<String>,
}

impl Resolver for MemoryResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        resolve_module_path(base, name, &self.known).ok_or_else(|| Error::new_resolving(base, name))
    }
}

struct MemoryLoader {
    modules: BTreeMap<String, String>,
    loaded: Arc<Mutex<Vec<String>>>,
}

impl Loader for MemoryLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let Some(source) = self.modules.get(name) else {
            return Err(Error::new_loading(name));
        };
        if let Ok(mut list) = self.loaded.lock()
            && !list.iter().any(|existing| existing == name)
        {
            list.push(name.to_owned());
        }
        Module::declare(ctx.clone(), name, source.as_bytes())
    }
}

pub fn eval_config_module(
    entry: &str,
    modules: &[ModuleSource],
    limits: Limits,
    expired: impl FnMut() -> bool + Send + 'static,
) -> Result<EvaluatedConfig, JsError> {
    let map: BTreeMap<String, String> = modules
        .iter()
        .map(|item| (item.path.clone(), item.source.clone()))
        .collect();
    let Some(entry_source) = map.get(entry).cloned() else {
        return Err(JsError::Runtime {
            message: format!("missing config module {entry:?}"),
        });
    };
    let loaded = Arc::new(Mutex::new(Vec::new()));
    let runtime = build_runtime(map, Arc::clone(&loaded), limits)?;
    let json = run_with_deadline(&runtime, expired, || {
        evaluate_in_runtime(&runtime, entry, &entry_source)
    })?;
    let value = parse_exact_json(&json).map_err(|err| JsError::InvalidReply {
        message: err.to_string(),
    })?;
    let loaded_imports = loaded
        .lock()
        .map_err(|err| JsError::Runtime {
            message: err.to_string(),
        })?
        .clone();
    Ok(EvaluatedConfig {
        value,
        loaded_imports,
    })
}

fn build_runtime(
    modules: BTreeMap<String, String>,
    loaded: Arc<Mutex<Vec<String>>>,
    limits: Limits,
) -> Result<Runtime, JsError> {
    let known: BTreeSet<String> = modules.keys().cloned().collect();
    let runtime = Runtime::new().map_err(|err| JsError::Runtime {
        message: err.to_string(),
    })?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(limits.max_stack_bytes);
    runtime.set_loader(MemoryResolver { known }, MemoryLoader { modules, loaded });
    Ok(runtime)
}

fn evaluate_in_runtime(runtime: &Runtime, entry: &str, source: &str) -> Result<String, JsError> {
    let context = Context::custom::<PureIntrinsics>(runtime).map_err(|err| JsError::Runtime {
        message: err.to_string(),
    })?;
    let rendered = context.with(|ctx| {
        strip_host_globals(&ctx)?;
        evaluate_default_json(&ctx, entry, source)
    })?;
    if runtime.is_job_pending() {
        return Err(JsError::Runtime {
            message: String::from("config module left pending asynchronous jobs"),
        });
    }
    Ok(rendered)
}

fn check_expired<F: FnMut() -> bool>(expired: &Arc<Mutex<F>>) -> bool {
    expired.lock().map_or(true, |mut guard| (*guard)())
}

fn run_with_deadline<T>(
    runtime: &Runtime,
    expired: impl FnMut() -> bool + Send + 'static,
    work: impl FnOnce() -> Result<T, JsError>,
) -> Result<T, JsError> {
    let shared = Arc::new(Mutex::new(expired));
    if check_expired(&shared) {
        return Err(JsError::TimedOut);
    }
    let tripped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&tripped);
    let check = Arc::clone(&shared);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        if check_expired(&check) {
            flag.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    })));
    let result = work();
    runtime.set_interrupt_handler(None);
    if tripped.load(Ordering::SeqCst) || check_expired(&shared) {
        return Err(JsError::TimedOut);
    }
    result
}

fn evaluate_default_json(ctx: &Ctx<'_>, entry: &str, source: &str) -> Result<String, JsError> {
    let declared = Module::declare(ctx.clone(), entry, source.as_bytes())
        .catch(ctx)
        .map_err(map_caught)?;
    let (evaluated, promise) = declared.eval().catch(ctx).map_err(map_caught)?;
    finish_promise(ctx, &promise)?;
    let ns = evaluated.namespace().catch(ctx).map_err(map_caught)?;
    let default: Value<'_> = ns.get("default").catch(ctx).map_err(map_caught)?;
    if default.is_undefined() {
        return Err(JsError::MissingExport { name: "default" });
    }
    let maybe = ctx.json_stringify(default).catch(ctx).map_err(map_caught)?;
    let Some(js_str) = maybe else {
        return Err(JsError::InvalidReply {
            message: String::from("default export cannot be serialized to JSON"),
        });
    };
    js_str.to_string().map_err(|err| JsError::InvalidReply {
        message: err.to_string(),
    })
}

fn finish_promise(ctx: &Ctx<'_>, promise: &rquickjs::Promise<'_>) -> Result<(), JsError> {
    match promise.state() {
        PromiseState::Resolved => promise
            .clone()
            .finish::<()>()
            .catch(ctx)
            .map_err(map_caught),
        PromiseState::Rejected => {
            promise
                .clone()
                .finish::<()>()
                .catch(ctx)
                .map_err(map_caught)?;
            Err(JsError::Runtime {
                message: String::from("config module initialization rejected"),
            })
        }
        PromiseState::Pending => Err(JsError::Runtime {
            message: String::from("asynchronous config module initialization is not supported"),
        }),
    }
}

fn strip_host_globals(ctx: &Ctx<'_>) -> Result<(), JsError> {
    let globals = ctx.globals();
    for name in ["queueMicrotask", "InternalError"] {
        globals.remove(name).catch(ctx).map_err(map_caught)?;
    }
    Ok(())
}

fn map_caught(err: CaughtError<'_>) -> JsError {
    let message = match err {
        CaughtError::Exception(exc) => {
            let name = exc
                .as_object()
                .get::<_, String>("name")
                .unwrap_or_else(|_| String::from("Error"));
            let detail = exc.message().unwrap_or_default();
            if detail.is_empty() {
                name
            } else {
                format!("{name}: {detail}")
            }
        }
        CaughtError::Error(inner) => inner.to_string(),
        CaughtError::Value(val) => format!("thrown value: {val:?}"),
    };
    JsError::Runtime { message }
}

fn resolve_module_path(base: &str, name: &str, known: &BTreeSet<String>) -> Option<String> {
    if known.contains(name) {
        return Some(name.to_owned());
    }
    let normalized = resolve_relative_path(base, name)?;
    if known.contains(&normalized) {
        return Some(normalized);
    }
    let dotted = format!("./{normalized}");
    known.contains(&dotted).then_some(dotted)
}

fn resolve_relative_path(base: &str, name: &str) -> Option<String> {
    if !name.starts_with("./") && !name.starts_with("../") {
        return None;
    }
    let mut parts: Vec<&str> = base.strip_prefix("./").unwrap_or(base).split('/').collect();
    parts.pop();
    for seg in name.split('/') {
        match seg {
            "" | "." => {}
            ".." => match parts.last().copied() {
                Some("..") | None => parts.push(".."),
                Some(_) => {
                    parts.pop();
                }
            },
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
