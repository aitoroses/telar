use std::path::PathBuf;
use telar_core::world::{AllowedCommand, AllowedOrigin, GrantIssuer, PowerKind};
use telar_powers::network::{HttpRequest, NetworkError, NetworkPower};
use telar_powers::process::{CommandRequest, ProcessError, ProcessPower};
use telar_std::effects::{
    CommandExecutor, EffectExecError, HttpExecutor, StdCommand, StdCommandOutput, StdHttpRequest,
    StdHttpResponse,
};

pub(super) struct GrantedProcessExecutor {
    issuer: GrantIssuer,
}

impl GrantedProcessExecutor {
    pub(super) const fn new(issuer: GrantIssuer) -> Self {
        Self { issuer }
    }
}

impl CommandExecutor for GrantedProcessExecutor {
    fn run(&self, cmd: &StdCommand) -> Result<StdCommandOutput, EffectExecError> {
        let allowed = AllowedCommand::new(&cmd.executable, cmd.args.clone()).map_err(|err| {
            EffectExecError::Transport {
                detail: err.to_string(),
            }
        })?;
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = self
            .issuer
            .issue(kind)
            .map_err(|err| EffectExecError::NotGranted {
                detail: err.to_string(),
            })?;
        let power = ProcessPower::from_grant(grant).map_err(|err| EffectExecError::NotGranted {
            detail: err.to_string(),
        })?;
        let mut req = CommandRequest::new(&cmd.executable, cmd.args.clone());
        if let Some(cwd) = &cmd.cwd {
            req = req.with_cwd(PathBuf::from(cwd));
        }
        if let Some(stdin) = &cmd.stdin {
            req = req.with_stdin(stdin.clone());
        }
        let out = power.run_command(&req).map_err(|err| match err {
            ProcessError::CommandNotGranted { .. } => EffectExecError::NotGranted {
                detail: err.to_string(),
            },
            ProcessError::InvalidLine { .. }
            | ProcessError::Spawn { .. }
            | ProcessError::TimedOut { .. }
            | ProcessError::Crashed { .. }
            | ProcessError::Io { .. } => EffectExecError::Transport {
                detail: err.to_string(),
            },
        })?;
        Ok(StdCommandOutput {
            exit_code: out.exit_code(),
            stdout: out.stdout().to_owned(),
            stderr: out.stderr().to_owned(),
        })
    }
}

pub(super) struct GrantedHttpExecutor {
    issuer: GrantIssuer,
}

impl GrantedHttpExecutor {
    pub(super) const fn new(issuer: GrantIssuer) -> Self {
        Self { issuer }
    }
}

impl HttpExecutor for GrantedHttpExecutor {
    fn request(&self, req: &StdHttpRequest) -> Result<StdHttpResponse, EffectExecError> {
        let path_prefix = req
            .path
            .split_once('?')
            .map_or(req.path.as_str(), |(p, _)| p)
            .to_owned();
        let origin = AllowedOrigin::new(
            req.scheme,
            req.authority.clone(),
            vec![req.method],
            vec![path_prefix],
        )
        .map_err(|err| EffectExecError::Transport {
            detail: err.to_string(),
        })?;
        let kind = PowerKind::Network {
            allowed_origins: vec![origin],
        };
        let grant = self
            .issuer
            .issue(kind)
            .map_err(|err| EffectExecError::NotGranted {
                detail: err.to_string(),
            })?;
        let power = NetworkPower::from_grant(grant).map_err(|err| EffectExecError::NotGranted {
            detail: err.to_string(),
        })?;
        let mut http_req = HttpRequest::new(req.scheme, &req.authority, req.method, &req.path)
            .with_headers(req.headers.clone());
        if let Some(body) = &req.body {
            http_req = http_req.with_body(body.clone());
        }
        let resp = power.request(&http_req).map_err(|err| match err {
            NetworkError::OriginNotGranted { .. } => EffectExecError::NotGranted {
                detail: err.to_string(),
            },
            NetworkError::InvalidRequest { .. }
            | NetworkError::TlsUnsupported { .. }
            | NetworkError::Connect { .. }
            | NetworkError::Io { .. }
            | NetworkError::InvalidResponse { .. }
            | NetworkError::ResponseTooLarge { .. } => EffectExecError::Transport {
                detail: err.to_string(),
            },
        })?;
        Ok(StdHttpResponse {
            status: resp.status(),
            body: resp.body().to_owned(),
        })
    }
}
