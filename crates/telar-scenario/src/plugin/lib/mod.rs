mod codec;
mod send_hook;
mod transport;

use self::codec::decode_check_answer;
pub use self::codec::{
    OpenDecl, StdioFrame, decode_wire_frame, encode_wire_frame, stdio_schema_value,
};
pub use self::send_hook::StdioSendGate;
pub use self::transport::{
    CallReadView, PluginSource, PluginTransport, StdioTransport, TransportFactory,
};

use core::fmt;
use core::time::Duration;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;
use telar_core::protocol::{
    DataMap, Namespace, NamespacedName, NonEmptyString, PluginEvaluatorId, UpcasterId,
    parse_exact_json,
};
use telar_core::trail::{ExtensionObservation, ExtensionPoint, InputDigest, StepIndex};
use telar_core::world::AllowedCommand;
use telar_powers::process::{CallDeadline, DEFAULT_CALL_TIMEOUT, ProcessError, ProcessPower};

const MAX_CALLBACKS_PER_CALL: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    WireSchema {
        message: String,
    },
    BadDeclare {
        message: String,
    },
    UnregisteredPoint {
        point: String,
        plugin: String,
    },
    CallIdMismatch {
        expected: String,
        actual: String,
    },
    InvalidAnswer {
        message: String,
    },
    Process(ProcessError),
    PrematureEof {
        stderr: String,
    },
    CallbackLimit {
        point: String,
    },
    NotConfigured {
        namespace: String,
    },
    Canonical {
        message: String,
    },
    Reported {
        code: String,
        message: String,
    },
    Refused {
        by: &'static str,
        code: String,
        message: String,
    },
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WireSchema { message } => write!(f, "wire_schema: {message}"),
            Self::BadDeclare { message } => write!(f, "bad_declare: {message}"),
            Self::UnregisteredPoint { point, plugin } => {
                write!(
                    f,
                    "unregistered_point: plugin {plugin} did not declare {point}"
                )
            }
            Self::CallIdMismatch { expected, actual } => {
                write!(f, "call_id_mismatch: expected {expected}, got {actual}")
            }
            Self::InvalidAnswer { message } => write!(f, "invalid_answer: {message}"),
            Self::Process(err) => write!(f, "process_error: {err}"),
            Self::PrematureEof { stderr } if stderr.trim().is_empty() => {
                write!(f, "premature_eof: plugin closed stdout before replying")
            }
            Self::PrematureEof { stderr } => {
                write!(
                    f,
                    "premature_eof: plugin closed stdout; stderr: {}",
                    stderr.trim()
                )
            }
            Self::CallbackLimit { point } => write!(f, "callback_limit exceeded on {point}"),
            Self::NotConfigured { namespace } => {
                write!(f, "no plugin configured for namespace {namespace}")
            }
            Self::Canonical { message } => write!(f, "canonical_error: {message}"),
            Self::Reported { code, message } | Self::Refused { code, message, .. } => {
                write!(f, "plugin_error: {code}: {message}")
            }
        }
    }
}

