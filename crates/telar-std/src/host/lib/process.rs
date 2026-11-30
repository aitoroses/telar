use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_core::protocol::RosterSpec;
use telar_core::world::{AllowedCommand, Grant, GrantIssuer, PowerKind};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRequest {
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRun {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub started_at: String,
    pub ended_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessFailure {
    Refused(Refusal),
    Failed(String),
}

#[derive(Debug)]
pub struct GrantedRequest {
    pub grantee: String,
    pub grant: Grant,
    pub cwd: PathBuf,
    pub request: ProcessRequest,
}

pub trait ProcessExecutor: Send + Sync {
    fn execute(&self, call: GrantedRequest) -> Result<ProcessRun, ProcessFailure>;
}

pub trait WorldProcess: Send + Sync {
    fn run_process(&self, request_json: &str) -> String;
}

#[derive(Debug)]
pub struct GrantedProcess<E> {
    roster: RosterSpec,
    root: PathBuf,
    grantee: Mutex<Option<String>>,
    last_refusal: Mutex<Option<Refusal>>,
    executor: E,
}

impl<E: ProcessExecutor> GrantedProcess<E> {
    #[must_use]
    pub const fn new(roster: RosterSpec, root: PathBuf, executor: E) -> Self {
        Self {
            roster,
            root,
            grantee: Mutex::new(None),
            last_refusal: Mutex::new(None),
            executor,
        }
    }

    pub const fn executor(&self) -> &E {
        &self.executor
    }

    fn call_as(&self, grantee: Option<String>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = grantee;
        }
    }

    pub fn exchange_granted<T>(
        &self,
        point: &str,
        args: Value,
        exchange: impl FnOnce(Value) -> T,
    ) -> Result<T, Refusal> {
        self.call_as(piece_namespace(point, &args));
        let reply = exchange(args);
        self.call_as(None);
        self.take_refusal().map_or(Ok(reply), Err)
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }

    fn granted(&self, request: ProcessRequest) -> Result<GrantedRequest, String> {
        let allowed = AllowedCommand::new(&request.executable, request.args.clone())
            .map_err(|e| process_error(&e.to_string()))?;
        let Some(grantee) = self.grantee.lock().ok().and_then(|g| g.clone()) else {
            return Err(self.record(Refusal::new(
                "GRANT_REFUSED",
                String::from(
                    "a process call outside a runner, source or observer call is not granted",
                ),
                String::from("Call powers.process only from a piece's operation."),
                None,
            )));
        };
        let cwd = contained_cwd(&self.root, request.cwd.as_deref()).map_err(|r| self.record(r))?;
        let issued = GrantIssuer::from_roster(&self.roster, &grantee).issue(PowerKind::Process {
            allowed_execs: vec![allowed],
        });
        let Ok(grant) = issued else {
            return Err(self.record(grant_refused(&grantee, &request.executable)));
        };
        Ok(GrantedRequest {
            grantee,
            grant,
            cwd,
            request,
        })
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = json!({ "ok": false, "code": refusal.code(), "message": refusal.message() })
            .to_string();
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }
}

impl<E: ProcessExecutor> WorldProcess for GrantedProcess<E> {
    fn run_process(&self, request_json: &str) -> String {
        let request = match serde_json::from_str::<ProcessRequest>(request_json) {
            Ok(r) if !r.executable.is_empty() => r,
            Ok(_) => return process_error("process request requires executable"),
            Err(e) => return process_error(&format!("invalid process request: {e}")),
        };
        let call = match self.granted(request) {
            Ok(call) => call,
            Err(reply) => return reply,
        };
        match self.executor.execute(call) {
            Ok(run) => json!({
                "ok": true,
                "exitCode": run.exit_code,
                "stdout": run.stdout,
                "stderr": run.stderr,
                "startedAt": run.started_at,
                "endedAt": run.ended_at,
            })
            .to_string(),
            Err(ProcessFailure::Refused(refusal)) => self.record(refusal),
            Err(ProcessFailure::Failed(message)) => process_error(&message),
        }
    }
}

fn process_error(message: &str) -> String {
    json!({ "ok": false, "code": "RUNNER_ERROR", "message": message }).to_string()
}

#[must_use]
pub fn grant_refused(grantee: &str, executable: &str) -> Refusal {
    Refusal::new(
        "GRANT_REFUSED",
        format!("grantee {grantee:?} is not granted process execution for {executable:?}"),
        format!(
            "Add {{ executable: {executable:?}, argsPrefix: [] }} to roster.grants[{grantee:?}].process."
        ),
        None,
    )
}

fn contained_cwd(root: &Path, dir: Option<&str>) -> Result<PathBuf, Refusal> {
    let Some(dir) = dir else {
        return Ok(root.to_path_buf());
    };
    let refused = || {
        Refusal::new(
            "CWD_OUTSIDE_CHECKOUT",
            format!("cwd {dir:?} leaves the checkout"),
            String::from("Give cwd as a relative path inside the checkout."),
            None,
        )
    };
    let mut out = root.to_path_buf();
    let mut depth: usize = 0;
    for part in Path::new(dir).components() {
        match part {
            Component::Normal(name) => {
                out.push(name);
                depth = depth.saturating_add(1);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1).ok_or_else(refused)?;
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) => return Err(refused()),
        }
    }
    Ok(out)
}

fn piece_namespace(point: &str, args: &Value) -> Option<String> {
    let (seam, _) = point.split_once(':')?;
    let id = args.get(seam)?.as_str()?;
    let (namespace, _) = id.split_once('/')?;
    Some(namespace.to_owned())
}
