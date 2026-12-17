use super::{PluginError, PluginHost, StdioFrame};
use core::cell::RefCell;
use std::rc::Rc;
use telar_core::case::ReadScope;
use telar_core::protocol::NamespacedName;
use telar_core::trail::ExtensionPoint;
use telar_core::world::{GateError, SendGate, SendInput, SendVerdict};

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
    hook: NamespacedName,
    host: Rc<RefCell<PluginHost>>,
}

fn fills_hook(
    host: &mut PluginHost,
    hook: &NamespacedName,
    point: &ExtensionPoint,
) -> Result<bool, PluginError> {
    let ns = hook.namespace();
    if let Some(plugin) = host.live.get(ns) {
        return Ok(plugin.declared.fills().contains(point));
    }
    if let Some(set) = &host.set
        && let Some(frame) = set.admitted_declaration(ns)
    {
        let declared = set.validate_declaration(ns, frame.clone())?;
        return Ok(declared.fills().contains(point));
    }
    Ok(host.declared(ns)?.fills().contains(point))
}

impl StdioSendGate {
    pub fn from_host(
        hook: NamespacedName,
        host: Rc<RefCell<PluginHost>>,
    ) -> Result<Self, GateError> {
        let prefix = format!(
            "hooks.send ({hook}) requires the {} plugin",
            hook.namespace().as_str()
        );
        let required = |detail: String| GateError::PluginRequired {
            message: format!("{prefix}: {detail}"),
        };
        let point = ExtensionPoint::Hook(hook.clone());
        let fills = match fills_hook(&mut host.borrow_mut(), &hook, &point) {
            Ok(fills) => fills,
            Err(PluginError::NotConfigured { .. }) => {
                return Err(required(String::from("no plugin is configured for it")));
            }
            Err(err) => {
                return Err(GateError::Failed {
                    message: err.to_string(),
                });
            }
        };
        if !fills {
            return Err(required(format!("the plugin does not fill {point}")));
        }
        Ok(Self { hook, host })
    }
}

impl SendGate for StdioSendGate {
    fn decide(
        &mut self,
        input: &SendInput,
        _read: &ReadScope<'_>,
    ) -> Result<SendVerdict, GateError> {
        let (id, reply) = self
            .host
            .borrow_mut()
            .call_hook(&self.hook, input.to_hook_args())
            .map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
        decode_hook_reply(&id, reply)
    }
}
