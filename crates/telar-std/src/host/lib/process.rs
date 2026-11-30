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
    fn roots(&self) -> String;
}

pub const ARTIFACTS_ROOT: &str = "artifacts";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldRoots {
    pub config: PathBuf,
    pub state: PathBuf,
    pub artifacts: PathBuf,
}

#[derive(Debug)]
pub struct GrantedProcess<E> {
    roster: RosterSpec,
    roots: WorldRoots,
    grantee: Mutex<Option<String>>,
    last_refusal: Mutex<Option<Refusal>>,
    executor: E,
}

impl<E: ProcessExecutor> GrantedProcess<E> {
    #[must_use]
    pub const fn new(roster: RosterSpec, roots: WorldRoots, executor: E) -> Self {
        Self {
            roster,
            roots,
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

    #[must_use]
    pub fn granted_roots(&self, grantee: &str) -> BTreeMap<String, PathBuf> {
        let mut roots = BTreeMap::from([(String::from("config"), self.roots.config.clone())]);
        let files = self.roster.grants_for(grantee).map(|g| g.roots.as_slice());
        for decl in files.unwrap_or_default() {
            let path = if decl.root == ARTIFACTS_ROOT {
                self.roots.artifacts.clone()
            } else {
                self.roots.state.join(&decl.root)
            };
            roots.insert(decl.root.clone(), path);
        }
        roots
    }

    fn grantee(&self) -> Option<String> {
        self.grantee.lock().ok().and_then(|g| g.clone())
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
        let Some(grantee) = self.grantee() else {
            return Err(self.record(Refusal::new(
                "GRANT_REFUSED",
                String::from(
                    "a process call outside a runner, source or observer call is not granted",
                ),
                String::from("Call powers.process only from a piece's operation."),
                None,
            )));
        };
        let mut roots = self.granted_roots(&grantee);
        roots.remove(ARTIFACTS_ROOT);
        let cwd = contained_cwd(&self.roots.config, &roots, request.cwd.as_deref())
            .map_err(|r| self.record(r))?;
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

    fn roots(&self) -> String {
        let roots = self
            .grantee()
            .map_or_else(BTreeMap::new, |grantee| self.granted_roots(&grantee));
        let map: serde_json::Map<String, Value> = roots
            .into_iter()
            .map(|(name, path)| (name, Value::String(path.to_string_lossy().into_owned())))
            .collect();
        Value::Object(map).to_string()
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

fn contained_cwd(
    config: &Path,
    roots: &BTreeMap<String, PathBuf>,
    dir: Option<&str>,
) -> Result<PathBuf, Refusal> {
    let Some(dir) = dir else {
        return Ok(config.to_path_buf());
    };
    let path = Path::new(dir);
    let resolved = if path.is_absolute() {
        lexical(PathBuf::new(), path)
    } else {
        lexical(config.to_path_buf(), path).filter(|p| p.starts_with(config))
    };
    resolved
        .filter(|p| roots.values().any(|root| p.starts_with(root)))
        .ok_or_else(|| {
            let names: Vec<&str> = roots.keys().map(String::as_str).collect();
            Refusal::new(
                "CWD_OUTSIDE_ROOTS",
                format!("cwd {dir:?} is outside the roots granted to this piece"),
                format!(
                    "Give cwd relative to the configuration's directory, or as an absolute path inside powers.roots ({}).",
                    names.join(", ")
                ),
                None,
            )
        })
}

fn lexical(mut out: PathBuf, path: &Path) -> Option<PathBuf> {
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::RootDir => out.push(Component::RootDir),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn piece_namespace(point: &str, args: &Value) -> Option<String> {
    let (seam, _) = point.split_once(':')?;
    let id = args.get(seam)?.as_str()?;
    let (namespace, _) = id.split_once('/')?;
    Some(namespace.to_owned())
}
