use super::network_bridge::GrantedJsNetworkBridge;
use super::process_stub::StubProcess;
use super::read_bridge::GrantedReadBridge;
use super::sdk::sdk_js_modules;
use std::collections::BTreeSet;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use telar_core::protocol::RosterSpec;
use telar_js::plugin::{
    JsError, JsFilesBridge, JsHostPowers, JsNetworkBridge, JsPlugin, JsProcessBridge, JsReadBridge,
    Limits, VerifiedModule,
};
use telar_powers::process::{CallDeadline, ProcessError};
use telar_scenario::loader::{NetworkStub, ProcessStub};
use telar_scenario::plugin::{
    CallReadView, PluginError, PluginTransport, StdioFrame, TransportFactory, decode_wire_frame,
    encode_wire_frame,
};
use telar_std::host::{GrantedProcess, NamedBridge, WorldProcess, WorldRoots, exchange_granted};

struct JsWorld(Arc<dyn WorldProcess>);

impl JsProcessBridge for JsWorld {
    fn run_process(&self, request_json: &str) -> String {
        self.0.run_process(request_json)
    }

    fn roots(&self) -> String {
        self.0.roots()
    }
}

pub(super) fn js_process(world: Arc<dyn WorldProcess>) -> Arc<dyn JsProcessBridge> {
    Arc::new(JsWorld(world))
}

pub(super) fn installation_capabilities() -> BTreeSet<String> {
    BTreeSet::from([
        String::from("process"),
        String::from("files"),
        String::from("network"),
        String::from("read"),
    ])
}

#[derive(Default)]
pub(super) struct HostBridges {
    pub(super) process: Option<Arc<dyn JsProcessBridge>>,
    pub(super) files: Option<Arc<dyn JsFilesBridge>>,
    pub(super) network: Option<Arc<dyn JsNetworkBridge>>,
    pub(super) read: Option<Arc<dyn JsReadBridge>>,
}

const SCENARIO_CONFIG_DIR: &str = "/scenario/config";
const SCENARIO_ROOTS_DIR: &str = "/scenario/state/roots";
const SCENARIO_ARTIFACTS_DIR: &str = "/scenario/share/artifacts";

#[derive(Clone, Default)]
struct WorldBridges {
    process: Option<Arc<GrantedProcess<StubProcess>>>,
    network: Option<Arc<GrantedJsNetworkBridge>>,
    read: Option<Arc<GrantedReadBridge>>,
}

impl WorldBridges {
    fn open(roster: &RosterSpec, stubs: &WorldStubs) -> Self {
        Self {
            process: stubs.process.as_ref().map(|process| {
                let roots = WorldRoots {
                    config: PathBuf::from(SCENARIO_CONFIG_DIR),
                    granted: PathBuf::from(SCENARIO_ROOTS_DIR),
                    artifacts: PathBuf::from(SCENARIO_ARTIFACTS_DIR),
                };
                Arc::new(GrantedProcess::new(
                    roster.clone(),
                    roots,
                    StubProcess(process.clone()),
                ))
            }),
            network: (!stubs.network.is_empty()).then(|| {
                Arc::new(GrantedJsNetworkBridge::new_stub(
                    roster.clone(),
                    stubs.network.clone(),
                ))
            }),
            read: Some(Arc::new(GrantedReadBridge::new_scenario(roster.clone()))),
        }
    }

    fn named(&self) -> Vec<NamedBridge<'_>> {
        let mut named: Vec<NamedBridge<'_>> = Vec::new();
        if let Some(process) = &self.process {
            named.push(("world.process", process.as_ref()));
        }
        if let Some(network) = &self.network {
            named.push(("world.network", network.as_ref()));
        }
        if let Some(read) = &self.read {
            named.push(("world.read", read.as_ref()));
        }
        named
    }

    fn host_bridges(&self) -> HostBridges {
        HostBridges {
            process: self.process.clone().map(|process| {
                let world: Arc<dyn WorldProcess> = process;
                js_process(world)
            }),
            files: None,
            network: self.network.clone().map(|network| {
                let bridge: Arc<dyn JsNetworkBridge> = network;
                bridge
            }),
            read: self.read.clone().map(|read| {
                let bridge: Arc<dyn JsReadBridge> = read;
                bridge
            }),
        }
    }
}

