use super::{
    DeclaredPlugin, LivePlugin, PluginError, PluginSet, StdioFrame, check_trailing_stdout,
    decode_wire_frame, encode_wire_frame, read_reply_handling_callbacks,
};
use core::cell::RefCell;
use core::time::Duration;
use std::collections::BTreeSet;
use std::rc::Rc;
use telar_core::protocol::NamespacedName;
use telar_core::trail::ExtensionPoint;
use telar_core::world::{AllowedCommand, GateError, SendGate, SendInput, SendVerdict};
use telar_powers::process::{CallDeadline, DEFAULT_CALL_TIMEOUT, ProcessPower};

#[derive(Debug)]
struct SendHookInner {
    hook: NamespacedName,
    process: ProcessPower,
    command: AllowedCommand,
    live: Option<LivePlugin>,
    call_timeout: Duration,
}

impl SendHookInner {
    fn ensure_started(&mut self) -> Result<&mut LivePlugin, PluginError> {
        if self.live.is_none() {
            let mut proc_handle = self
                .process
                .spawn_stdio(self.command.executable(), self.command.args())?;
            let first_line = proc_handle
                .read_line()?
                .ok_or_else(|| PluginError::PrematureEof {
                    stderr: proc_handle.stderr_output().to_owned(),
                })?;
            let frame = decode_wire_frame(&first_line)?;
            let declared =
                DeclaredPlugin::from_declare(self.hook.namespace(), &BTreeSet::new(), frame)?;
            self.live = Some(LivePlugin {
                declared,
                process: proc_handle,
                next_call_id: 1,
            });
        }
        self.live
            .as_mut()
            .ok_or_else(|| PluginError::NotConfigured {
                namespace: self.hook.namespace().as_str().to_owned(),
            })
    }

    fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
        let hook = self.hook.clone();
        let timeout = self.call_timeout;
        let plugin = self.ensure_started().map_err(|err| GateError::Failed {
            message: err.to_string(),
        })?;
        let call_id = format!("h-{}", plugin.next_call_id);
        plugin.next_call_id = plugin.next_call_id.saturating_add(1);
        let point = ExtensionPoint::Hook(hook);
        let active =
            plugin
                .declared
                .begin_call(call_id, point)
                .map_err(|err| GateError::Failed {
                    message: err.to_string(),
                })?;
        let call_frame = StdioFrame::Call {
            id: active.id().to_owned(),
            point: active.point().to_string(),
            args: Some(input.to_hook_args()),
            wrap: None,
        };
        let deadline = CallDeadline::start(timeout);
        let encoded = encode_wire_frame(&call_frame).map_err(|err| GateError::Failed {
            message: err.to_string(),
        })?;
        plugin
            .process
            .write_line_before(&encoded, deadline)
            .map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
        let reply = read_reply_handling_callbacks(&mut plugin.process, active.point(), deadline)
            .map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
        decode_hook_reply(active.id(), reply)
    }

    fn shutdown(&mut self) -> Result<(), PluginError> {
        let Some(live) = self.live.take() else {
            return Ok(());
        };
        let shutdown = live.process.close_stdin_and_wait()?;
        if let Some(err) = check_trailing_stdout(shutdown.trailing_stdout()) {
            return Err(err);
        }
        Ok(())
    }
}

fn decode_hook_reply(expected_id: &str, frame: StdioFrame) -> Result<SendVerdict, GateError> {
    match frame {
        StdioFrame::Answer { id, value } => {
            if id != expected_id {
                return Err(GateError::MalformedVerdict {
                    message: format!("call id mismatch: expected {expected_id}, got {id}"),
                });
            }
            SendVerdict::from_wire_value(&value)
        }
        StdioFrame::Error { id, code, message } => {
            if id != expected_id {
                return Err(GateError::MalformedVerdict {
                    message: format!("call id mismatch: expected {expected_id}, got {id}"),
                });
            }
            Err(GateError::Failed {
                message: format!("send hook error {code}: {message}"),
            })
        }
        StdioFrame::Declare { .. } | StdioFrame::Call { .. } => Err(GateError::MalformedVerdict {
            message: String::from("expected answer or error frame from send hook"),
        }),
    }
}

#[derive(Debug, Clone)]
pub struct StdioSendGate {
    inner: Rc<RefCell<SendHookInner>>,
}

impl StdioSendGate {
    pub fn from_plugin_set(
        hook: NamespacedName,
        plugins: &PluginSet<'_>,
    ) -> Result<Self, GateError> {
        let prefix = format!(
            "hooks.send ({hook}) requires --plugin {}",
            hook.namespace().as_str()
        );
        let required = |detail: String| GateError::PluginRequired {
            message: format!("{prefix}: {detail}"),
        };
        let point = ExtensionPoint::Hook(hook.clone());
        let (process, command) = plugins
            .command_for(hook.namespace())
            .ok_or_else(|| required(String::from("no plugin is configured for it")))?;
        let mut inner = SendHookInner {
            hook,
            process,
            command,
            live: None,
            call_timeout: DEFAULT_CALL_TIMEOUT,
        };
        let fills = inner
            .ensure_started()
            .map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?
            .declared
            .fills()
            .contains(&point);
        if !fills {
            return Err(required(format!("the plugin does not fill {point}")));
        }
        Ok(Self {
            inner: Rc::new(RefCell::new(inner)),
        })
    }

    pub fn shutdown(&self) -> Result<(), PluginError> {
        self.inner.borrow_mut().shutdown()
    }
}

impl SendGate for StdioSendGate {
    fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
        self.inner.borrow_mut().decide(input)
    }
}