impl From<ProcessError> for PluginError {
    fn from(value: ProcessError) -> Self {
        Self::Process(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RunnerOp {
    Wake,
    Poll,
    End,
}

impl RunnerOp {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "runner:wake" => Some(Self::Wake),
            "runner:poll" => Some(Self::Poll),
            "runner:end" => Some(Self::End),
            _ => None,
        }
    }
}

enum Fill {
    Point(ExtensionPoint),
    Evaluator(PluginEvaluatorId),
    Upcaster(UpcasterId),
    Runner(RunnerOp),
    WorldPoint(String),
}

const WORLD_POINTS: [&str; 13] = [
    "source:poll",
    "observer:observe",
    "action:run",
    "install:warn",
    "runtime:start",
    "runtime:outcome",
    "runtime:transcript-path",
    "runtime:resume-cmd",
    "runtime:since",
    "runtime:history",
    "runtime:end",
    "surface:inbox",
    "surface:attach",
];

impl Fill {
    fn parse(raw: &str) -> Result<Self, PluginError> {
        if let Some(op) = RunnerOp::parse(raw) {
            return Ok(Self::Runner(op));
        }
        if WORLD_POINTS.contains(&raw) {
            return Ok(Self::WorldPoint(raw.to_owned()));
        }
        if let Some(retired) = raw.strip_prefix("check:") {
            return Err(PluginError::BadDeclare {
                message: retired_check_fill(retired),
            });
        }
        if let Some(rest) = raw.strip_prefix("upcaster:") {
            return (UpcasterId::new(rest).map(Self::Upcaster)).map_err(|err| {
                PluginError::BadDeclare {
                    message: err.to_string(),
                }
            });
        }
        raw.strip_prefix("evaluator:").map_or_else(
            || {
                ExtensionPoint::parse(raw)
                    .map(Self::Point)
                    .map_err(|err| PluginError::BadDeclare {
                        message: err.to_string(),
                    })
            },
            |rest| match PluginEvaluatorId::new(rest) {
                Ok(id) if !id.is_retired() => Ok(Self::Evaluator(id)),
                Ok(_) => Err(PluginError::BadDeclare {
                    message: format!("fill {raw} must name <namespace>/evaluator/<name>/<version>"),
                }),
                Err(err) => Err(PluginError::BadDeclare {
                    message: err.to_string(),
                }),
            },
        )
    }

    fn parse_in(raw: &str, namespace: &Namespace) -> Result<Self, PluginError> {
        let fill = Self::parse(raw)?;
        if let Some(ns) = fill.namespace()
            && ns != *namespace
        {
            return Err(PluginError::BadDeclare {
                message: format!("fill {raw} outside granted namespace {namespace}"),
            });
        }
        Ok(fill)
    }

