mod codec;
mod send_hook;

pub use self::codec::{
    OpenDecl, StdioFrame, decode_wire_frame, encode_wire_frame, stdio_schema_value,
};
pub use self::send_hook::StdioSendGate;

use core::fmt;
use core::time::Duration;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::{Namespace, NamespacedName};
use telar_core::trail::{ExtensionObservation, ExtensionPoint, InputDigest, StepIndex};
use telar_core::world::AllowedCommand;
use telar_powers::process::{
    CallDeadline, DEFAULT_CALL_TIMEOUT, GrantedStdioProcess, ProcessError, ProcessPower,
};

const MAX_CALLBACKS_PER_CALL: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    WireSchema { message: String },
    BadDeclare { message: String },
    UnregisteredPoint { point: String, plugin: String },
    CallIdMismatch { expected: String, actual: String },
    InvalidAnswer { message: String },
    Process(ProcessError),
    PrematureEof { stderr: String },
    CallbackLimit { point: String },
    NotConfigured { namespace: String },
    Canonical { message: String },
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
        }
    }
}

impl From<ProcessError> for PluginError {
    fn from(value: ProcessError) -> Self {
        Self::Process(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredPlugin {
    namespace: Namespace,
    name: String,
    fills: BTreeSet<ExtensionPoint>,
}

impl DeclaredPlugin {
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
        let mut parsed_fills = BTreeSet::new();
        for raw_point in fills {
            let point =
                ExtensionPoint::parse(&raw_point).map_err(|err| PluginError::BadDeclare {
                    message: err.to_string(),
                })?;
            if point.namespace() != expected_namespace {
                return Err(PluginError::BadDeclare {
                    message: format!("fill {point} outside granted namespace {expected_namespace}"),
                });
            }
            parsed_fills.insert(point);
        }
        Ok(Self {
            namespace: expected_namespace.clone(),
            name,
            fills: parsed_fills,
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
pub struct PluginSet<'a> {
    process: &'a ProcessPower,
    commands: BTreeMap<Namespace, AllowedCommand>,
}

impl<'a> PluginSet<'a> {
    #[must_use]
    pub const fn new(
        process: &'a ProcessPower,
        commands: BTreeMap<Namespace, AllowedCommand>,
    ) -> Self {
        Self { process, commands }
    }

    #[must_use]
    pub fn namespaces(&self) -> BTreeSet<Namespace> {
        self.commands.keys().cloned().collect()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    #[must_use]
    pub fn command_for(&self, namespace: &Namespace) -> Option<(ProcessPower, AllowedCommand)> {
        self.commands
            .get(namespace)
            .cloned()
            .map(|cmd| (self.process.clone(), cmd))
    }
}

pub(super) struct LivePlugin {
    pub(super) declared: DeclaredPlugin,
    pub(super) process: GrantedStdioProcess,
    pub(super) next_call_id: u64,
}

#[derive(Debug)]
pub struct PluginHost<'a> {
    set: Option<&'a PluginSet<'a>>,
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

impl<'a> PluginHost<'a> {
    #[must_use]
    pub const fn new(set: Option<&'a PluginSet<'a>>) -> Self {
        Self {
            set,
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
        plugin
            .process
            .write_line_before(&encode_wire_frame(&call_frame)?, deadline)?;
        let reply = read_reply_handling_callbacks(&mut plugin.process, active.point(), deadline)?;
        let name = plugin.declared.name().to_owned();
        let obs = active.accept_reply(reply, step_index, digest)?;
        Ok((name, obs))
    }

    pub fn shutdown(self) -> Result<(), PluginError> {
        let mut first_err: Option<PluginError> = None;
        for (_, live) in self.live {
            let err = match live.process.close_stdin_and_wait() {
                Ok(shutdown) => check_trailing_stdout(shutdown.trailing_stdout()),
                Err(err) => Some(PluginError::Process(err)),
            };
            if first_err.is_none() {
                first_err = err;
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    fn ensure_started(&mut self, ns: &Namespace) -> Result<(), PluginError> {
        if self.live.contains_key(ns) {
            return Ok(());
        }
        let set = self.set.ok_or_else(|| PluginError::NotConfigured {
            namespace: ns.as_str().to_owned(),
        })?;
        let cmd = set
            .commands
            .get(ns)
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: ns.as_str().to_owned(),
            })?;
        let mut proc_handle = set.process.spawn_stdio(cmd.executable(), cmd.args())?;
        let first_line = proc_handle
            .read_line()?
            .ok_or_else(|| PluginError::PrematureEof {
                stderr: proc_handle.stderr_output().to_owned(),
            })?;
        let frame = decode_wire_frame(&first_line)?;
        let declared = DeclaredPlugin::from_declare(ns, &BTreeSet::new(), frame)?;
        self.live.insert(
            ns.clone(),
            LivePlugin {
                declared,
                process: proc_handle,
                next_call_id: 1,
            },
        );
        Ok(())
    }
}

pub(super) fn check_trailing_stdout(lines: &[String]) -> Option<PluginError> {
    let mut first_err = None;
    for line in lines {
        let err = match decode_wire_frame(line) {
            Err(wire_err) => wire_err,
            Ok(_) => PluginError::InvalidAnswer {
                message: String::from(
                    "unexpected trailing frame after shutdown with no active call",
                ),
            },
        };
        if first_err.is_none() {
            first_err = Some(err);
        }
    }
    first_err
}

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

pub(super) fn read_reply_handling_callbacks(
    proc_handle: &mut GrantedStdioProcess,
    active_point: &ExtensionPoint,
    deadline: CallDeadline,
) -> Result<StdioFrame, PluginError> {
    for _ in 0..MAX_CALLBACKS_PER_CALL {
        let line =
            proc_handle
                .read_line_before(deadline)?
                .ok_or_else(|| PluginError::PrematureEof {
                    stderr: proc_handle.stderr_output().to_owned(),
                })?;
        let frame = decode_wire_frame(&line)?;
        match frame {
            StdioFrame::Call {
                id, point, wrap, ..
            } => {
                let err_frame = callback_refusal(id, &point, wrap);
                proc_handle.write_line_before(&encode_wire_frame(&err_frame)?, deadline)?;
            }
            other @ (StdioFrame::Answer { .. }
            | StdioFrame::Error { .. }
            | StdioFrame::Declare { .. }) => return Ok(other),
        }
    }
    Err(PluginError::CallbackLimit {
        point: active_point.to_string(),
    })
}

fn callback_refusal(id: String, point: &str, wrap: Option<bool>) -> StdioFrame {
    if wrap == Some(true) {
        return StdioFrame::Error {
            id,
            code: String::from("unsupported_wrap"),
            message: String::from("wrap calls are not supported in scenario hook"),
        };
    }
    if point.starts_with("cap:") {
        return StdioFrame::Error {
            id,
            code: String::from("capability_refused"),
            message: format!("capability {point} is not granted"),
        };
    }
    StdioFrame::Error {
        id,
        code: String::from("unsupported_callback"),
        message: format!("callback {point} is not supported in scenario hook"),
    }
}
