use core::error::Error;
use core::fmt;
use core::str;
use rquickjs::context::intrinsic;
use rquickjs::promise::PromiseState;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Module, Object, Persistent, Runtime, Value,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};

pub const DEFAULT_MEMORY_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_STACK_BYTES: usize = 1024 * 1024;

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
    intrinsic::DOMException,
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
            Self::InvalidReply { message } => write!(f, "invalid JavaScript reply: {message}"),
        }
    }
}

impl Error for JsError {}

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
    pub const fn sha256(&self) -> &Sha256Hex {
        &self.sha256
    }
}

struct InterruptGuard<'a> {
    runtime: &'a Runtime,
}

impl Drop for InterruptGuard<'_> {
    fn drop(&mut self) {
        self.runtime.set_interrupt_handler(None);
    }
}

fn with_interrupt<T>(
    runtime: &Runtime,
    mut expired: impl FnMut() -> bool + Send + 'static,
    work: impl FnOnce() -> Result<T, JsError>,
) -> Result<T, JsError> {
    if expired() {
        return Err(JsError::TimedOut);
    }
    let tripped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&tripped);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        if expired() {
            flag.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    })));
    let _guard = InterruptGuard { runtime };
    let result = work();
    if tripped.load(Ordering::SeqCst) {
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
    ctx.globals()
        .remove("queueMicrotask")
        .catch(ctx)
        .map_err(map_caught)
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

pub struct JsPlugin {
    namespace: Persistent<Object<'static>>,
    context: Context,
    runtime: Runtime,
    startup_expired: StartupCheck,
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
        let runtime = Runtime::new().map_err(|err| JsError::Runtime {
            message: err.to_string(),
        })?;
        runtime.set_memory_limit(limits.memory_bytes);
        runtime.set_max_stack_size(limits.max_stack_bytes);
        let context =
            Context::custom::<PureIntrinsics>(&runtime).map_err(|err| JsError::Runtime {
                message: err.to_string(),
            })?;
        context.with(|ctx| strip_host_globals(&ctx))?;
        let startup_expired: StartupCheck = Arc::new(startup_expired);
        let check = Arc::clone(&startup_expired);
        let namespace = with_interrupt(
            &runtime,
            move || check(),
            || {
                let ns = context.with(|ctx| evaluate_module(&ctx, &module.source))?;
                if runtime.is_job_pending() {
                    return Err(JsError::Runtime {
                        message: String::from("module left pending asynchronous jobs"),
                    });
                }
                Ok(ns)
            },
        )?;
        Ok(Self {
            namespace,
            context,
            runtime,
            startup_expired,
        })
    }

    pub fn declare_line(&self) -> Result<String, JsError> {
        let check = Arc::clone(&self.startup_expired);
        with_interrupt(
            &self.runtime,
            move || check(),
            || self.context.with(|ctx| read_declare(&ctx, &self.namespace)),
        )
    }

    pub fn call_line(
        &self,
        line: &str,
        expired: impl FnMut() -> bool + Send + 'static,
    ) -> Result<String, JsError> {
        with_interrupt(&self.runtime, expired, || {
            self.context
                .with(|ctx| invoke_call(&ctx, &self.namespace, line))
        })
    }
}

fn evaluate_module(ctx: &Ctx<'_>, source: &str) -> Result<Persistent<Object<'static>>, JsError> {
    let declared = Module::declare(ctx.clone(), "plugin.js", source.as_bytes())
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

fn read_declare(ctx: &Ctx<'_>, saved: &Persistent<Object<'static>>) -> Result<String, JsError> {
    let ns = saved.clone().restore(ctx).catch(ctx).map_err(map_caught)?;
    let value: Value<'_> = ns.get("declare").catch(ctx).map_err(map_caught)?;
    if value.is_undefined() {
        return Err(JsError::MissingExport { name: "declare" });
    }
    stringify_value(ctx, value)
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
