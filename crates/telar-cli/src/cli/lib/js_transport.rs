use super::sdk::sdk_js_modules;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use telar_js::plugin::{JsError, JsHostPowers, JsPlugin, JsProcessBridge, Limits, VerifiedModule};
use telar_powers::process::{CallDeadline, ProcessError};
use telar_scenario::plugin::{
    PluginError, PluginTransport, StdioFrame, TransportFactory, decode_wire_frame,
    encode_wire_frame,
};
use telar_std::host::WorldProcess;

pub(super) fn installation_capabilities() -> BTreeSet<String> {
    BTreeSet::from([String::from("process")])
}

struct JsWorld(Arc<dyn WorldProcess>);

impl JsProcessBridge for JsWorld {
    fn run_process(&self, request_json: &str) -> String {
        self.0.run_process(request_json)
    }

    fn roots(&self) -> String {
        self.0.roots()
    }
}

pub(super) struct JsTransport {
    plugin: JsPlugin,
    declaration: StdioFrame,
}

impl JsTransport {
    pub(super) fn open(
        module: &VerifiedModule,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        Self::open_with_process(module, None, deadline)
    }

    pub(super) fn open_with_process(
        module: &VerifiedModule,
        process: Option<Arc<dyn WorldProcess>>,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        let startup_error = |err| {
            js_error(&err, deadline, |message| PluginError::BadDeclare {
                message,
            })
        };
        let sdk = sdk_js_modules().map_err(|message| PluginError::BadDeclare { message })?;
        let host = JsHostPowers {
            allowed_capabilities: installation_capabilities(),
            process_bridge: process.map(|world| {
                let bridge: Arc<dyn JsProcessBridge> = Arc::new(JsWorld(world));
                bridge
            }),
        };
        let mut plugin =
            JsPlugin::load_with_host(module, sdk, host, Limits::standard(), move || {
                deadline.is_expired()
            })
            .map_err(startup_error)?;
        let declaration = decode_wire_frame(&plugin.declare_line().map_err(startup_error)?)?;
        Ok(Self {
            plugin,
            declaration,
        })
    }

    pub(super) const fn declaration(&self) -> &StdioFrame {
        &self.declaration
    }
}

impl PluginTransport for JsTransport {
    fn declare(&mut self, deadline: CallDeadline) -> Result<StdioFrame, PluginError> {
        if deadline.is_expired() {
            return Err(timeout(deadline));
        }
        Ok(self.declaration.clone())
    }

    fn exchange(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        let reply = self
            .plugin
            .call_line(&encode_wire_frame(call)?, move || deadline.is_expired())
            .map_err(|err| {
                js_error(&err, deadline, |message| PluginError::InvalidAnswer {
                    message,
                })
            })?;
        decode_wire_frame(&reply)
    }

    fn shutdown(self: Box<Self>) -> Result<(), PluginError> {
        Ok(())
    }
}

fn js_error(
    error: &JsError,
    deadline: CallDeadline,
    other: impl FnOnce(String) -> PluginError,
) -> PluginError {
    if *error == JsError::TimedOut {
        timeout(deadline)
    } else {
        other(error.to_string())
    }
}

fn timeout(deadline: CallDeadline) -> PluginError {
    PluginError::Process(ProcessError::TimedOut {
        timeout_ms: deadline.timeout_ms(),
        stderr: String::new(),
    })
}

pub(super) struct JsFactory {
    module: VerifiedModule,
    first: Mutex<Option<JsTransport>>,
}

impl JsFactory {
    pub(super) const fn new(module: VerifiedModule, first: JsTransport) -> Self {
        Self {
            module,
            first: Mutex::new(Some(first)),
        }
    }
}

impl TransportFactory for JsFactory {
    fn open(
        &self,
        deadline: CallDeadline,
        process: Option<Arc<dyn WorldProcess>>,
    ) -> Result<Box<dyn PluginTransport>, PluginError> {
        if process.is_some() {
            return Ok(Box::new(JsTransport::open_with_process(
                &self.module,
                process,
                deadline,
            )?));
        }
        let first = self
            .first
            .lock()
            .map_err(|err| PluginError::BadDeclare {
                message: err.to_string(),
            })?
            .take();
        let transport = match first {
            Some(transport) => transport,
            None => JsTransport::open(&self.module, deadline)?,
        };
        Ok(Box::new(transport))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::time::Duration;
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};

    fn module(source: &str) -> VerifiedModule {
        let hash = Sha256Hex::new(sha256_bytes_hex(source.as_bytes())).unwrap();
        VerifiedModule::from_bytes(source.as_bytes(), &hash).unwrap()
    }

    #[test]
    fn startup_and_declare_share_the_timeout() {
        for source in [
            "for (;;) {} export const declare = {}; export function call(f) { return f; }",
            "export const declare = { toJSON() { for (;;) {} } }; export function call(f) { return f; }",
        ] {
            let module = module(source);
            let deadline = CallDeadline::start(Duration::from_millis(20));
            assert!(matches!(
                JsTransport::open(&module, deadline),
                Err(PluginError::Process(ProcessError::TimedOut {
                    timeout_ms: 20,
                    ..
                }))
            ));
        }
    }

    #[test]
    fn call_uses_its_own_timeout() {
        let module = module(
            r#"export const declare = { type: "declare", v: 1, name: "score", capabilities: [], opens: [], fills: ["input:score.run"], wraps: [] };
            export function call() { for (;;) {} }"#,
        );
        let mut transport = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
        let call =
            decode_wire_frame(r#"{"type":"call","id":"one","point":"input:score.run"}"#).unwrap();
        let deadline = CallDeadline::start(Duration::from_millis(20));
        assert!(matches!(
            transport.exchange(&call, deadline),
            Err(PluginError::Process(ProcessError::TimedOut {
                timeout_ms: 20,
                ..
            }))
        ));
    }
}
