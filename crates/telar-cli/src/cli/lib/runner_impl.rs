use super::config::{HostConfig, SeatingMode, parse_seating};
use super::home::InstallationHome;
use super::host_runner::{EndRequest, PollRequest, SeatRunner, WakeRequest};
use super::refusal::{cli_refusal, render_refusal};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use telar_core::case::Refusal;
use telar_core::protocol::{ExactJson, parse_exact_json};
use telar_core::world::{AllowedCommand, Clock, GrantIssuer, PowerKind};
use telar_powers::clock::ClockPower;
use telar_powers::process::{CommandOutput, CommandRequest, ProcessError, ProcessPower};
use telar_std::host::{
    BbProjection, BbSpawnSpec, CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunner, ClaudeTurnSpec,
    ClaudeTurnTiming, RunnerReport, RunnerState, RunnerWork, SeatAddress, TELAR_SEAT_ENV,
    ThreadSnapshot, ThreadStatus, format_utc_iso, parse_claude_options, parse_claude_report,
};

const LEGACY_BB: &str = "bb";

pub(super) struct RunnerRegistry<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
}

impl<'a> RunnerRegistry<'a> {
    pub(super) const fn new(config: &'a HostConfig, home: &'a InstallationHome) -> Self {
        Self { config, home }
    }

    fn resolve(&self, id: &str) -> Result<Box<dyn SeatRunner + 'a>, String> {
        match id {
            CLAUDE_CODE_RUNNER_ID => Ok(Box::new(ClaudeStdRunner {
                config: self.config,
            })),
            LEGACY_BB => Ok(Box::new(LegacyBbRunner {
                config: self.config,
                home: self.home,
            })),
            _ => Err(render_refusal(&unknown_runner("seating.runner", id))),
        }
    }

    pub(super) fn wake(&self, id: &str, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        self.resolve(id)?.wake(req)
    }

    pub(super) fn poll(&self, id: &str, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        self.resolve(id)?.poll(req)
    }

    pub(super) fn end(&self, id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        self.resolve(id)?.end(req)
    }
}

pub(super) fn validate_seating_config(config: &Value) -> Result<(), Refusal> {
    let exact = parse_exact_json(&config.to_string()).map_err(|e| {
        cli_refusal(
            "INVALID_SEATING",
            e.to_string(),
            "Fix seating in telar.config.ts.",
        )
    })?;
    let seating = parse_seating(exact.get("seating")).map_err(|msg| {
        let clean = msg.strip_prefix("INVALID_CONFIG: ").unwrap_or(&msg);
        cli_refusal(
            "INVALID_SEATING",
            clean,
            "Fix seating in telar.config.ts and run telar check.",
        )
    })?;
    check_known_id("seating.runner", &seating.runner)?;
    if seating.runner == CLAUDE_CODE_RUNNER_ID
        && (seating.roles.is_empty() || !seating.options.is_empty())
    {
        check_claude_opts("seating.options", &seating.options)?;
    }
    for (role, rc) in &seating.roles {
        if let Some(runner) = rc.runner.as_deref() {
            check_known_id(&format!("seating.roles.{role}.runner"), runner)?;
        }
        if rc.mode != SeatingMode::Manual && seating.effective_runner(role) == CLAUDE_CODE_RUNNER_ID
        {
            let p = if rc.options.is_empty() {
                String::from("seating.options")
            } else {
                format!("seating.roles.{role}.options")
            };
            check_claude_opts(&p, &seating.effective_options(role))?;
        }
    }
    Ok(())
}

fn check_known_id(path: &str, id: &str) -> Result<(), Refusal> {
    if id == CLAUDE_CODE_RUNNER_ID || id == LEGACY_BB {
        Ok(())
    } else {
        Err(unknown_runner(path, id))
    }
}

fn unknown_runner(path: &str, id: &str) -> Refusal {
    cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: unknown runner {id:?}"),
        format!("Use one of the known runners: {CLAUDE_CODE_RUNNER_ID:?}."),
    )
}

fn check_claude_opts(prefix: &str, opts: &BTreeMap<String, ExactJson>) -> Result<(), Refusal> {
    parse_claude_options(prefix, opts)
        .map(drop)
        .map_err(|(p, msg)| {
            cli_refusal(
                "INVALID_SEATING",
                format!("{p}: {msg}"),
                format!("Fix {p} in telar.config.ts for {CLAUDE_CODE_RUNNER_ID}."),
            )
        })
}

struct ClaudeStdRunner<'a> {
    config: &'a HostConfig,
}

