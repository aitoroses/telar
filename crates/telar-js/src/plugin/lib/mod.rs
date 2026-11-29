use core::error::Error as StdError;
use core::fmt;
use core::str;
use rquickjs::context::intrinsic;
use rquickjs::loader::{BuiltinLoader, BuiltinResolver};
use rquickjs::promise::PromiseState;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Error, Module, Object, Persistent, Runtime, Value,
};
use std::panic::{AssertUnwindSafe, RefUnwindSafe, UnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telar_core::protocol::{Sha256Hex, parse_exact_json, sha256_bytes_hex};

pub const DEFAULT_MEMORY_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_STACK_BYTES: usize = 1024 * 1024;

const HOST_NS_GLOBAL: &str = "__telar_module_ns";

type StartupCheck = Arc<dyn Fn() -> bool + Send + Sync>;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory_bytes: usize,
    pub max_stack_bytes: usize,
}

impl Limits {
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            max_stack_bytes: DEFAULT_MAX_STACK_BYTES,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::standard()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsError {
    HashMismatch { expected: Sha256Hex, actual: String },
    InvalidUtf8 { message: String },
    TimedOut,
    Runtime { message: String },
    MissingExport { name: &'static str },
    InvalidDeclare { message: String },
    InvalidReply { message: String },
}

impl fmt::Display for JsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashMismatch { expected, actual } => {
                write!(
                    f,
                    "module sha256 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::InvalidUtf8 { message } => write!(f, "module is not valid UTF-8: {message}"),
            Self::TimedOut => write!(f, "JavaScript execution timed out"),
            Self::Runtime { message } => write!(f, "JavaScript runtime error: {message}"),
            Self::MissingExport { name } => write!(f, "module missing required export {name:?}"),
            Self::InvalidDeclare { message } => write!(f, "invalid JavaScript declare: {message}"),
            Self::InvalidReply { message } => write!(f, "invalid JavaScript reply: {message}"),
        }
    }
}

impl StdError for JsError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedModule {
    source: String,
    sha256: Sha256Hex,
}

impl VerifiedModule {
    pub fn from_bytes(bytes: &[u8], expected: &Sha256Hex) -> Result<Self, JsError> {
        let actual = sha256_bytes_hex(bytes);
        if actual != expected.as_str() {
            return Err(JsError::HashMismatch {
                expected: expected.clone(),
                actual,
            });
        }
        let source = str::from_utf8(bytes)
            .map_err(|err| JsError::InvalidUtf8 {
                message: err.to_string(),
            })?
            .to_owned();
        Ok(Self {
            source,
            sha256: expected.clone(),
        })
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn sha256(&self) -> &Sha256Hex {
        &self.sha256
    }
}

struct InterruptSlot {
    runtime: Runtime,
    handler_installed: bool,
}

struct InterruptGuard<'a> {
    slot: &'a mut InterruptSlot,
}

impl Drop for InterruptGuard<'_> {
    fn drop(&mut self) {
        self.slot.runtime.set_interrupt_handler(None);
        self.slot.handler_installed = false;
    }
}

fn check_expired<F: FnMut() -> bool>(expired: &Arc<Mutex<F>>) -> bool {
    expired.lock().map_or(true, |mut guard| (*guard)())
}

fn with_interrupt<T>(
    slot: &mut InterruptSlot,
    expired: impl FnMut() -> bool + Send + 'static,
    work: impl FnOnce(&Runtime) -> Result<T, JsError>,
) -> Result<T, JsError> {
    if slot.handler_installed {
        return Err(JsError::Runtime {
            message: String::from("interrupt handler slot already in use"),
        });
    }
    let shared = Arc::new(Mutex::new(expired));
    if check_expired(&shared) {
        return Err(JsError::TimedOut);
    }
    let tripped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&tripped);
    let check = Arc::clone(&shared);
    let guard = InterruptGuard { slot };
    guard.slot.handler_installed = true;
    guard
        .slot
        .runtime
        .set_interrupt_handler(Some(Box::new(move || {
            if check_expired(&check) {
                flag.store(true, Ordering::SeqCst);
                true
            } else {
                false
            }
        })));
    let result = work(&guard.slot.runtime);
    drop(guard);
    if tripped.load(Ordering::SeqCst) || check_expired(&shared) {
        return Err(JsError::TimedOut);
    }
    result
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

