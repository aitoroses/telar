use super::network_bridge::GrantedJsNetworkBridge;
use super::process_stub::StubProcess;
use super::read_bridge::GrantedReadBridge;
use super::sdk::sdk_js_modules;
#[cfg(test)]
use core::cell::Cell;
use core::fmt;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use telar_core::protocol::RosterSpec;
use telar_js::plugin::{
    JsError, JsFilesBridge, JsHostPowers, JsNetworkBridge, JsPlugin, JsProcessBridge, JsReadBridge,
    Limits, RuntimeAllocator, VerifiedModule,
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
    reuses: u32,
    tainted: bool,
    last_wire_bytes: (usize, usize),
    allocator: RuntimeAllocator,
}

#[cfg(test)]
thread_local! {
    static DROP_REPLY_FAULTS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn fail_next_drop_replies_for_test(count: usize) {
    DROP_REPLY_FAULTS.with(|c| c.set(count));
}

#[cfg(test)]
fn take_drop_reply_fault(line: &str) -> bool {
    if !line.contains("\"phase\":\"drop\"") {
        return false;
    }
    DROP_REPLY_FAULTS.with(|c| {
        let n = c.get();
        if n > 0 {
            c.set(n.saturating_sub(1));
            true
        } else {
            false
        }
    })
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
        Self::open_with_powers_and_allocator(module, bridges, deadline, RuntimeAllocator::Default)
    }

    pub(super) fn open_with_powers_and_allocator(
        module: &VerifiedModule,
        bridges: HostBridges,
        deadline: CallDeadline,
        allocator: RuntimeAllocator,
    ) -> Result<Self, PluginError> {
        let startup_error = |err| {
            js_error(&err, deadline, |message| PluginError::BadDeclare {
                message,
            })
        };
        let sdk = if module.source().contains("telar/") {
            sdk_js_modules().map_err(|message| PluginError::BadDeclare { message })?
        } else {
            &[]
        };
        let host = JsHostPowers {
            allowed_capabilities: installation_capabilities(),
            process_bridge: bridges.process,
            files_bridge: bridges.files,
            network_bridge: bridges.network,
            read_bridge: bridges.read,
        };
        let mut plugin = JsPlugin::load_with_host_and_allocator(
            module,
            sdk,
            host,
            (Limits::standard(), allocator),
            move || deadline.is_expired(),
        )
        .map_err(startup_error)?;
        let declaration = decode_wire_frame(&plugin.declare_line().map_err(startup_error)?)?;
        #[cfg(test)]
        plugin
            .set_digest_observer(Some(Arc::new(
                super::conversation_budget::observe::record_js_source_digest,
            )))
            .map_err(startup_error)?;
        #[cfg(test)]
        plugin
            .set_stage_retained_observer(Some(Arc::new(
                super::conversation_budget::observe::record_stage_retained,
            )))
            .map_err(startup_error)?;
        Ok(Self {
            plugin,
            declaration,
            world: AssertUnwindSafe(WorldBridges::default()),
            refused_by: None,
            reuses: 0,
            tainted: false,
            last_wire_bytes: (0, 0),
            allocator,
        })
    }

    pub(super) const fn declaration(&self) -> &StdioFrame {
        &self.declaration
    }

    pub(super) fn run_gc(&self) {
        self.plugin.run_gc();
    }

    pub(super) fn memory_usage_bytes(&self) -> usize {
        self.plugin.memory_usage_bytes()
    }

    pub(super) const fn last_wire_bytes(&self) -> (usize, usize) {
        self.last_wire_bytes
    }

    pub(super) const fn is_tainted(&self) -> bool {
        self.tainted
    }

    pub(super) const fn mark_tainted(&mut self) {
        self.tainted = true;
    }

    pub(super) fn rebind_powers(&mut self, bridges: HostBridges) -> Result<(), PluginError> {
        let host = JsHostPowers {
            allowed_capabilities: installation_capabilities(),
            process_bridge: bridges.process,
            files_bridge: bridges.files,
            network_bridge: bridges.network,
            read_bridge: bridges.read,
        };
        self.plugin
            .rebind_host(host)
            .map_err(|err| PluginError::BadDeclare {
                message: err.to_string(),
            })?;
        self.world = AssertUnwindSafe(WorldBridges::default());
        self.refused_by = None;
        Ok(())
    }

    fn rebind_world(&mut self, world: WorldBridges) -> Result<(), PluginError> {
        self.rebind_powers(world.host_bridges())?;
        self.world = AssertUnwindSafe(world);
        Ok(())
    }

    fn exchange_line(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        self.last_wire_bytes = (0, 0);
        let line = encode_wire_frame(call)?;
        self.last_wire_bytes.0 = line.len();
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_req(line.len());
        let reply = self
            .plugin
            .call_line(&line, move || deadline.is_expired())
            .map_err(|err| {
                self.tainted = true;
                let err_bytes = err.to_string().len().max(1);
                self.last_wire_bytes.1 = err_bytes;
                #[cfg(test)]
                super::conversation_budget::observe::record_bridge_resp(err_bytes);
                js_error(&err, deadline, |message| PluginError::InvalidAnswer {
                    message,
                })
            })?;
        self.last_wire_bytes.1 = reply.len();
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_resp(reply.len());
        decode_wire_frame(&reply)
    }

    pub(super) fn exchange_bounded(
        &mut self,
        call: &StdioFrame,
        (max_req, max_resp): (usize, usize),
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        self.refused_by = None;
        self.last_wire_bytes = (0, 0);
        if taints_transport(call) {
            self.tainted = true;
        }
        let (req_bytes, encoded) = encode_wire_frame_bounded(call, max_req);
        self.last_wire_bytes.0 = req_bytes;
        #[cfg(test)]
        super::conversation_budget::observe::record_bridge_req(req_bytes);
        let line = encoded?;
        let (resp_bytes, raw) = self
            .plugin
            .call_line_bounded(&line, max_resp, move || deadline.is_expired());
        self.last_wire_bytes.1 = resp_bytes;
        #[cfg(test)]
        {
            let prod = self.plugin.last_bounded_production();
            super::conversation_budget::observe::record_bridge_resp(
                resp_bytes.max(prod.total_produced()),
            );
        }
        let convert = || {
            raw.map_err(|err| {
                self.tainted = true;
                bounded_failure(err, deadline)
            })
        };
        #[cfg(test)]
        let reply = super::conversation_reserve_test::measure_conversion(
            &line,
            self.plugin.last_bounded_production(),
            convert,
        )?;
        #[cfg(not(test))]
        let reply = convert()?;
        #[cfg(test)]
        if take_drop_reply_fault(&line) {
            return Err(PluginError::InvalidAnswer {
                message: String::from("simulated lost drop acknowledgement"),
            });
        }
        decode_wire_frame(&reply)
    }
}

