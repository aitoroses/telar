use crate::loader::ProcessStub;
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_std::host::{GrantedRequest, ProcessExecutor, ProcessFailure, ProcessRun};

#[derive(Debug)]
pub(super) struct StubProcess {
    stubs: Vec<ProcessStub>,
    now: Mutex<String>,
}

impl StubProcess {
    #[must_use]
    pub(super) const fn new(stubs: Vec<ProcessStub>) -> Self {
        Self {
            stubs,
            now: Mutex::new(String::new()),
        }
    }

    pub(super) fn set_now(&self, at: String) {
        if let Ok(mut guard) = self.now.lock() {
            *guard = at;
        }
    }
}

impl ProcessExecutor for StubProcess {
    fn execute(&self, call: GrantedRequest) -> Result<ProcessRun, ProcessFailure> {
        let req = &call.request;
        let stub = self
            .stubs
            .iter()
            .find(|s| {
                s.executable == req.executable
                    && s.args.as_ref().is_none_or(|args| *args == req.args)
                    && s.stdin
                        .as_ref()
                        .is_none_or(|stdin| Some(stdin) == req.stdin.as_ref())
            })
            .ok_or_else(|| {
                ProcessFailure::Refused(Refusal::new(
                    "PROCESS_UNSTUBBED",
                    format!(
                        "world.process: no stub answers {:?} with args {:?}",
                        req.executable, req.args
                    ),
                    String::from("Add a world.process stub for this executable to the scenario."),
                    None,
                ))
            })?;
        let now = self
            .now
            .lock()
            .map_or_else(|_poisoned| String::new(), |g| g.clone());
        Ok(ProcessRun {
            exit_code: stub.exit_code,
            stdout: stub.stdout.clone(),
            stderr: stub.stderr.clone(),
            started_at: now.clone(),
            ended_at: now,
        })
    }
}