pub(super) struct JsTransport {
    plugin: JsPlugin,
    declaration: StdioFrame,
    world: AssertUnwindSafe<WorldBridges>,
    refused_by: Option<&'static str>,
}

impl JsTransport {
    pub(super) fn open(
        module: &VerifiedModule,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        Self::open_with_powers(module, HostBridges::default(), deadline)
    }

    fn open_with_world_stubs(
        module: &VerifiedModule,
        world: WorldBridges,
        deadline: CallDeadline,
    ) -> Result<Self, PluginError> {
        let mut transport = Self::open_with_powers(module, world.host_bridges(), deadline)?;
        transport.world = AssertUnwindSafe(world);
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
            files_bridge: bridges.files,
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
            world: AssertUnwindSafe(WorldBridges::default()),
            refused_by: None,
        })
    }

    pub(super) const fn declaration(&self) -> &StdioFrame {
        &self.declaration
    }

    pub(super) fn run_gc(&self) {
        self.plugin.run_gc();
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
        self.refused_by = None;
        let world = self.world.0.clone();
        let named = world.named();
        let (
            StdioFrame::Call {
                point,
                args: Some(args),
                ..
            },
            false,
        ) = (call, named.is_empty())
        else {
            let reply = self.exchange_line(call, deadline);
            if let Some(read) = &world.read {
                read.clear_call();
            }
            return reply;
        };
        let granted = exchange_granted(&named, point, args.clone(), |_| {
            self.exchange_line(call, deadline)
        });
        if let Some(read) = &world.read {
            read.clear_call();
        }
        let refused = match &granted.reply {
            Ok(StdioFrame::Error { code, message, .. }) => granted
                .refusal_for(code, message)
                .map(|(by, refusal)| (by, refusal.message().to_owned())),
            Ok(_) | Err(_) => None,
        };
        let mut decoded = granted.reply?;
        if let (Some((by, refused)), StdioFrame::Error { message, .. }) = (refused, &mut decoded) {
            *message = refused;
            self.refused_by = Some(by);
        }
        Ok(decoded)
    }

    fn shutdown(self: Box<Self>) -> Result<(), PluginError> {
        Ok(())
    }

    fn refused_by(&self) -> Option<&'static str> {
        self.refused_by
    }

    fn set_read_view(&mut self, view: Option<CallReadView>) {
        if let Some(read) = &self.world.0.read {
            read.set_call_view(view);
        }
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

pub(super) struct WorldStubs {
    pub(super) network: Vec<NetworkStub>,
    pub(super) process: Option<Vec<ProcessStub>>,
}

struct StubWorld {
    roster: RosterSpec,
    stubs: WorldStubs,
}

pub(super) struct JsFactory {
    module: VerifiedModule,
    first: Mutex<Option<JsTransport>>,
    stub_world: Option<StubWorld>,
}

impl JsFactory {
    pub(super) const fn new(module: VerifiedModule, first: JsTransport) -> Self {
        Self {
            module,
            first: Mutex::new(Some(first)),
            stub_world: None,
        }
    }

    pub(super) const fn with_world_stubs(
        module: VerifiedModule,
        roster: RosterSpec,
        stubs: WorldStubs,
    ) -> Self {
        Self {
            module,
            first: Mutex::new(None),
            stub_world: Some(StubWorld { roster, stubs }),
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
        let transport = match (first, &self.stub_world) {
            (Some(transport), _) => transport,
            (None, Some(stub)) => {
                let world = WorldBridges::open(&stub.roster, &stub.stubs);
                JsTransport::open_with_world_stubs(&self.module, world, deadline)?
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