struct CappedWrite {
    buf: Vec<u8>,
    cap: usize,
}

impl Write for CappedWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let rem = self.cap.saturating_sub(self.buf.len());
        if buf.len() > rem {
            if let Some(head) = buf.get(..rem) {
                self.buf.extend_from_slice(head);
            }
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "request exceeded bounded byte limit",
            ));
        }
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct CallWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    point: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<&'a serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wrap: Option<bool>,
}

fn bounded_failure(err: JsError, deadline: CallDeadline) -> PluginError {
    #[cfg(test)]
    super::conversation_reserve_test::discard_if_injected(&err);
    match err {
        JsError::TimedOut => timeout(deadline),
        JsError::Runtime { message }
        | JsError::InvalidReply { message }
        | JsError::InvalidDeclare { message }
        | JsError::InvalidUtf8 { message } => PluginError::InvalidAnswer { message },
        JsError::HashMismatch { .. } | JsError::MissingExport { .. } => {
            PluginError::InvalidAnswer {
                message: String::new(),
            }
        }
    }
}

fn encode_wire_frame_bounded(
    frame: &StdioFrame,
    max_bytes: usize,
) -> (usize, Result<String, PluginError>) {
    let wire = match frame {
        StdioFrame::Call {
            id,
            point,
            args,
            wrap,
        } => CallWire {
            kind: "call",
            id: id.as_str(),
            point: point.as_str(),
            args: args.as_ref(),
            wrap: *wrap,
        },
        StdioFrame::Declare { .. } | StdioFrame::Answer { .. } | StdioFrame::Error { .. } => {
            return (
                0,
                Err(PluginError::InvalidAnswer {
                    message: String::from("bounded encode only accepts call frames"),
                }),
            );
        }
    };
    let est = 64_usize
        .saturating_add(wire.id.len())
        .saturating_add(wire.point.len())
        .saturating_add(
            wire.args
                .map_or(0, super::conversation_history_stage::json_value_utf8_bytes),
        );
    let mut sink = CappedWrite {
        buf: Vec::with_capacity(est.min(max_bytes)),
        cap: max_bytes,
    };
    match serde_json::to_writer(&mut sink, &wire) {
        Ok(()) => {
            let written = sink.buf.len();
            let line = String::from_utf8(sink.buf).map_err(|err| PluginError::InvalidAnswer {
                message: err.to_string(),
            });
            (written, line)
        }
        Err(_) => (
            sink.buf.len(),
            Err(PluginError::InvalidAnswer {
                message: String::new(),
            }),
        ),
    }
}