impl SeatRunner for ClaudeStdRunner<'_> {
    fn wake(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let opts = parse_claude_options("seating.options", req.options).map_err(|(p, m)| {
            render_refusal(&cli_refusal(
                "INVALID_SEATING",
                format!("{p}: {m}"),
                format!("Fix {p} in telar.config.ts."),
            ))
        })?;
        let args = ClaudeCodeRunner::turn_args(&ClaudeTurnSpec {
            prompt: req.prompt.clone(),
            session_id: req.runner_ref.map(ToOwned::to_owned),
            model: opts.model.clone(),
            effort: opts.effort.clone(),
        });
        let seat_env = SeatAddress {
            installation: req.seat.installation.clone(),
            seat: req.seat.seat.clone(),
        }
        .format_env();
        let issuer = GrantIssuer::from_roster(self.config.spec.roster(), "telar.std");
        let started = now_utc_ms()?;
        let out = exec_cmd(
            &issuer,
            Some("telar.std"),
            ClaudeCodeRunner::DEFAULT_BIN,
            &args,
            (
                vec![(TELAR_SEAT_ENV.to_owned(), seat_env)],
                &self.config.checkout_dir,
                None,
            ),
        )?;
        let ended = now_utc_ms()?;
        if out.exit_code() != 0 {
            return Err(format!(
                "RUNNER_ERROR: claude turn failed (exit {}): {}",
                out.exit_code(),
                out.stderr().trim()
            ));
        }
        let fallback = req
            .runner_ref
            .map_or_else(|| format!("claude:{}", req.seat.seat), ToOwned::to_owned);
        let (s_iso, e_iso) = (format_utc_iso(started), format_utc_iso(ended));
        let timing = ClaudeTurnTiming {
            started_at: &s_iso,
            ended_at: &e_iso,
            turn_seq: req.turn_seq,
        };
        parse_claude_report(out.stdout(), &fallback, &opts, timing)
            .map_err(|e| format!("RUNNER_ERROR: {e}"))
    }

    fn poll(&self, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        check_claude_opts("seating.options", req.options).map_err(|r| render_refusal(&r))?;
        Ok(RunnerReport {
            runner_ref: req.runner_ref.to_owned(),
            state: RunnerState::Idle,
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }

    fn end(&self, req: &EndRequest<'_>) -> Result<(), String> {
        check_claude_opts("seating.options", req.options).map_err(|r| render_refusal(&r))
    }
}

struct LegacyBbRunner<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
}

impl SeatRunner for LegacyBbRunner<'_> {
    fn wake(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        if let Some(tid) = req.runner_ref {
            return self.tell(req, tid);
        }
        let threads = list_bb_threads(self.config)?;
        let rc = self.config.seating.roles.get(&req.seat.role);
        let found = rc
            .and_then(|r| r.thread_id.as_deref())
            .and_then(|id| threads.iter().find(|t| t.id == id))
            .or_else(|| {
                let p = BbProjection::thread_prefix(&self.config.name, &req.seat.seat);
                threads.iter().find(|t| t.title.starts_with(&p))
            });
        if let Some(existing) = found {
            return self.tell(req, &existing.id);
        }
        self.spawn(req)
    }

    fn poll(&self, req: &PollRequest<'_>) -> Result<RunnerReport, String> {
        let threads = list_bb_threads(self.config)?;
        let Some(snap) = threads.iter().find(|t| t.id == req.runner_ref) else {
            return Ok(RunnerReport {
                runner_ref: req.runner_ref.to_owned(),
                state: RunnerState::Ended,
                labels: BTreeMap::new(),
                work: Vec::new(),
            });
        };
        let state = match snap.status {
            ThreadStatus::Busy => RunnerState::Working,
            ThreadStatus::Idle => RunnerState::Idle,
        };
        let work = if matches!(snap.turn_marker.as_str(), "completedTurns:0" | "turn:0") {
            Vec::new()
        } else {
            vec![RunnerWork {
                id: snap.turn_marker.clone(),
                started_at: String::from("1970-01-01T00:00:00Z"),
                ended_at: String::from("1970-01-01T00:00:00Z"),
                readings: BTreeMap::new(),
            }]
        };
        Ok(RunnerReport {
            runner_ref: snap.id.clone(),
            state,
            labels: BTreeMap::new(),
            work,
        })
    }

    fn end(&self, req: &EndRequest<'_>) -> Result<(), String> {
        let out = run_bb(
            self.config,
            &BbProjection::archive_args(req.runner_ref),
            Vec::new(),
            None,
        )?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb archive: {}", out.stderr().trim()));
        }
        Ok(())
    }
}