fn strip_host_globals(ctx: &Ctx<'_>) -> Result<(), JsError> {
    let globals = ctx.globals();
    for name in ["queueMicrotask", "InternalError"] {
        globals.remove(name).catch(ctx).map_err(map_caught)?;
    }
    Ok(())
}

fn stringify_value<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String, JsError> {
    let maybe = ctx.json_stringify(value).catch(ctx).map_err(map_caught)?;
    let Some(js_str) = maybe else {
        return Err(JsError::InvalidReply {
            message: String::from("value cannot be serialized to JSON"),
        });
    };
    js_str.to_string().map_err(|err| JsError::InvalidReply {
        message: err.to_string(),
    })
}

fn store_namespace(ctx: &Ctx<'_>, saved: Persistent<Object<'static>>) -> Result<(), JsError> {
    let ns = saved.restore(ctx).catch(ctx).map_err(map_caught)?;
    ctx.globals()
        .set(HOST_NS_GLOBAL, ns)
        .catch(ctx)
        .map_err(map_caught)
}

fn load_namespace(ctx: &Ctx<'_>) -> Result<Persistent<Object<'static>>, JsError> {
    let ns: Object<'_> = ctx
        .globals()
        .get(HOST_NS_GLOBAL)
        .catch(ctx)
        .map_err(map_caught)?;
    Ok(Persistent::save(ctx, ns))
}

pub struct JsPlugin {
    host_context: Context,
    context: Context,
    runtime: InterruptSlot,
    startup_expired: AssertUnwindSafe<StartupCheck>,
}

impl fmt::Debug for JsPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsPlugin").finish_non_exhaustive()
    }
}

impl JsPlugin {
    pub fn load(
        module: &VerifiedModule,
        limits: Limits,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        let runtime = new_runtime(limits)?;
        let host_context =
            Context::custom::<()>(&runtime).map_err(|error| runtime_error(&error))?;
        let context = pure_context(&runtime)?;
        let mut slot = InterruptSlot {
            runtime,
            handler_installed: false,
        };
        let startup_expired: StartupCheck = Arc::new(startup_expired);
        let check = Arc::clone(&startup_expired);
        with_interrupt(
            &mut slot,
            move || check(),
            |rt| {
                let saved =
                    context.with(|ctx| evaluate_module(&ctx, "plugin.js", &module.source))?;
                if rt.is_job_pending() {
                    return Err(JsError::Runtime {
                        message: String::from("module left pending asynchronous jobs"),
                    });
                }
                host_context.with(|ctx| store_namespace(&ctx, saved))
            },
        )?;
        Ok(Self {
            host_context,
            context,
            runtime: slot,
            startup_expired: AssertUnwindSafe(startup_expired),
        })
    }

    pub fn declare_line(&mut self) -> Result<String, JsError> {
        let check = Arc::clone(&self.startup_expired.0);
        with_interrupt(
            &mut self.runtime,
            move || check(),
            |_| {
                let saved = self.host_context.with(|ctx| load_namespace(&ctx))?;
                self.context.with(|ctx| read_declare(&ctx, &saved))
            },
        )
    }

    pub fn call_line(
        &mut self,
        line: &str,
        expired: impl FnMut() -> bool + Send + 'static,
    ) -> Result<String, JsError> {
        with_interrupt(&mut self.runtime, expired, |_| {
            let saved = self.host_context.with(|ctx| load_namespace(&ctx))?;
            self.context.with(|ctx| invoke_call(&ctx, &saved, line))
        })
    }
}

pub fn evaluate_config(
    config: &str,
    modules: impl IntoIterator<Item = (String, VerifiedModule)>,
    expired: impl FnMut() -> bool + Send + 'static,
) -> Result<String, JsError> {
    let runtime = new_runtime(Limits::standard())?;
    let mut resolver = BuiltinResolver::default();
    let mut loader = BuiltinLoader::default();
    for (name, module) in modules {
        resolver.add_module(name.clone());
        loader.add_module(name, module.source);
    }
    runtime.set_loader(resolver, loader);
    let context = pure_context(&runtime)?;
    let mut slot = InterruptSlot {
        runtime,
        handler_installed: false,
    };
    with_interrupt(&mut slot, expired, |runtime| {
        let json = context.with(|ctx| {
            let saved = evaluate_module(&ctx, "telar.config.js", config)?;
            let namespace = saved.restore(&ctx).catch(&ctx).map_err(map_caught)?;
            let value = namespace.get("default").catch(&ctx).map_err(map_caught)?;
            stringify_value(&ctx, value)
        })?;
        if runtime.is_job_pending() {
            return Err(JsError::Runtime {
                message: String::from("configuration left pending asynchronous jobs"),
            });
        }
        Ok(json)
    })
}