fn taints_transport(call: &StdioFrame) -> bool {
    matches!(
        call,
        StdioFrame::Call { point, .. }
            if point.starts_with("input:") || point.starts_with("action:")
    )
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
        if taints_transport(call) {
            self.tainted = true;
        }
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

const POOL_GC_THRESHOLD_BYTES: usize = 32 * 1024 * 1024;
const POOL_GC_CHECK_INTERVAL: u32 = 32;
const POOL_MAX_IDLE: usize = 64;

pub(super) struct JsPool {
    module: VerifiedModule,
    idle: Mutex<Vec<JsTransport>>,
}

impl fmt::Debug for JsPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsPool").finish_non_exhaustive()
    }
}

impl JsPool {
    pub(super) const fn empty(module: VerifiedModule) -> Self {
        Self {
            module,
            idle: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn with_transport(module: VerifiedModule, transport: JsTransport) -> Self {
        Self {
            module,
            idle: Mutex::new(vec![transport]),
        }
    }

    pub(super) fn acquire_powers(
        &self,
        bridges: HostBridges,
        deadline: CallDeadline,
    ) -> Result<JsTransport, PluginError> {
        self.acquire_powers_with_allocator(bridges, deadline, RuntimeAllocator::Default)
    }

    pub(super) fn acquire_powers_with_allocator(
        &self,
        bridges: HostBridges,
        deadline: CallDeadline,
        allocator: RuntimeAllocator,
    ) -> Result<JsTransport, PluginError> {
        let mut idle = self.idle.lock().map_err(|err| PluginError::BadDeclare {
            message: err.to_string(),
        })?;
        let cached = match allocator {
            RuntimeAllocator::Default => idle.pop(),
            RuntimeAllocator::Rust => idle
                .iter()
                .rposition(|t| t.allocator == RuntimeAllocator::Rust)
                .map(|idx| idle.remove(idx)),
        };
        drop(idle);
        match cached {
            Some(mut transport) => {
                transport.rebind_powers(bridges)?;
                Ok(transport)
            }
            None => JsTransport::open_with_powers_and_allocator(
                &self.module,
                bridges,
                deadline,
                allocator,
            ),
        }
    }

    fn acquire_world(
        &self,
        world: WorldBridges,
        deadline: CallDeadline,
    ) -> Result<JsTransport, PluginError> {
        let cached = self
            .idle
            .lock()
            .map_err(|err| PluginError::BadDeclare {
                message: err.to_string(),
            })?
            .pop();
        match cached {
            Some(mut transport) => {
                transport.rebind_world(world)?;
                Ok(transport)
            }
            None => JsTransport::open_with_world_stubs(&self.module, world, deadline),
        }
    }

    pub(super) fn release(&self, mut transport: JsTransport) {
        if transport.tainted || transport.rebind_powers(HostBridges::default()).is_err() {
            return;
        }
        transport.reuses = transport.reuses.wrapping_add(1);
        if transport.reuses.is_multiple_of(POOL_GC_CHECK_INTERVAL)
            && transport.memory_usage_bytes() > POOL_GC_THRESHOLD_BYTES
        {
            transport.run_gc();
        }
        if let Ok(mut idle) = self.idle.lock()
            && idle.len() < POOL_MAX_IDLE
        {
            idle.push(transport);
        }
    }
}

struct PooledJsTransport {
    transport: Option<JsTransport>,
    pool: Arc<JsPool>,
}

impl Drop for PooledJsTransport {
    fn drop(&mut self) {
        if let Some(transport) = self.transport.take() {
            self.pool.release(transport);
        }
    }
}

impl PluginTransport for PooledJsTransport {
    fn declare(&mut self, deadline: CallDeadline) -> Result<StdioFrame, PluginError> {
        self.transport
            .as_mut()
            .ok_or_else(|| PluginError::BadDeclare {
                message: String::from("transport already shut down"),
            })?
            .declare(deadline)
    }

    fn exchange(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        self.transport
            .as_mut()
            .ok_or_else(|| PluginError::InvalidAnswer {
                message: String::from("transport already shut down"),
            })?
            .exchange(call, deadline)
    }

    fn shutdown(mut self: Box<Self>) -> Result<(), PluginError> {
        if let Some(transport) = self.transport.take() {
            self.pool.release(transport);
        }
        Ok(())
    }

    fn refused_by(&self) -> Option<&'static str> {
        self.transport
            .as_ref()
            .and_then(PluginTransport::refused_by)
    }

    fn set_read_view(&mut self, view: Option<CallReadView>) {
        if let Some(transport) = self.transport.as_mut() {
            transport.set_read_view(view);
        }
    }
}

pub(super) struct JsFactory {
    admitted: Option<StdioFrame>,
    pool: Arc<JsPool>,
    stub_world: Option<StubWorld>,
}

impl JsFactory {
    pub(super) fn lazy(module: VerifiedModule, admitted: Option<StdioFrame>) -> Self {
        Self {
            admitted,
            pool: Arc::new(JsPool::empty(module)),
            stub_world: None,
        }
    }

