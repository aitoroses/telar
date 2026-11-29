use telar_js::{JsError, JsPlugin, Limits, VerifiedModule};
use telar_powers::process::{CallDeadline, ProcessError};
use telar_scenario::plugin::{
    PluginError, PluginTransport, StdioFrame, TransportFactory, decode_wire_frame,
    encode_wire_frame,
};

#[derive(Debug, Clone)]
pub struct JsTransportFactory {
    module: VerifiedModule,
    limits: Limits,
}

impl JsTransportFactory {
    #[must_use]
    pub const fn new(module: VerifiedModule, limits: Limits) -> Self {
        Self { module, limits }
    }
}

impl TransportFactory for JsTransportFactory {
    fn open(&self, deadline: CallDeadline) -> Result<Box<dyn PluginTransport>, PluginError> {
        let plugin = JsPlugin::load(&self.module, self.limits, move || deadline.is_expired())
            .map_err(|err| map_js_error(err, deadline))?;
        Ok(Box::new(JsTransport { plugin }))
    }
}

#[derive(Debug)]
struct JsTransport {
    plugin: JsPlugin,
}

impl PluginTransport for JsTransport {
    fn declare(&mut self, deadline: CallDeadline) -> Result<StdioFrame, PluginError> {
        let line = self
            .plugin
            .declare_line(move || deadline.is_expired())
            .map_err(|err| map_js_error(err, deadline))?;
        decode_wire_frame(&line)
    }

    fn exchange(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        let wire = encode_wire_frame(call)?;
        let reply = self
            .plugin
            .call_line(&wire, move || deadline.is_expired())
            .map_err(|err| map_js_error(err, deadline))?;
        decode_wire_frame(&reply)
    }

    fn shutdown(self: Box<Self>) -> Result<(), PluginError> {
        Ok(())
    }
}

fn map_js_error(err: JsError, deadline: CallDeadline) -> PluginError {
    match err {
        JsError::TimedOut => PluginError::Process(ProcessError::TimedOut {
            timeout_ms: deadline.timeout_ms(),
            stderr: String::new(),
        }),
        JsError::Runtime { message } => PluginError::Reported {
            code: String::from("js_runtime"),
            message,
        },
        JsError::HashMismatch { .. }
        | JsError::InvalidUtf8 { .. }
        | JsError::MissingExport { .. }
        | JsError::InvalidReply { .. } => PluginError::InvalidAnswer {
            message: err.to_string(),
        },
    }
}
