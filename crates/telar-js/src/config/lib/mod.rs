use crate::plugin::{JsError, Limits};
use rquickjs::context::intrinsic;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::promise::PromiseState;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Error, Module, Runtime, Value};
use std::collections::BTreeMap;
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

struct MemoryResolver;

impl Resolver for MemoryResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        resolve_relative_path(base, name).ok_or_else(|| Error::new_resolving(base, name))
    }
}

struct MemoryLoader {
    modules: BTreeMap<String, String>,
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
        Module::declare(ctx.clone(), name, source.as_bytes())
    }
}

pub fn eval_config_module(
    entry: &str,
    modules: &[ModuleSource],
    limits: Limits,
) -> Result<ExactJson, JsError> {
    let mut map = BTreeMap::new();
    for item in modules {
        map.insert(item.path.clone(), strip_simple_ts(&item.source));
    }
    let Some(entry_source) = map.get(entry).cloned() else {
        return Err(JsError::Runtime {
            message: format!("missing config module {entry:?}"),
        });
    };
    let runtime = Runtime::new().map_err(|err| JsError::Runtime {
        message: err.to_string(),
    })?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(limits.max_stack_bytes);
    runtime.set_loader(MemoryResolver, MemoryLoader { modules: map });
    let context = Context::custom::<PureIntrinsics>(&runtime).map_err(|err| JsError::Runtime {
        message: err.to_string(),
    })?;
    let json = context.with(|ctx| {
        strip_host_globals(&ctx)?;
        evaluate_default_json(&ctx, entry, &entry_source)
    })?;
    if runtime.is_job_pending() {
        return Err(JsError::Runtime {
            message: String::from("config module left pending asynchronous jobs"),
        });
    }
    parse_exact_json(&json).map_err(|err| JsError::InvalidReply {
        message: err.to_string(),
    })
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

fn strip_simple_ts(source: &str) -> String {
    source
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("import type ") || trimmed.starts_with("export type ") {
                String::new()
            } else {
                line.replace(" as const", "")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn resolve_relative_path(base: &str, name: &str) -> Option<String> {
    if !name.starts_with("./") && !name.starts_with("../") {
        return None;
    }
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for seg in name.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}