impl LegacyBbRunner<'_> {
    fn spawn(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let rel = format!("seats/{}/start.md", req.seat.seat);
        let first = req.prompt.split("\n\n").next().unwrap_or(&req.prompt);
        self.home
            .state_files()?
            .write_string(&rel, &format!("{first}\n"))
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let prompt_file = self
            .home
            .state_dir
            .join(&rel)
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 prompt path"))?
            .to_owned();
        let rc = self.config.seating.roles.get(&req.seat.role);
        let s = &self.config.seating;
        let pick = |a: Option<&String>, b: Option<&String>| a.or(b).cloned();
        let spec = BbSpawnSpec {
            title: BbProjection::thread_title(&self.config.name, &req.seat.seat, &req.seat.role),
            prompt_file,
            project: s.project.clone(),
            parent_thread: s.parent_thread.clone(),
            environment: s.environment.clone(),
            provider: pick(rc.and_then(|r| r.provider.as_ref()), s.provider.as_ref()),
            model: pick(rc.and_then(|r| r.model.as_ref()), s.model.as_ref()),
            effort: pick(rc.and_then(|r| r.effort.as_ref()), s.effort.as_ref()),
            options: Vec::new(),
        };
        let env = seat_env_vec(req);
        let out = run_bb(self.config, &BbProjection::spawn_args(&spec), env, None)?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb spawn: {}", out.stderr().trim()));
        }
        let sp =
            BbProjection::parse_spawn(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        Ok(RunnerReport {
            runner_ref: sp.id,
            state: match sp.status {
                ThreadStatus::Busy => RunnerState::Working,
                ThreadStatus::Idle => RunnerState::Idle,
            },
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }

    fn tell(&self, req: &WakeRequest<'_>, tid: &str) -> Result<RunnerReport, String> {
        let out = run_bb(
            self.config,
            &BbProjection::tell_args(tid),
            seat_env_vec(req),
            Some(&req.prompt),
        )?;
        if out.exit_code() != 0 {
            return Err(format!("RUNNER_ERROR: bb tell: {}", out.stderr().trim()));
        }
        Ok(RunnerReport {
            runner_ref: tid.to_owned(),
            state: RunnerState::Idle,
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }
}

fn seat_env_vec(req: &WakeRequest<'_>) -> Vec<(String, String)> {
    let addr = SeatAddress {
        installation: req.seat.installation.clone(),
        seat: req.seat.seat.clone(),
    };
    vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())]
}

fn list_bb_threads(config: &HostConfig) -> Result<Vec<ThreadSnapshot>, String> {
    let args = BbProjection::list_args(config.seating.parent_thread.as_deref());
    let out = run_bb(config, &args, Vec::new(), None)?;
    if out.exit_code() != 0 {
        return Err(format!("RUNNER_ERROR: bb list: {}", out.stderr().trim()));
    }
    BbProjection::parse_thread_list(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))
}

fn run_bb(
    config: &HostConfig,
    args: &[String],
    env: Vec<(String, String)>,
    stdin: Option<&str>,
) -> Result<CommandOutput, String> {
    let allowed = AllowedCommand::new(&config.seating.bb_bin, args.to_vec())
        .map_err(|e| format!("RUNNER_ERROR: invalid command: {e}"))?;
    let issuer = GrantIssuer::new(vec![PowerKind::Process {
        allowed_execs: vec![allowed],
    }]);
    exec_cmd(
        &issuer,
        None,
        &config.seating.bb_bin,
        args,
        (env, &config.checkout_dir, stdin),
    )
}

type CmdIo<'a> = (Vec<(String, String)>, &'a Path, Option<&'a str>);

fn exec_cmd(
    issuer: &GrantIssuer,
    grantee: Option<&str>,
    executable: &str,
    args: &[String],
    io: CmdIo<'_>,
) -> Result<CommandOutput, String> {
    let (env, cwd, stdin) = io;
    let allowed = AllowedCommand::new(executable, args.to_vec())
        .map_err(|e| format!("RUNNER_ERROR: invalid command {executable:?}: {e}"))?;
    let refuse_grant = || {
        grantee.map_or_else(
            || format!("RUNNER_ERROR: command {executable:?} not granted"),
            |g| render_refusal(&grant_refused(g, executable)),
        )
    };
    let grant = issuer
        .issue(PowerKind::Process {
            allowed_execs: vec![allowed],
        })
        .map_err(|_e| refuse_grant())?;
    let power = ProcessPower::from_grant(grant).map_err(|_e| refuse_grant())?;
    let mut req = CommandRequest::new(executable, args.to_vec())
        .with_env(env)
        .with_cwd(cwd.to_path_buf());
    if let Some(input) = stdin {
        req = req.with_stdin(input);
    }
    power.run_command(&req).map_err(|err| match err {
        ProcessError::NotFound { executable } => render_refusal(&not_found(&executable)),
        ProcessError::CommandNotGranted { .. } => refuse_grant(),
        ProcessError::InvalidLine { .. }
        | ProcessError::Spawn { .. }
        | ProcessError::TimedOut { .. }
        | ProcessError::Crashed { .. }
        | ProcessError::Io { .. } => format!("RUNNER_ERROR: {err}"),
    })
}

fn now_utc_ms() -> Result<i64, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|e| e.to_string())?;
    Ok(ClockPower::from_grant(grant)
        .map_err(|e| e.to_string())?
        .now_utc_ms()
        .as_i64())
}

fn grant_refused(grantee: &str, executable: &str) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!("grantee {grantee:?} is not granted process execution for {executable:?}"),
        format!(
            "Add {{ executable: {executable:?}, argsPrefix: [] }} to roster.grants[{grantee:?}].process."
        ),
    )
}

fn not_found(executable: &str) -> Refusal {
    cli_refusal(
        "RUNNER_NOT_FOUND",
        format!("runner executable {executable:?} was not found"),
        format!(
            "Install {executable} on PATH or configure a different seating.runner (or manual: true on each role)."
        ),
    )
}
