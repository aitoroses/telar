use super::network_bridge::GrantedJsNetworkBridge;
use super::sdk::sdk_js_modules;
use std::collections::BTreeSet;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use telar_core::protocol::RosterSpec;
use telar_js::plugin::{
    JsError, JsHostPowers, JsNetworkBridge, JsPlugin, JsProcessBridge, JsReadBridge, Limits,
    VerifiedModule,
};
use telar_powers::process::{CallDeadline, ProcessError};
use telar_scenario::loader::NetworkStub;
use telar_scenario::plugin::{
    PluginError, PluginTransport, StdioFrame, TransportFactory, decode_wire_frame,
    encode_wire_frame,
};
use telar_std::host::{GrantedBridge, WorldProcess, exchange_granted};

struct JsWorld(Arc<dyn WorldProcess>);

impl JsProcessBridge for JsWorld {
    fn run_process(&self, request_json: &str) -> String {
        self.0.run_process(request_json)
    }
}

pub(super) fn js_process(world: Arc<dyn WorldProcess>) -> Arc<dyn JsProcessBridge> {
    Arc::new(JsWorld(world))
}

pub(super) fn installation_capabilities() -> BTreeSet<String> {
    BTreeSet::from([
        String::from("process"),
        String::from("network"),
        String::from("read"),
    ])
}

#[derive(Default)]
pub(super) struct HostBridges {
    pub(super) process: Option<Arc<dyn JsProcessBridge>>,
    pub(super) network: Option<Arc<dyn JsNetworkBridge>>,
    pub(super) read: Option<Arc<dyn JsReadBridge>>,
}

pub(super) struct JsTransport {
    plugin: JsPlugin,
    declaration: StdioFrame,
    network_bridge: AssertUnwindSafe<Option<Arc<GrantedJsNetworkBridge>>>,
}

impl JsTransport {
    pub(super) fn open(
        module: &VerifiedModule,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        Self::open_with_powers(module, HostBridges::default(), deadline)
    }

    pub(super) fn open_with_stub_network(
        module: &VerifiedModule,
        bridge: Arc<GrantedJsNetworkBridge>,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        let cloned = Arc::clone(&bridge);
        let dyn_bridge: Arc<dyn JsNetworkBridge> = cloned;
        let bridges = HostBridges {
            network: Some(dyn_bridge),
            ..HostBridges::default()
        };
        let mut transport = Self::open_with_powers(module, bridges, deadline)?;
        transport.network_bridge = AssertUnwindSafe(Some(bridge));
        Ok(transport)
    }

    pub(super) fn open_with_powers(
        module: &VerifiedModule,
        bridges: HostBridges,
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
            process_bridge: bridges.process,
            network_bridge: bridges.network,
            read_bridge: bridges.read,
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
            network_bridge: AssertUnwindSafe(None),
        })
    }

    pub(super) const fn declaration(&self) -> &StdioFrame {
        &self.declaration
    }

    fn exchange_line(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        let line = encode_wire_frame(call)?;
        let reply = self
            .plugin
            .call_line(&line, move || deadline.is_expired())
            .map_err(|err| {
                js_error(&err, deadline, |message| PluginError::InvalidAnswer {
                    message,
                })
            })?;
        decode_wire_frame(&reply)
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
        let (
            StdioFrame::Call {
                point,
                args: Some(args),
                ..
            },
            Some(bridge),
        ) = (call, self.network_bridge.0.as_ref())
        else {
            return self.exchange_line(call, deadline);
        };
        let bridge = Arc::clone(bridge);
        let bridges: [&dyn GrantedBridge; 1] = [bridge.as_ref()];
        let granted = exchange_granted(&bridges, point, args.clone(), |_| {
            self.exchange_line(call, deadline)
        });
        let refused = match &granted.reply {
            Ok(StdioFrame::Error { code, message, .. }) => granted
                .refusal_for(code, message)
                .map(|refusal| refusal.message().to_owned()),
            Ok(_) | Err(_) => None,
        };
        let mut decoded = granted.reply?;
        if let (Some(refused), StdioFrame::Error { message, .. }) = (refused, &mut decoded) {
            *message = refused;
        }
        Ok(decoded)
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

struct StubNetwork {
    roster: RosterSpec,
    stubs: Vec<NetworkStub>,
}

pub(super) struct JsFactory {
    module: VerifiedModule,
    first: Mutex<Option<JsTransport>>,
    stub_network: Option<StubNetwork>,
}

impl JsFactory {
    pub(super) const fn new(module: VerifiedModule, first: JsTransport) -> Self {
        Self {
            module,
            first: Mutex::new(Some(first)),
            stub_network: None,
        }
    }

    pub(super) const fn with_network_stub(
        module: VerifiedModule,
        roster: RosterSpec,
        stubs: Vec<NetworkStub>,
    ) -> Self {
        Self {
            module,
            first: Mutex::new(None),
            stub_network: Some(StubNetwork { roster, stubs }),
        }
    }
}

impl TransportFactory for JsFactory {
    fn open(&self, deadline: CallDeadline) -> Result<Box<dyn PluginTransport>, PluginError> {
        let first = self
            .first
            .lock()
            .map_err(|err| PluginError::BadDeclare {
                message: err.to_string(),
            })?
            .take();
        let transport = match (first, &self.stub_network) {
            (Some(transport), _) => transport,
            (None, Some(stub)) => {
                let bridge = Arc::new(GrantedJsNetworkBridge::new_stub(
                    stub.roster.clone(),
                    stub.stubs.clone(),
                ));
                JsTransport::open_with_stub_network(&self.module, bridge, deadline)?
            }
            (None, None) => JsTransport::open(&self.module, deadline)?,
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