    fn namespace(&self) -> Option<Namespace> {
        match self {
            Self::Point(point) => Some(point.namespace().clone()),
            Self::Evaluator(id) => Some(id.namespace().clone()),
            Self::Upcaster(id) => Some(id.namespace()),
            Self::Runner(_) | Self::WorldPoint(_) => None,
        }
    }
}

fn retired_check_fill(name: &str) -> String {
    let renamed = PluginEvaluatorId::new(name).map_or_else(
        |_| String::from("<namespace>/evaluator/<name>/1"),
        |id| id.current().to_string(),
    );
    format!(
        "EVALUATOR_ID_RENAMED: fill check:{name} is retired; declare the evaluator with defineEvaluator({{ id: {renamed:?} }}) and list it in defineInstallation({{ evaluators }})"
    )
}

struct CollectedFills {
    fills: BTreeSet<ExtensionPoint>,
    evaluator_fills: BTreeSet<PluginEvaluatorId>,
    upcaster_fills: BTreeSet<UpcasterId>,
    runner_fills: BTreeSet<RunnerOp>,
    world_fills: BTreeSet<String>,
}

fn collect_fills(
    fills: &[String],
    expected_namespace: &Namespace,
) -> Result<CollectedFills, PluginError> {
    let mut parsed_fills = BTreeSet::new();
    let mut evaluator_fills = BTreeSet::new();
    let mut upcaster_fills = BTreeSet::new();
    let mut runner_fills = BTreeSet::new();
    let mut world_fills = BTreeSet::new();
    for raw_point in fills {
        match Fill::parse_in(raw_point, expected_namespace)? {
            Fill::Point(point) => {
                parsed_fills.insert(point);
            }
            Fill::Evaluator(id) => {
                evaluator_fills.insert(id);
            }
            Fill::Upcaster(id) => {
                upcaster_fills.insert(id);
            }
            Fill::Runner(op) => {
                runner_fills.insert(op);
            }
            Fill::WorldPoint(point) => {
                world_fills.insert(point);
            }
        }
    }
    Ok(CollectedFills {
        fills: parsed_fills,
        evaluator_fills,
        upcaster_fills,
        runner_fills,
        world_fills,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredPlugin {
    namespace: Namespace,
    name: String,
    fills: BTreeSet<ExtensionPoint>,
    evaluator_fills: BTreeSet<PluginEvaluatorId>,
    upcaster_fills: BTreeSet<UpcasterId>,
    runner_fills: BTreeSet<RunnerOp>,
    world_fills: BTreeSet<String>,
}

impl DeclaredPlugin {
    pub fn installation_namespace(frame: &StdioFrame) -> Result<Namespace, PluginError> {
        let StdioFrame::Declare { name, fills, .. } = frame else {
            return Err(PluginError::BadDeclare {
                message: String::from("first plugin frame must be declare"),
            });
        };
        for raw_point in fills {
            if let Some(ns) = Fill::parse(raw_point)?.namespace() {
                return Ok(ns);
            }
        }
        Namespace::new(name.clone()).map_err(|err| PluginError::BadDeclare {
            message: err.to_string(),
        })
    }

    pub fn from_declare(
        expected_namespace: &Namespace,
        granted_capabilities: &BTreeSet<String>,
        frame: StdioFrame,
    ) -> Result<Self, PluginError> {
        let StdioFrame::Declare {
            v,
            name,
            capabilities,
            opens,
            fills,
            wraps,
        } = frame
        else {
            return Err(PluginError::BadDeclare {
                message: String::from("first plugin frame must be declare"),
            });
        };
        if v.to_u64() != Some(1) || name.is_empty() {
            return Err(PluginError::BadDeclare {
                message: String::from("declare requires v == 1 and non-empty name"),
            });
        }
        if !opens.is_empty() || !wraps.is_empty() {
            return Err(PluginError::BadDeclare {
                message: String::from(
                    "T4a scenario hook supports fills only (opens/wraps must be empty)",
                ),
            });
        }
        for cap in capabilities {
            if !granted_capabilities.contains(&cap) {
                return Err(PluginError::BadDeclare {
                    message: format!("capability {cap:?} is not granted"),
                });
            }
        }
        let CollectedFills {
            fills,
            evaluator_fills,
            upcaster_fills,
            runner_fills,
            world_fills,
        } = collect_fills(&fills, expected_namespace)?;
        Ok(Self {
            namespace: expected_namespace.clone(),
            name,
            fills,
            evaluator_fills,
            upcaster_fills,
            runner_fills,
            world_fills,
        })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    #[must_use]
    pub const fn fills(&self) -> &BTreeSet<ExtensionPoint> {
        &self.fills
    }

    #[must_use]
    pub const fn evaluator_fills(&self) -> &BTreeSet<PluginEvaluatorId> {
        &self.evaluator_fills
    }

    #[must_use]
    pub const fn upcaster_fills(&self) -> &BTreeSet<UpcasterId> {
        &self.upcaster_fills
    }

    #[must_use]
    pub const fn runner_fills(&self) -> &BTreeSet<RunnerOp> {
        &self.runner_fills
    }

    #[must_use]
    pub fn has_all_runner_fills(&self) -> bool {
        self.runner_fills.contains(&RunnerOp::Wake)
            && self.runner_fills.contains(&RunnerOp::Poll)
            && self.runner_fills.contains(&RunnerOp::End)
    }

    #[must_use]
    pub fn fills_world_point(&self, point: &str) -> bool {
        self.world_fills.contains(point)
    }

    pub fn begin_call(&self, id: String, point: ExtensionPoint) -> Result<ActiveCall, PluginError> {
        if !self.fills.contains(&point) {
            return Err(PluginError::UnregisteredPoint {
                point: point.to_string(),
                plugin: self.name.clone(),
            });
        }
        Ok(ActiveCall { id, point })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCall {
    id: String,
    point: ExtensionPoint,
}

impl ActiveCall {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub const fn point(&self) -> &ExtensionPoint {
        &self.point
    }

    pub fn accept_reply(
        self,
        frame: StdioFrame,
        step_index: StepIndex,
        input_digest: InputDigest,
    ) -> Result<ExtensionObservation, PluginError> {
        match frame {
            StdioFrame::Answer { id, value } => {
                if id != self.id {
                    return Err(PluginError::CallIdMismatch {
                        expected: self.id,
                        actual: id,
                    });
                }
                let entries = decode_extensions_object(&value)?;
                ExtensionObservation::new(step_index, self.point, input_digest, entries).map_err(
                    |err| PluginError::InvalidAnswer {
                        message: err.to_string(),
                    },
                )
            }
            StdioFrame::Error { id, code, message } => {
                if id != self.id {
                    return Err(PluginError::CallIdMismatch {
                        expected: self.id,
                        actual: id,
                    });
                }
                ExtensionObservation::new_error(step_index, self.point, input_digest, code, message)
                    .map_err(|err| PluginError::InvalidAnswer {
                        message: err.to_string(),
                    })
            }
            StdioFrame::Declare { .. } | StdioFrame::Call { .. } => {
                Err(PluginError::InvalidAnswer {
                    message: String::from("expected answer or error reply"),
                })
            }
        }
    }
}

fn decode_extensions_object(value: &Value) -> Result<BTreeMap<NamespacedName, Value>, PluginError> {
    let ext = value
        .as_object()
        .and_then(|obj| obj.get("extensions"))
        .and_then(Value::as_object)
        .ok_or_else(|| PluginError::InvalidAnswer {
            message: String::from("answer.value.extensions must be a JSON object"),
        })?;
    let mut entries = BTreeMap::new();
    for (raw_key, val) in ext {
        let key = NamespacedName::new(raw_key).map_err(|err| PluginError::InvalidAnswer {
            message: err.to_string(),
        })?;
        entries.insert(key, val.clone());
    }
    Ok(entries)
}

#[derive(Debug, Clone)]
pub struct PluginSet {
    process: Option<ProcessPower>,
    sources: BTreeMap<Namespace, PluginSource>,
    granted_capabilities: BTreeMap<Namespace, BTreeSet<String>>,
}

impl PluginSet {
    #[must_use]
    pub fn new(process: &ProcessPower, commands: BTreeMap<Namespace, AllowedCommand>) -> Self {
        let sources = commands
            .into_iter()
            .map(|(ns, cmd)| (ns, PluginSource::Command(cmd)))
            .collect();
        Self {
            process: Some(process.clone()),
            sources,
            granted_capabilities: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self {
            process: None,
            sources: BTreeMap::new(),
            granted_capabilities: BTreeMap::new(),
        }
    }

    fn admitted_declaration(&self, ns: &Namespace) -> Option<&StdioFrame> {
        match self.sources.get(ns)? {
            PluginSource::Module(factory) => factory.admitted_declaration(),
            PluginSource::Command(_) => None,
        }
    }

    fn validate_declaration(
        &self,
        ns: &Namespace,
        frame: StdioFrame,
    ) -> Result<DeclaredPlugin, PluginError> {
        if self
            .admitted_declaration(ns)
            .is_some_and(|admitted| admitted != &frame)
        {
            return Err(PluginError::BadDeclare {
                message: String::from(
                    "live module declaration differs from the admitted declaration",
                ),
            });
        }
        let empty = BTreeSet::new();
        let granted = self.granted_capabilities.get(ns).unwrap_or(&empty);
        DeclaredPlugin::from_declare(ns, granted, frame)
    }

    pub fn insert_module(&mut self, namespace: Namespace, factory: Arc<dyn TransportFactory>) {
        self.sources
            .insert(namespace, PluginSource::Module(factory));
    }

    pub fn insert_module_with_capabilities(
        &mut self,
        namespace: Namespace,
        factory: Arc<dyn TransportFactory>,
        capabilities: BTreeSet<String>,
    ) {
        self.granted_capabilities
            .insert(namespace.clone(), capabilities);
        self.sources
            .insert(namespace, PluginSource::Module(factory));
    }

    #[must_use]
    pub fn contains_namespace(&self, namespace: &Namespace) -> bool {
        self.sources.contains_key(namespace)
    }

    #[must_use]
    pub fn namespaces(&self) -> BTreeSet<Namespace> {
        self.sources.keys().cloned().collect()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

pub(super) struct LivePlugin {
    pub(super) declared: DeclaredPlugin,
    pub(super) transport: Box<dyn PluginTransport>,
    pub(super) next_call_id: u64,
}

#[derive(Debug)]
pub struct PluginHost {
    set: Option<PluginSet>,
    live: BTreeMap<Namespace, LivePlugin>,
    call_timeout: Duration,
}

impl fmt::Debug for LivePlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LivePlugin")
            .field("declared", &self.declared)
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    #[must_use]
    pub fn new(set: Option<&PluginSet>) -> Self {
        Self {
            set: set.cloned(),
            live: BTreeMap::new(),
            call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }

    #[must_use]
    pub const fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    pub fn invoke(
        &mut self,
        step_index: StepIndex,
        point: ExtensionPoint,
        input: &Value,
        scenario_config: Option<&Value>,
    ) -> Result<(String, ExtensionObservation), PluginError> {
        let ns = point.namespace().clone();
        self.ensure_started(&ns)?;
        let call_timeout = self.call_timeout;
        let plugin = self
            .live
            .get_mut(&ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let call_id = format!("s-{}", plugin.next_call_id);
        plugin.next_call_id = plugin.next_call_id.saturating_add(1);
        let active = plugin.declared.begin_call(call_id, point)?;
        let digest = InputDigest::from_call(input, scenario_config).map_err(|err| {
            PluginError::Canonical {
                message: err.to_string(),
            }
        })?;
        let call_frame = build_call_frame(&active, step_index, input, scenario_config);
        let deadline = CallDeadline::start(call_timeout);
        let reply = plugin.transport.exchange(&call_frame, deadline)?;
        let name = plugin.declared.name().to_owned();
        let obs = active.accept_reply(reply, step_index, digest)?;
        Ok((name, obs))
    }

    pub fn check(
        &mut self,
        pinned: &PluginEvaluatorId,
        args: &Value,
    ) -> Result<CheckAnswer, PluginError> {
        let name = &pinned.current();
        let point = format!("evaluator:{name}");
        let filled = |declared: &DeclaredPlugin| declared.evaluator_fills().contains(name);
        let (id, reply) = self.call_fill(name.namespace(), (point, filled), args)?;
        decode_check_reply(&id, reply)
    }

    pub fn upcast(&mut self, upcaster: &UpcasterId, input: &Value) -> Result<DataMap, PluginError> {
        let point = format!("upcaster:{upcaster}");
        let filled = |declared: &DeclaredPlugin| declared.upcaster_fills().contains(upcaster);
        let (id, reply) = self.call_fill(&upcaster.namespace(), (point, filled), input)?;
        decode_upcast_reply(&id, reply)
    }

    fn call_fill(
        &mut self,
        ns: &Namespace,
        (point, filled): (String, impl Fn(&DeclaredPlugin) -> bool),
        args: &Value,
    ) -> Result<(String, StdioFrame), PluginError> {
        self.ensure_started(ns)?;
        let call_timeout = self.call_timeout;
        let plugin = self
            .live
            .get_mut(ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        if !filled(&plugin.declared) {
            return Err(PluginError::UnregisteredPoint {
                point,
                plugin: plugin.declared.name().to_owned(),
            });
        }
        let id = format!("s-{}", plugin.next_call_id);
        plugin.next_call_id = plugin.next_call_id.saturating_add(1);
        let call = StdioFrame::Call {
            id: id.clone(),
            point,
            args: Some(args.clone()),
            wrap: None,
        };
        let deadline = CallDeadline::start(call_timeout);
        let reply = plugin.transport.exchange(&call, deadline)?;
        Ok((id, reply))
    }

    pub fn declared(&mut self, ns: &Namespace) -> Result<&DeclaredPlugin, PluginError> {
        self.ensure_started(ns)?;
        self.live
            .get(ns)
            .map(|plugin| &plugin.declared)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })
    }

    pub fn call_hook(
        &mut self,
        hook: &NamespacedName,
        args: Value,
    ) -> Result<(String, StdioFrame), PluginError> {
        let ns = hook.namespace().clone();
        self.ensure_started(&ns)?;
        let call_timeout = self.call_timeout;
        let plugin = self
            .live
            .get_mut(&ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let id = format!("h-{}", plugin.next_call_id);
        plugin.next_call_id = plugin.next_call_id.saturating_add(1);
        let active = plugin
            .declared
            .begin_call(id, ExtensionPoint::Hook(hook.clone()))?;
        let call = StdioFrame::Call {
            id: active.id().to_owned(),
            point: active.point().to_string(),
            args: Some(args),
            wrap: None,
        };
        let deadline = CallDeadline::start(call_timeout);
        let reply = plugin.transport.exchange(&call, deadline)?;
        Ok((active.id().to_owned(), reply))
    }

    pub fn fills_world_point(&mut self, point: &str) -> Result<bool, PluginError> {
        match self.find_world_filler(point) {
            Ok(_) => Ok(true),
            Err(PluginError::UnregisteredPoint { .. }) => Ok(false),
            Err(err) => Err(err),
        }
    }

    pub fn call_world(&mut self, point: &str, args: Value) -> Result<Value, PluginError> {
        self.call_world_with_view(point, args, None)
    }

    pub fn call_world_with_view(
        &mut self,
        point: &str,
        args: Value,
        view: Option<CallReadView>,
    ) -> Result<Value, PluginError> {
        let ns = self.find_world_filler(point)?;
        let call_timeout = self.call_timeout;
        let plugin = self
            .live
            .get_mut(&ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let id = format!("w-{}", plugin.next_call_id);
        plugin.next_call_id = plugin.next_call_id.saturating_add(1);
        let call = StdioFrame::Call {
            id: id.clone(),
            point: point.to_owned(),
            args: Some(args),
            wrap: None,
        };
        let deadline = CallDeadline::start(call_timeout);
        if view.is_some() {
            plugin.transport.set_read_view(view);
        }
        let reply = plugin.transport.exchange(&call, deadline);
        plugin.transport.set_read_view(None);
        decode_world_reply(&id, reply?, plugin.transport.refused_by())
    }

    fn find_world_filler(&mut self, point: &str) -> Result<Namespace, PluginError> {
        if let Some((ns, _)) = self
            .live
            .iter()
            .find(|(_, live)| live.declared.fills_world_point(point))
        {
            return Ok(ns.clone());
        }
        let namespaces: Vec<Namespace> = self
            .set
            .as_ref()
            .map_or_else(Vec::new, |set| set.sources.keys().cloned().collect());
        for ns in namespaces {
            self.ensure_started(&ns)?;
            if self
                .live
                .get(&ns)
                .is_some_and(|live| live.declared.fills_world_point(point))
            {
                return Ok(ns);
            }
        }
        Err(PluginError::UnregisteredPoint {
            point: point.to_owned(),
            plugin: String::from("installation"),
        })
    }

    pub fn shutdown(&mut self) -> Result<(), PluginError> {
        let mut first_err: Option<PluginError> = None;
        for (_, live) in mem::take(&mut self.live) {
            if let Err(err) = live.transport.shutdown()
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn ensure_started(&mut self, ns: &Namespace) -> Result<(), PluginError> {
        if self.live.contains_key(ns) {
            return Ok(());
        }
        let set = self
            .set
            .as_ref()
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let source = set
            .sources
            .get(ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let startup = CallDeadline::start(self.call_timeout);
        let mut transport: Box<dyn PluginTransport> = match source {
            PluginSource::Command(cmd) => {
                let process = set
                    .process
                    .as_ref()
                    .ok_or_else(|| PluginError::NotConfigured {
                        namespace: ns.as_str().to_owned(),
                    })?;
                Box::new(StdioTransport::spawn(process, cmd)?)
            }
            PluginSource::Module(factory) => factory.open(startup)?,
        };
        let frame = transport.declare(startup)?;
        let declared = set.validate_declaration(ns, frame)?;
        self.live.insert(
            ns.clone(),
            LivePlugin {
                declared,
                transport,
                next_call_id: 1,
            },
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckAnswer {
    pub holds: bool,
    pub evidence: Option<NonEmptyString>,
}

fn decode_upcast_reply(call_id: &str, frame: StdioFrame) -> Result<DataMap, PluginError> {
    let value = answer_value(call_id, frame)?;
    let data = (value.as_object())
        .filter(|obj| obj.len() == 1)
        .and_then(|obj| obj.get("data"))
        .filter(|data| data.is_object())
        .ok_or_else(|| PluginError::InvalidAnswer {
            message: String::from("an upcaster answers { data: object }"),
        })?;
    let exact = parse_exact_json(&data.to_string()).map_err(|err| PluginError::InvalidAnswer {
        message: err.to_string(),
    })?;
    exact
        .as_object()
        .cloned()
        .ok_or_else(|| PluginError::InvalidAnswer {
            message: String::from("an upcaster answers { data: object }"),
        })
}

fn decode_check_reply(call_id: &str, frame: StdioFrame) -> Result<CheckAnswer, PluginError> {
    let value = answer_value(call_id, frame)?;
    decode_check_answer(&value).map_err(|message| PluginError::InvalidAnswer { message })
}

fn answer_value(call_id: &str, frame: StdioFrame) -> Result<Value, PluginError> {
    let invalid = |message: &str| PluginError::InvalidAnswer {
        message: message.to_owned(),
    };
    let (id, value) = match frame {
        StdioFrame::Answer { id, value } => (id, value),
        StdioFrame::Error { id, code, message } if id == call_id => {
            return Err(PluginError::Reported { code, message });
        }
        StdioFrame::Error { id, .. } => {
            return Err(PluginError::CallIdMismatch {
                expected: call_id.to_owned(),
                actual: id,
            });
        }
        StdioFrame::Declare { .. } | StdioFrame::Call { .. } => {
            return Err(invalid("expected answer or error reply"));
        }
    };
    if id != call_id {
        return Err(PluginError::CallIdMismatch {
            expected: call_id.to_owned(),
            actual: id,
        });
    }
    Ok(value)
}

fn decode_world_reply(
    id: &str,
    reply: StdioFrame,
    refused_by: Option<&'static str>,
) -> Result<Value, PluginError> {
    match reply {
        StdioFrame::Answer { id: rid, value } if rid == id => Ok(value),
        StdioFrame::Error {
            id: rid,
            code,
            message,
        } if rid == id => Err(match refused_by {
            Some(by) => PluginError::Refused { by, code, message },
            None => PluginError::Reported { code, message },
        }),
        StdioFrame::Answer { id: actual, .. } | StdioFrame::Error { id: actual, .. } => {
            Err(PluginError::CallIdMismatch {
                expected: id.to_owned(),
                actual,
            })
        }
        StdioFrame::Declare { .. } | StdioFrame::Call { .. } => Err(PluginError::InvalidAnswer {
            message: String::from("expected answer or error reply"),
        }),
    }
}

const _: fn() = || {
    const fn assert_send<T: Send>() {}
    const fn assert_sync<T: Sync>() {}
    const fn assert_unwind_safe<T: UnwindSafe>() {}
    const fn assert_ref_unwind_safe<T: RefUnwindSafe>() {}
    assert_send::<PluginSet>();
    assert_sync::<PluginSet>();
    assert_unwind_safe::<PluginSet>();
    assert_ref_unwind_safe::<PluginSet>();
    assert_send::<PluginHost>();
    assert_unwind_safe::<PluginHost>();
    assert_ref_unwind_safe::<PluginHost>();
};

fn build_call_frame(
    active: &ActiveCall,
    step_index: StepIndex,
    input: &Value,
    scenario_config: Option<&Value>,
) -> StdioFrame {
    let mut args = Map::new();
    args.insert(
        String::from("stepIndex"),
        Value::Number(step_index.as_u64().into()),
    );
    args.insert(String::from("input"), input.clone());
    args.insert(
        String::from("scenarioConfig"),
        scenario_config.cloned().unwrap_or(Value::Null),
    );
    StdioFrame::Call {
        id: active.id().to_owned(),
        point: active.point().to_string(),
        args: Some(Value::Object(args)),
        wrap: None,
    }
}
