mod bounded_json;
mod digest;
pub use self::bounded_json::BoundedProduction;

use crate::config::ModuleSource;
use core::error::Error as StdError;
use core::fmt;
use core::str;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use rquickjs::allocator::RustAllocator;
use rquickjs::context::intrinsic;
use rquickjs::function::Args;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::promise::PromiseState;
use rquickjs::{
    BigInt, CatchResultExt, CaughtError, Context, Ctx, Error, Function, Module, Object, Persistent,
    Runtime, Value,
};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, RefUnwindSafe, UnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telar_core::protocol::{Sha256Hex, parse_exact_json, sha256_bytes_hex};

pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuntimeAllocator {
    #[default]
    Default,
    Rust,
}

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

pub trait JsProcessBridge: Send + Sync {
    fn run_process(&self, request_json: &str) -> String;
    fn roots(&self) -> String;
}

pub trait JsFilesBridge: Send + Sync {
    fn run_files(&self, request_json: &str) -> String;
}

pub trait JsNetworkBridge: Send + Sync {
    fn run_network(&self, request_json: &str) -> String;
}

type SharedProcessBridge = Option<Arc<dyn JsProcessBridge>>;
type SharedFilesBridge = Option<Arc<dyn JsFilesBridge>>;
type SharedNetworkBridge = Option<Arc<dyn JsNetworkBridge>>;

pub trait JsReadBridge: Send + Sync {
    fn read(&self, request_json: &str) -> String;
}

type SharedReadBridge = Option<Arc<dyn JsReadBridge>>;
pub type JsDigestObserver = Arc<dyn Fn(usize) + Send + Sync>;

pub struct JsHostPowers {
    pub allowed_capabilities: BTreeSet<String>,
    pub process_bridge: SharedProcessBridge,
    pub files_bridge: SharedFilesBridge,
    pub network_bridge: SharedNetworkBridge,
    pub read_bridge: SharedReadBridge,
}

impl fmt::Debug for JsHostPowers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsHostPowers")
            .field("allowed_capabilities", &self.allowed_capabilities)
            .field("has_process_bridge", &self.process_bridge.is_some())
            .field("has_files_bridge", &self.files_bridge.is_some())
            .field("has_network_bridge", &self.network_bridge.is_some())
            .field("has_read_bridge", &self.read_bridge.is_some())
            .finish()
    }
}

pub struct JsPlugin {
    host_context: Context,
    context: Context,
    runtime: InterruptSlot,
    startup_expired: AssertUnwindSafe<StartupCheck>,
    allowed_capabilities: BTreeSet<String>,
    declared_capabilities: BTreeSet<String>,
    process_bridge: AssertUnwindSafe<SharedProcessBridge>,
    files_bridge: AssertUnwindSafe<SharedFilesBridge>,
    network_bridge: AssertUnwindSafe<SharedNetworkBridge>,
    read_bridge: AssertUnwindSafe<SharedReadBridge>,
    last_production: BoundedProduction,
}

impl fmt::Debug for JsPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsPlugin").finish_non_exhaustive()
    }
}

struct PluginResolver {
    known: BTreeSet<String>,
}

impl Resolver for PluginResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        resolve_plugin_module(base, name, &self.known)
            .ok_or_else(|| Error::new_resolving(base, name))
    }
}

struct PluginLoader {
    modules: BTreeMap<String, String>,
}

impl Loader for PluginLoader {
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

fn resolve_plugin_module(base: &str, name: &str, known: &BTreeSet<String>) -> Option<String> {
    if known.contains(name) {
        return Some(name.to_owned());
    }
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
    let normalized = (!parts.is_empty()).then(|| parts.join("/"))?;
    if known.contains(&normalized) {
        return Some(normalized);
    }
    let dotted = format!("./{normalized}");
    known.contains(&dotted).then_some(dotted)
}

impl JsPlugin {
    pub fn load(
        module: &VerifiedModule,
        limits: Limits,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        Self::load_with_modules(module, &[], limits, startup_expired)
    }

    pub fn load_with_allocator(
        module: &VerifiedModule,
        limits: Limits,
        allocator: RuntimeAllocator,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        Self::load_with_modules_and_allocator(module, &[], limits, allocator, startup_expired)
    }

