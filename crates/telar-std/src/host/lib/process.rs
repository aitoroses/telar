use super::granted::{GrantedBridge, PieceId};
use core::fmt;
use serde::de::{Error as DeError, Visitor};
use serde::{Deserialize, Deserializer};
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
    #[serde(
        default,
        rename = "timeoutMs",
        deserialize_with = "deserialize_timeout_ms"
    )]
    pub timeout_ms: Option<u64>,
}

fn decode_timeout_f64(value: f64) -> Result<u64, &'static str> {
    let bits = value.to_bits();
    let sign = bits >> 63;
    let exp_bits = (bits >> 52) & 0x7ff;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    if exp_bits == 0x7ff {
        return Err("timeoutMs must be a finite integer");
    }
    if exp_bits == 0 && frac == 0 {
        return Ok(0);
    }
    if sign != 0 {
        return Err("timeoutMs must be a positive integer");
    }
    let Some(exp) = exp_bits.checked_sub(1023) else {
        return Err("timeoutMs must be an integer");
    };
    if exp >= 64 {
        return Ok(u64::MAX);
    }
    let mantissa = (1_u64 << 52) | frac;
    if let Some(left) = exp.checked_sub(52) {
        let shift = u32::try_from(left).unwrap_or(u32::MAX);
        return Ok(mantissa.checked_shl(shift).unwrap_or(u64::MAX));
    }
    let shift = u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(52);
    let frac_mask = 1_u64
        .checked_shl(shift)
        .map_or(u64::MAX, |v| v.saturating_sub(1));
    if (frac & frac_mask) != 0 {
        return Err("timeoutMs must be an integer");
    }
    Ok(mantissa.checked_shr(shift).unwrap_or(0))
}

struct TimeoutMsVisitor;

impl Visitor<'_> for TimeoutMsVisitor {
    type Value = Option<u64>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a positive finite integer")
    }

    fn visit_u64<E: DeError>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Some(v))
    }

    fn visit_i64<E: DeError>(self, v: i64) -> Result<Self::Value, E> {
        u64::try_from(v).map_or_else(
            |_err| Err(E::custom("timeoutMs must be a positive integer")),
            |ms| Ok(Some(ms)),
        )
    }

    fn visit_u128<E: DeError>(self, v: u128) -> Result<Self::Value, E> {
        Ok(Some(u64::try_from(v).unwrap_or(u64::MAX)))
    }

    fn visit_f64<E: DeError>(self, v: f64) -> Result<Self::Value, E> {
        decode_timeout_f64(v).map(Some).map_err(E::custom)
    }
}