fn new_runtime(limits: Limits) -> Result<Runtime, JsError> {
    let runtime = Runtime::new().map_err(|error| runtime_error(&error))?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(limits.max_stack_bytes);
    Ok(runtime)
}

fn pure_context(runtime: &Runtime) -> Result<Context, JsError> {
    let context =
        Context::custom::<PureIntrinsics>(runtime).map_err(|error| runtime_error(&error))?;
    context.with(|ctx| strip_host_globals(&ctx))?;
    Ok(context)
}

fn runtime_error(error: &Error) -> JsError {
    JsError::Runtime {
        message: error.to_string(),
    }
}

fn evaluate_module(
    ctx: &Ctx<'_>,
    name: &str,
    source: &str,
) -> Result<Persistent<Object<'static>>, JsError> {
    let declared = Module::declare(ctx.clone(), name, source.as_bytes())
        .catch(ctx)
        .map_err(map_caught)?;
    let (evaluated, promise) = declared.eval().catch(ctx).map_err(map_caught)?;
    match promise.state() {
        PromiseState::Resolved => {
            promise.finish::<()>().catch(ctx).map_err(map_caught)?;
        }
        PromiseState::Rejected => {
            promise.finish::<()>().catch(ctx).map_err(map_caught)?;
            return Err(JsError::Runtime {
                message: String::from("module initialization rejected"),
            });
        }
        PromiseState::Pending => {
            return Err(JsError::Runtime {
                message: String::from(
                    "asynchronous or pending module initialization is not supported",
                ),
            });
        }
    }
    let ns = evaluated.namespace().catch(ctx).map_err(map_caught)?;
    Ok(Persistent::save(ctx, ns))
}

fn validate_declare_capabilities(json: &str) -> Result<(), JsError> {
    let parsed = parse_exact_json(json).map_err(|err| JsError::InvalidDeclare {
        message: err.to_string(),
    })?;
    let Some(obj) = parsed.as_object() else {
        return Err(JsError::InvalidDeclare {
            message: String::from("declare must serialize to a JSON object"),
        });
    };
    let Some(capabilities) = obj.get("capabilities") else {
        return Ok(());
    };
    let Some(items) = capabilities.as_array() else {
        return Err(JsError::InvalidDeclare {
            message: String::from("declare.capabilities must be an empty array"),
        });
    };
    if items.is_empty() {
        Ok(())
    } else {
        Err(JsError::InvalidDeclare {
            message: String::from("declare.capabilities must be empty"),
        })
    }
}

fn read_declare(ctx: &Ctx<'_>, saved: &Persistent<Object<'static>>) -> Result<String, JsError> {
    let ns = saved.clone().restore(ctx).catch(ctx).map_err(map_caught)?;
    let value: Value<'_> = ns.get("declare").catch(ctx).map_err(map_caught)?;
    if value.is_undefined() {
        return Err(JsError::MissingExport { name: "declare" });
    }
    let line = stringify_value(ctx, value)?;
    validate_declare_capabilities(&line)?;
    Ok(line)
}

fn invoke_call(
    ctx: &Ctx<'_>,
    saved: &Persistent<Object<'static>>,
    line: &str,
) -> Result<String, JsError> {
    let ns = saved.clone().restore(ctx).catch(ctx).map_err(map_caught)?;
    let raw: Value<'_> = ns.get("call").catch(ctx).map_err(map_caught)?;
    let Some(func) = raw.into_function() else {
        return Err(JsError::MissingExport { name: "call" });
    };
    let arg = ctx.json_parse(line).catch(ctx).map_err(map_caught)?;
    let reply: Value<'_> = func.call((arg,)).catch(ctx).map_err(map_caught)?;
    stringify_value(ctx, reply)
}

const _: fn() = || {
    const fn assert_send<T: Send>() {}
    const fn assert_unwind_safe<T: UnwindSafe>() {}
    const fn assert_ref_unwind_safe<T: RefUnwindSafe>() {}
    assert_send::<JsPlugin>();
    assert_unwind_safe::<JsPlugin>();
    assert_ref_unwind_safe::<JsPlugin>();
};