    pub fn load_with_modules(
        module: &VerifiedModule,
        modules: &[ModuleSource],
        limits: Limits,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        Self::load_with_modules_and_allocator(
            module,
            modules,
            limits,
            RuntimeAllocator::Default,
            startup_expired,
        )
    }

    pub fn load_with_modules_and_allocator(
        module: &VerifiedModule,
        modules: &[ModuleSource],
        limits: Limits,
        allocator: RuntimeAllocator,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        let host = JsHostPowers {
            allowed_capabilities: BTreeSet::new(),
            process_bridge: None,
            files_bridge: None,
            network_bridge: None,
            read_bridge: None,
        };
        Self::load_with_host_and_allocator(
            module,
            modules,
            host,
            (limits, allocator),
            startup_expired,
        )
    }

    pub fn load_with_host(
        module: &VerifiedModule,
        modules: &[ModuleSource],
        host: JsHostPowers,
        limits: Limits,
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        Self::load_with_host_and_allocator(
            module,
            modules,
            host,
            (limits, RuntimeAllocator::Default),
            startup_expired,
        )
    }

    pub fn load_with_host_and_allocator(
        module: &VerifiedModule,
        modules: &[ModuleSource],
        host: JsHostPowers,
        (limits, allocator): (Limits, RuntimeAllocator),
        startup_expired: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, JsError> {
        let runtime = new_runtime(limits, allocator)?;
        if !modules.is_empty() {
            let map: BTreeMap<String, String> = modules
                .iter()
                .map(|item| (item.path.clone(), item.source.clone()))
                .collect();
            let known: BTreeSet<String> = map.keys().cloned().collect();
            runtime.set_loader(PluginResolver { known }, PluginLoader { modules: map });
        }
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
            |rt| init_plugin_contexts(rt, &context, &host_context, &module.source),
        )?;
        Ok(Self {
            host_context,
            context,
            runtime: slot,
            startup_expired: AssertUnwindSafe(startup_expired),
            allowed_capabilities: host.allowed_capabilities,
            declared_capabilities: BTreeSet::new(),
            process_bridge: AssertUnwindSafe(host.process_bridge),
            files_bridge: AssertUnwindSafe(host.files_bridge),
            network_bridge: AssertUnwindSafe(host.network_bridge),
            read_bridge: AssertUnwindSafe(host.read_bridge),
            last_production: BoundedProduction::default(),
        })
    }

    pub fn declare_line(&mut self) -> Result<String, JsError> {
        let check = Arc::clone(&self.startup_expired.0);
        let allowed = self.allowed_capabilities.clone();
        let line = with_interrupt(
            &mut self.runtime,
            move || check(),
            |_| {
                let saved = self.host_context.with(|ctx| load_namespace(&ctx))?;
                self.context
                    .with(|ctx| read_declare(&ctx, &saved, &allowed))
            },
        )?;
        let declared_caps = validate_declare_capabilities(&line, &self.allowed_capabilities)?;
        self.declared_capabilities = declared_caps;
        let host = JsHostPowers {
            allowed_capabilities: self.allowed_capabilities.clone(),
            process_bridge: self.process_bridge.0.take(),
            files_bridge: self.files_bridge.0.take(),
            network_bridge: self.network_bridge.0.take(),
            read_bridge: self.read_bridge.0.take(),
        };
        self.rebind_host(host)?;
        Ok(line)
    }