    pub(super) fn new(module: VerifiedModule, first: JsTransport) -> Self {
        Self {
            admitted: None,
            pool: Arc::new(JsPool::with_transport(module, first)),
            stub_world: None,
        }
    }

    pub(super) fn pool(&self) -> Arc<JsPool> {
        Arc::clone(&self.pool)
    }

    pub(super) const fn with_pool_and_stubs(
        pool: Arc<JsPool>,
        roster: RosterSpec,
        stubs: WorldStubs,
    ) -> Self {
        Self {
            pool,
            admitted: None,
            stub_world: Some(StubWorld { roster, stubs }),
        }
    }
}

impl TransportFactory for JsFactory {
    fn admitted_declaration(&self) -> Option<&StdioFrame> {
        self.admitted.as_ref()
    }

    fn open(&self, deadline: CallDeadline) -> Result<Box<dyn PluginTransport>, PluginError> {
        let transport = match &self.stub_world {
            Some(stub) => {
                let world = WorldBridges::open(&stub.roster, &stub.stubs);
                self.pool.acquire_world(world, deadline)?
            }
            None => self.pool.acquire_powers(HostBridges::default(), deadline)?,
        };
        Ok(Box::new(PooledJsTransport {
            transport: Some(transport),
            pool: Arc::clone(&self.pool),
        }))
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

    struct FixedReadBridge(&'static str);

    impl JsReadBridge for FixedReadBridge {
        fn read(&self, _request_json: &str) -> String {
            self.0.to_owned()
        }
    }

    #[test]
    fn js_pool_reuses_vm_and_rebinds_host_globals() {
        let module = module(
            r#"let calls = 0;
            export const declare = { type: "declare", v: 1, name: "probe", capabilities: ["read"], opens: [], fills: ["probe:run"], wraps: [] };
            export function call(f) {
              calls += 1;
              const readType = typeof globalThis.__telar_read;
              const readVal = readType === "function" ? globalThis.__telar_read("{}") : null;
              return { type: "answer", id: f.id, value: { calls, readType, readVal } };
            }"#,
        );
        let first = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
        let factory = JsFactory::new(module, first);
        let pool = factory.pool();
        let call = decode_wire_frame(r#"{"type":"call","id":"c1","point":"probe:run"}"#).unwrap();

        let mut first_run = pool
            .acquire_powers(
                HostBridges {
                    read: Some(Arc::new(FixedReadBridge("first"))),
                    ..HostBridges::default()
                },
                CallDeadline::default_call(),
            )
            .unwrap();
        let reply1 = first_run
            .exchange(&call, CallDeadline::default_call())
            .unwrap();
        pool.release(first_run);
        assert_eq!(
            reply1,
            StdioFrame::Answer {
                id: String::from("c1"),
                value: serde_json::json!({ "calls": 1, "readType": "function", "readVal": "first" }),
            }
        );

        let mut second_run = factory.open(CallDeadline::default_call()).unwrap();
        let reply2 = second_run
            .exchange(&call, CallDeadline::default_call())
            .unwrap();
        second_run.shutdown().unwrap();
        assert_eq!(
            reply2,
            StdioFrame::Answer {
                id: String::from("c1"),
                value: serde_json::json!({ "calls": 2, "readType": "undefined", "readVal": null }),
            }
        );
    }

    #[test]
    fn lazy_js_factory_defers_vm_boot_until_first_open() {
        let broken =
            module("for (;;) {} export const declare = {}; export function call(f) { return f; }");
        let lazy = JsFactory::lazy(broken, None);
        assert!(lazy.pool().idle.lock().unwrap().is_empty());
        let deadline = CallDeadline::start(Duration::from_millis(20));
        assert!(matches!(
            lazy.open(deadline),
            Err(PluginError::Process(ProcessError::TimedOut {
                timeout_ms: 20,
                ..
            }))
        ));
    }

    #[test]
    fn js_pool_discards_vm_tainted_by_input_extension() {
        let module = module(
            r#"let mode = "clean";
            export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["input:probe.set", "hook:probe.read"], wraps: [] };
            export function call(f) {
              if (f.point === "input:probe.set") { mode = "dirty"; return { type: "answer", id: f.id, value: { mode } }; }
              return { type: "answer", id: f.id, value: { mode } };
            }"#,
        );
        let factory = JsFactory::lazy(module, None);
        let set_call =
            decode_wire_frame(r#"{"type":"call","id":"s1","point":"input:probe.set"}"#).unwrap();
        let read_call =
            decode_wire_frame(r#"{"type":"call","id":"r1","point":"hook:probe.read"}"#).unwrap();

        let mut first = factory.open(CallDeadline::default_call()).unwrap();
        assert_eq!(
            first
                .exchange(&set_call, CallDeadline::default_call())
                .unwrap(),
            StdioFrame::Answer {
                id: String::from("s1"),
                value: serde_json::json!({ "mode": "dirty" }),
            }
        );
        assert_eq!(
            first
                .exchange(&read_call, CallDeadline::default_call())
                .unwrap(),
            StdioFrame::Answer {
                id: String::from("r1"),
                value: serde_json::json!({ "mode": "dirty" }),
            }
        );
        first.shutdown().unwrap();
        assert!(factory.pool().idle.lock().unwrap().is_empty());

        let mut second = factory.open(CallDeadline::default_call()).unwrap();
        assert_eq!(
            second
                .exchange(&read_call, CallDeadline::default_call())
                .unwrap(),
            StdioFrame::Answer {
                id: String::from("r1"),
                value: serde_json::json!({ "mode": "clean" }),
            }
        );
        second.shutdown().unwrap();
        assert_eq!(factory.pool().idle.lock().unwrap().len(), 1);
    }

    #[test]
    fn js_pool_discards_vm_after_call_error() {
        let module = module(
            r#"let mode = "clean";
            export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["hook:probe.fail", "hook:probe.read"], wraps: [] };
            export function call(f) {
              if (f.point === "hook:probe.fail") { mode = "half-mutated"; throw new Error("boom"); }
              return { type: "answer", id: f.id, value: { mode } };
            }"#,
        );
        let factory = JsFactory::lazy(module, None);
        let fail_call =
            decode_wire_frame(r#"{"type":"call","id":"f1","point":"hook:probe.fail"}"#).unwrap();
        let read_call =
            decode_wire_frame(r#"{"type":"call","id":"r1","point":"hook:probe.read"}"#).unwrap();

        let mut first = factory.open(CallDeadline::default_call()).unwrap();
        assert!(
            first
                .exchange(&fail_call, CallDeadline::default_call())
                .is_err()
        );
        first.shutdown().unwrap();
        assert!(factory.pool().idle.lock().unwrap().is_empty());

        let mut second = factory.open(CallDeadline::default_call()).unwrap();
        assert_eq!(
            second
                .exchange(&read_call, CallDeadline::default_call())
                .unwrap(),
            StdioFrame::Answer {
                id: String::from("r1"),
                value: serde_json::json!({ "mode": "clean" }),
            }
        );
        second.shutdown().unwrap();
    }
}

mod declared_test;
