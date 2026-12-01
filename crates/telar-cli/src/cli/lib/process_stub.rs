use super::network_bridge::STUB_ISO_UTC;
use super::refusal::cli_refusal;
use telar_scenario::loader::ProcessStub;
use telar_std::host::{GrantedRequest, ProcessExecutor, ProcessFailure, ProcessRun};

pub(super) struct StubProcess(pub(super) Vec<ProcessStub>);

impl ProcessExecutor for StubProcess {
    fn execute(&self, call: GrantedRequest) -> Result<ProcessRun, ProcessFailure> {
        let req = &call.request;
        let stub = self
            .0
            .iter()
            .find(|s| {
                s.executable == req.executable
                    && s.args.as_ref().is_none_or(|args| *args == req.args)
                    && s.stdin
                        .as_ref()
                        .is_none_or(|stdin| Some(stdin) == req.stdin.as_ref())
            })
            .ok_or_else(|| {
                ProcessFailure::Refused(cli_refusal(
                    "PROCESS_UNSTUBBED",
                    format!(
                        "world.process: no stub answers {:?} with args {:?}",
                        req.executable, req.args
                    ),
                    "Add a world.process stub for this executable to the scenario.",
                ))
            })?;
        Ok(ProcessRun {
            exit_code: stub.exit_code,
            stdout: stub.stdout.clone(),
            stderr: stub.stderr.clone(),
            started_at: String::from(STUB_ISO_UTC),
            ended_at: String::from(STUB_ISO_UTC),
        })
    }
}