fn deserialize_timeout_ms<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    deserializer.deserialize_any(TimeoutMsVisitor)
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
pub const GRANTED_ROOTS_DIR: &str = "roots";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldRoots {
    pub config: PathBuf,
    pub granted: PathBuf,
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

    #[must_use]
    pub const fn executor(&self) -> &E {
        &self.executor
    }

    #[must_use]
    pub fn granted_roots(&self, grantee: &str) -> BTreeMap<String, PathBuf> {
        let mut roots = BTreeMap::from([
            (String::from("config"), self.roots.config.clone()),
            (String::from(ARTIFACTS_ROOT), self.roots.artifacts.clone()),
        ]);
        let files = self.roster.grants_for(grantee).map(|g| g.roots.as_slice());
        for decl in files.unwrap_or_default() {
            roots.insert(decl.root.clone(), self.roots.granted.join(&decl.root));
        }
        roots
    }

    fn grantee(&self) -> Option<String> {
        self.grantee.lock().ok().and_then(|g| g.clone())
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

impl<E: ProcessExecutor> GrantedBridge for GrantedProcess<E> {
    fn call_as(&self, piece: Option<PieceId>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = piece.map(|p| p.grantee().to_owned());
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }
}

impl<E: ProcessExecutor> WorldProcess for GrantedProcess<E> {
    fn run_process(&self, request_json: &str) -> String {
        let request = match serde_json::from_str::<ProcessRequest>(request_json) {
            Ok(r) if r.executable.is_empty() => {
                return process_error("process request requires executable");
            }
            Ok(r) if r.timeout_ms == Some(0) => {
                return process_error("process request timeoutMs must be at least 1");
            }
            Ok(r) => r,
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

#[cfg(test)]
mod tests {
    use super::{
        GrantedBridge, GrantedProcess, GrantedRequest, PieceId, ProcessExecutor, ProcessFailure,
        ProcessRun, WorldProcess, WorldRoots, decode_timeout_f64,
    };
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::Mutex;
    use telar_core::protocol::{RosterSpec, StoredInstallationSpec};

    #[derive(Default)]
    struct RecordingExecutor {
        seen_timeouts: Mutex<Vec<Option<u64>>>,
    }

    impl ProcessExecutor for RecordingExecutor {
        fn execute(&self, call: GrantedRequest) -> Result<ProcessRun, ProcessFailure> {
            if let Ok(mut seen) = self.seen_timeouts.lock() {
                seen.push(call.request.timeout_ms);
            }
            Ok(ProcessRun {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                started_at: String::from("2026-12-09T00:00:00.000Z"),
                ended_at: String::from("2026-12-09T00:00:00.000Z"),
            })
        }
    }

    fn test_roster() -> RosterSpec {
        let raw = r#"{
          "format":"telar.spec/1","name":"demo",
          "schemas":{"empty":{"kind":"struct","fields":{}}},
          "classes":{"ops":{"authorizedRoles":["w"],"requires":[],"admitsImpossible":false}},
          "roles":{"w":{"view":"all"}},
          "checks":{},"actions":{},"messages":{},"root":"p",
          "protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"empty","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"answer","roles":["w"],"shape":"empty"}],"then":[]}]}},
          "roster":{"seating":{},"caps":{},"grants":{"acme":{"process":[{"executable":"echo","argsPrefix":[]}]}}}
        }"#;
        StoredInstallationSpec::from_json_str(raw)
            .unwrap()
            .admit()
            .unwrap()
            .roster()
            .clone()
    }

    fn granted_process() -> GrantedProcess<RecordingExecutor> {
        let roots = WorldRoots {
            config: PathBuf::from("/"),
            granted: PathBuf::from("/"),
            artifacts: PathBuf::from("/"),
        };
        GrantedProcess::new(test_roster(), roots, RecordingExecutor::default())
    }

    #[test]
    fn process_request_accepts_omitted_positive_and_large_timeout_ms() {
        let bridge = granted_process();
        bridge.call_as(Some(PieceId::parse("acme/runner/fake/1").unwrap()));
        let cases = [
            (r#"{"executable":"echo"}"#, None),
            (r#"{"executable":"echo","timeoutMs":2000}"#, Some(2000)),
            (r#"{"executable":"echo","timeoutMs":2e3}"#, Some(2000)),
            (r#"{"executable":"echo","timeoutMs":1.5e3}"#, Some(1500)),
            (r#"{"executable":"echo","timeoutMs":2000.0}"#, Some(2000)),
            (
                r#"{"executable":"echo","timeoutMs":18446744073709551615}"#,
                Some(u64::MAX),
            ),
            (
                r#"{"executable":"echo","timeoutMs":18446744073709551616}"#,
                Some(u64::MAX),
            ),
            (
                r#"{"executable":"echo","timeoutMs":100000000000000000000}"#,
                Some(u64::MAX),
            ),
            (r#"{"executable":"echo","timeoutMs":1e20}"#, Some(u64::MAX)),
            (r#"{"executable":"echo","timeoutMs":1e+21}"#, Some(u64::MAX)),
            (
                r#"{"executable":"echo","timeoutMs":1.7976931348623157e+308}"#,
                Some(u64::MAX),
            ),
        ];
        for (req, _) in cases {
            let reply: Value = serde_json::from_str(&bridge.run_process(req)).unwrap();
            assert_eq!(reply["ok"], json!(true), "{req}: {reply}");
        }
        let expected: Vec<Option<u64>> = cases.into_iter().map(|(_, ms)| ms).collect();
        assert_eq!(*bridge.executor().seen_timeouts.lock().unwrap(), expected);
    }

    #[test]
    fn process_request_rejects_zero_negative_fractional_and_non_finite_timeout_ms() {
        let bridge = granted_process();
        for zero in [
            r#"{"executable":"ungranted","timeoutMs":0}"#,
            r#"{"executable":"ungranted","timeoutMs":0.0}"#,
            r#"{"executable":"ungranted","timeoutMs":-0.0}"#,
        ] {
            let reply: Value = serde_json::from_str(&bridge.run_process(zero)).unwrap();
            assert_eq!(reply["ok"], json!(false), "{zero}: {reply}");
            assert_eq!(reply["code"], json!("RUNNER_ERROR"), "{zero}: {reply}");
            assert_eq!(
                reply["message"],
                json!("process request timeoutMs must be at least 1"),
                "{zero}: {reply}"
            );
        }

        bridge.call_as(Some(PieceId::parse("acme/runner/fake/1").unwrap()));
        for bad in [
            r#"{"executable":"echo","timeoutMs":0}"#,
            r#"{"executable":"echo","timeoutMs":-1}"#,
            r#"{"executable":"echo","timeoutMs":-1.5}"#,
            r#"{"executable":"echo","timeoutMs":-1e20}"#,
            r#"{"executable":"echo","timeoutMs":0.5}"#,
            r#"{"executable":"echo","timeoutMs":1.5}"#,
            r#"{"executable":"echo","timeoutMs":1e-1}"#,
            r#"{"executable":"echo","timeoutMs":1e309}"#,
            r#"{"executable":"echo","timeoutMs":null}"#,
            r#"{"executable":"echo","timeoutMs":"2000"}"#,
            r#"{"executable":"echo","timeoutMs":true}"#,
        ] {
            let reply: Value = serde_json::from_str(&bridge.run_process(bad)).unwrap();
            assert_eq!(reply["ok"], json!(false), "{bad}: {reply}");
            assert_eq!(reply["code"], json!("RUNNER_ERROR"), "{bad}: {reply}");
        }
        assert!(bridge.executor().seen_timeouts.lock().unwrap().is_empty());
    }

    #[test]
    fn decode_timeout_f64_handles_boundaries_and_non_finite_values() {
        assert_eq!(decode_timeout_f64(0.0), Ok(0));
        assert_eq!(decode_timeout_f64(-0.0), Ok(0));
        assert_eq!(decode_timeout_f64(1.0), Ok(1));
        assert_eq!(
            decode_timeout_f64(9_007_199_254_740_991.0),
            Ok(9_007_199_254_740_991)
        );
        assert_eq!(decode_timeout_f64(2.0_f64.powi(63)), Ok(1_u64 << 63));
        assert_eq!(decode_timeout_f64(2.0_f64.powi(64)), Ok(u64::MAX));
        assert_eq!(decode_timeout_f64(1e20), Ok(u64::MAX));
        assert_eq!(decode_timeout_f64(f64::MAX), Ok(u64::MAX));
        assert!(decode_timeout_f64(f64::NAN).is_err());
        assert!(decode_timeout_f64(f64::INFINITY).is_err());
        assert!(decode_timeout_f64(f64::NEG_INFINITY).is_err());
        assert!(decode_timeout_f64(f64::MIN_POSITIVE).is_err());
        assert!(decode_timeout_f64(1.5).is_err());
        assert!(decode_timeout_f64(-1.0).is_err());
    }
}