    pub fn rebind_host(&mut self, host: JsHostPowers) -> Result<(), JsError> {
        for cap in &self.declared_capabilities {
            if !host.allowed_capabilities.contains(cap) {
                return Err(JsError::InvalidDeclare {
                    message: format!("declare.capabilities entry {cap:?} is not granted"),
                });
            }
        }
        self.allowed_capabilities = host.allowed_capabilities;
        let declared = &self.declared_capabilities;
        self.context.with(|ctx| {
            apply_bridge_global(
                &ctx,
                declared
                    .contains("process")
                    .then_some(())
                    .and(host.process_bridge),
                install_process_bridge,
                &["__telar_process", "__telar_roots"],
            )?;
            apply_bridge_global(
                &ctx,
                declared
                    .contains("files")
                    .then_some(())
                    .and(host.files_bridge),
                install_files_bridge,
                &["__telar_files"],
            )?;
            apply_bridge_global(
                &ctx,
                declared
                    .contains("network")
                    .then_some(())
                    .and(host.network_bridge),
                install_network_bridge,
                &["__telar_network"],
            )?;
            apply_bridge_global(
                &ctx,
                declared
                    .contains("read")
                    .then_some(())
                    .and(host.read_bridge),
                install_read_bridge,
                &["__telar_read"],
            )
        })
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

    pub fn call_line_bounded(
        &mut self,
        line: &str,
        max_reply_bytes: usize,
        expired: impl FnMut() -> bool + Send + 'static,
    ) -> (usize, Result<String, JsError>) {
        let mut accounted = 0_usize;
        let mut prod = BoundedProduction::default();
        let result = with_interrupt(&mut self.runtime, expired, |_| {
            let (saved, helpers) = self
                .host_context
                .with(|ctx| Ok((load_namespace(&ctx)?, bounded_json::load_helpers(&ctx)?)))?;
            let (bytes, p, out) = self
                .context
                .with(|ctx| invoke_call_bounded(&ctx, (&saved, &helpers), line, max_reply_bytes));
            accounted = bytes;
            prod = p;
            out
        });
        match result {
            Ok(reply) => {
                self.last_production = prod;
                (accounted, Ok(reply))
            }
            Err(err) => {
                let err_room = max_reply_bytes.saturating_sub(prod.sink);
                let err = bounded_json::bound_js_error_to(err, err_room);
                if prod.converted_err == 0 {
                    prod.error_message = bounded_json::error_message_bytes(&err);
                }
                self.last_production = prod;
                (prod.total_produced(), Err(err))
            }
        }
    }

    #[must_use]
    pub const fn last_bounded_production(&self) -> BoundedProduction {
        self.last_production
    }

    pub fn call_status(
        &mut self,
        export: &'static str,
        id: u64,
        fields: &[&str],
        mut observe: impl FnMut(usize),
    ) -> Option<i32> {
        with_interrupt(
            &mut self.runtime,
            || false,
            |_| {
                let saved = self.host_context.with(|ctx| {
                    let ns = ctx.globals().get::<_, Object<'_>>(HOST_NS_GLOBAL);
                    discard_exception(&ctx, ns).map(|ns| Persistent::save(&ctx, ns))
                });
                let Some(ns) = saved else { return Ok(None) };
                Ok(self.context.with(|ctx| {
                    let result = invoke_status(&ctx, &ns, (export, id), fields, &mut observe);
                    discard_exception(&ctx, result).flatten()
                }))
            },
        )
        .ok()
        .flatten()
    }

    pub fn run_gc(&self) {
        self.runtime.runtime.run_gc();
    }

    pub fn set_digest_observer(&self, observer: Option<JsDigestObserver>) -> Result<(), JsError> {
        self.context.with(|ctx| {
            apply_bridge_global(
                &ctx,
                observer,
                install_digest_observer,
                &["__telar_observe_digest"],
            )
        })
    }

    pub fn set_stage_retained_observer(
        &self,
        observer: Option<JsDigestObserver>,
    ) -> Result<(), JsError> {
        self.context.with(|ctx| {
            apply_bridge_global(
                &ctx,
                observer,
                install_stage_retained_observer,
                &["__telar_observe_stage_retained"],
            )
        })
    }

    #[must_use]
    pub fn memory_usage_bytes(&self) -> usize {
        usize::try_from(self.runtime.runtime.memory_usage().malloc_size).unwrap_or(0)
    }
}

fn init_plugin_contexts(
    rt: &Runtime,
    context: &Context,
    host_context: &Context,
    source: &str,
) -> Result<(), JsError> {
    let (saved, helpers) = context.with(|ctx| {
        let h = bounded_json::eval_helpers(&ctx)?;
        let ns = evaluate_module(&ctx, "plugin.js", source)?;
        Ok((ns, h))
    })?;
    if rt.is_job_pending() {
        return Err(JsError::Runtime {
            message: String::from("module left pending asynchronous jobs"),
        });
    }
    host_context.with(|ctx| {
        store_namespace(&ctx, saved)?;
        bounded_json::store_helpers(&ctx, helpers)
    })
}

fn new_runtime(limits: Limits, allocator: RuntimeAllocator) -> Result<Runtime, JsError> {
    let runtime = match allocator {
        RuntimeAllocator::Default => Runtime::new(),
        RuntimeAllocator::Rust => Runtime::new_with_alloc(RustAllocator),
    }
    .map_err(|error| runtime_error(&error))?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(limits.max_stack_bytes);
    Ok(runtime)
}

fn pure_context(runtime: &Runtime) -> Result<Context, JsError> {
    let context =
        Context::custom::<PureIntrinsics>(runtime).map_err(|error| runtime_error(&error))?;
    context.with(|ctx| strip_host_globals(&ctx))?;
    context.with(|ctx| install_zone_offset(&ctx))?;
    context.with(|ctx| digest::install(&ctx))?;
    Ok(context)
}

fn zone_offset_minutes(zone: &str, epoch_ms: i64) -> Option<i32> {
    let tz = TimeZone::get(zone).ok()?;
    let at = Timestamp::from_millisecond(epoch_ms).ok()?;
    tz.to_offset(at).seconds().checked_div(60)
}

fn install_zone_offset(ctx: &Ctx<'_>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), |zone: String, epoch_ms: i64| {
        zone_offset_minutes(&zone, epoch_ms)
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_zone_offset", func)
        .catch(ctx)
        .map_err(map_caught)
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

fn apply_bridge_global<T>(
    ctx: &Ctx<'_>,
    bridge: Option<T>,
    install: impl FnOnce(&Ctx<'_>, T) -> Result<(), JsError>,
    names: &[&str],
) -> Result<(), JsError> {
    if let Some(bridge) = bridge {
        return install(ctx, bridge);
    }
    let globals = ctx.globals();
    for name in names {
        globals.remove(*name).catch(ctx).map_err(map_caught)?;
    }
    Ok(())
}

fn install_process_bridge(ctx: &Ctx<'_>, bridge: Arc<dyn JsProcessBridge>) -> Result<(), JsError> {
    let roots_bridge = Arc::clone(&bridge);
    let process = Function::new(ctx.clone(), move |payload: String| -> String {
        bridge.run_process(&payload)
    })
    .catch(ctx)
    .map_err(map_caught)?;
    let roots = Function::new(ctx.clone(), move || -> String { roots_bridge.roots() })
        .catch(ctx)
        .map_err(map_caught)?;
    let globals = ctx.globals();
    globals
        .set("__telar_process", process)
        .catch(ctx)
        .map_err(map_caught)?;
    globals
        .set("__telar_roots", roots)
        .catch(ctx)
        .map_err(map_caught)
}

fn install_files_bridge(ctx: &Ctx<'_>, bridge: Arc<dyn JsFilesBridge>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), move |payload: String| -> String {
        bridge.run_files(&payload)
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_files", func)
        .catch(ctx)
        .map_err(map_caught)
}

fn install_network_bridge(ctx: &Ctx<'_>, bridge: Arc<dyn JsNetworkBridge>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), move |payload: String| -> String {
        bridge.run_network(&payload)
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_network", func)
        .catch(ctx)
        .map_err(map_caught)
}

fn install_read_bridge(ctx: &Ctx<'_>, bridge: Arc<dyn JsReadBridge>) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), move |payload: String| -> String {
        bridge.read(&payload)
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_read", func)
        .catch(ctx)
        .map_err(map_caught)
}

fn install_digest_observer(ctx: &Ctx<'_>, observer: JsDigestObserver) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), move |bytes: u64| {
        observer(usize::try_from(bytes).unwrap_or(usize::MAX));
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_observe_digest", func)
        .catch(ctx)
        .map_err(map_caught)
}

fn install_stage_retained_observer(
    ctx: &Ctx<'_>,
    observer: JsDigestObserver,
) -> Result<(), JsError> {
    let func = Function::new(ctx.clone(), move |bytes: u64| {
        observer(usize::try_from(bytes).unwrap_or(usize::MAX));
    })
    .catch(ctx)
    .map_err(map_caught)?;
    ctx.globals()
        .set("__telar_observe_stage_retained", func)
        .catch(ctx)
        .map_err(map_caught)
}

fn validate_declare_capabilities(
    json: &str,
    allowed: &BTreeSet<String>,
) -> Result<BTreeSet<String>, JsError> {
    let parsed = parse_exact_json(json).map_err(|err| JsError::InvalidDeclare {
        message: err.to_string(),
    })?;
    let Some(obj) = parsed.as_object() else {
        return Err(JsError::InvalidDeclare {
            message: String::from("declare must serialize to a JSON object"),
        });
    };
    let Some(capabilities) = obj.get("capabilities") else {
        return Ok(BTreeSet::new());
    };
    let Some(items) = capabilities.as_array() else {
        return Err(JsError::InvalidDeclare {
            message: String::from("declare.capabilities must be an array of strings"),
        });
    };
    let mut declared = BTreeSet::new();
    for item in items {
        let Some(cap) = item.as_str() else {
            return Err(JsError::InvalidDeclare {
                message: String::from("declare.capabilities entries must be strings"),
            });
        };
        if !allowed.contains(cap) {
            return Err(JsError::InvalidDeclare {
                message: format!("declare.capabilities entry {cap:?} is not granted"),
            });
        }
        declared.insert(cap.to_owned());
    }
    Ok(declared)
}

fn read_declare(
    ctx: &Ctx<'_>,
    saved: &Persistent<Object<'static>>,
    allowed: &BTreeSet<String>,
) -> Result<String, JsError> {
    let ns = saved.clone().restore(ctx).catch(ctx).map_err(map_caught)?;
    let value: Value<'_> = ns.get("declare").catch(ctx).map_err(map_caught)?;
    if value.is_undefined() {
        return Err(JsError::MissingExport { name: "declare" });
    }
    let line = stringify_value(ctx, value)?;
    drop(validate_declare_capabilities(&line, allowed)?);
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

fn invoke_call_bounded(
    ctx: &Ctx<'_>,
    (saved, saved_helpers): (&Persistent<Object<'static>>, &Persistent<Object<'static>>),
    line: &str,
    max_reply_bytes: usize,
) -> bounded_json::BoundedOutcome {
    let mut prod = BoundedProduction::default();
    let helpers = match bounded_json::Helpers::restore(ctx, saved_helpers) {
        Ok(h) => h,
        Err(err) => {
            let err = bounded_json::bound_js_error_to(err, max_reply_bytes);
            prod.error_message = bounded_json::error_message_bytes(&err);
            return (prod.error_message, prod, Err(err));
        }
    };
    let ns = match saved.clone().restore(ctx) {
        Ok(ns) => ns,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let raw: Value<'_> = match ns.get("call") {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let Some(func) = raw.into_function() else {
        return (0, prod, Err(JsError::MissingExport { name: "call" }));
    };
    let arg = match ctx.json_parse(line) {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    let reply: Value<'_> = match func.call((arg,)) {
        Ok(v) => v,
        Err(err) => {
            let err = helpers.map_quick_err(ctx, &err, max_reply_bytes, &mut prod);
            return (prod.total_produced(), prod, Err(err));
        }
    };
    bounded_json::encode_js_value_bounded(ctx, &helpers, &reply, max_reply_bytes)
}

fn discard_exception<T>(ctx: &Ctx<'_>, result: Result<T, Error>) -> Option<T> {
    if matches!(result, Err(Error::Exception)) {
        drop(ctx.catch());
    }
    result.ok()
}

fn invoke_status(
    ctx: &Ctx<'_>,
    saved: &Persistent<Object<'static>>,
    (export, id): (&'static str, u64),
    fields: &[&str],
    observe: &mut impl FnMut(usize),
) -> Result<Option<i32>, Error> {
    let ns = saved.clone().restore(ctx)?;
    let func: Function<'_> = ns.get(export)?;
    let mut args = Args::new(ctx.clone(), fields.len().saturating_add(1));
    args.push_arg(BigInt::from_u64(ctx.clone(), id)?)?;
    observe(size_of_val(&id));
    for field in fields {
        args.push_arg(*field)?;
        observe(field.len());
    }
    let reply: Value<'_> = func.call_arg(args)?;
    let status = reply.as_int();
    if let Some(code) = status {
        observe(size_of_val(&code));
    }
    Ok(status)
}

const _: fn() = || {
    const fn assert_send<T: Send>() {}
    const fn assert_unwind_safe<T: UnwindSafe>() {}
    const fn assert_ref_unwind_safe<T: RefUnwindSafe>() {}
    assert_send::<JsPlugin>();
    assert_unwind_safe::<JsPlugin>();
    assert_ref_unwind_safe::<JsPlugin>();
};
