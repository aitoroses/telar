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

const LEGACY_BB_RUNNER: &str = "bb";

pub(super) struct RunnerRegistry<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
}

impl<'a> RunnerRegistry<'a> {
    pub(super) const fn new(config: &'a HostConfig, home: &'a InstallationHome) -> Self {
        Self { config, home }
    }

    pub(super) fn wake(
        &self,
        runner_id: &str,
        req: &WakeRequest<'_>,
    ) -> Result<RunnerReport, String> {
        match runner_id {
            CLAUDE_CODE_RUNNER_ID => ClaudeStdRunner {
                config: self.config,
            }
            .wake(req),
            LEGACY_BB_RUNNER => LegacyBbRunner {
                config: self.config,
                home: self.home,
            }
            .wake(req),
            _ => Err(render_refusal(&unknown_runner_refusal(
                "seating.runner",
                runner_id,
            ))),
        }
    }

    pub(super) fn poll(
        &self,
        runner_id: &str,
        req: &PollRequest<'_>,
    ) -> Result<RunnerReport, String> {
        match runner_id {
            CLAUDE_CODE_RUNNER_ID => ClaudeStdRunner {
                config: self.config,
            }
            .poll(req),
            LEGACY_BB_RUNNER => LegacyBbRunner {
                config: self.config,
                home: self.home,
            }
            .poll(req),
            _ => Err(render_refusal(&unknown_runner_refusal(
                "seating.runner",
                runner_id,
            ))),
        }
    }

    pub(super) fn end(&self, runner_id: &str, req: &EndRequest<'_>) -> Result<(), String> {
        match runner_id {
            CLAUDE_CODE_RUNNER_ID => ClaudeStdRunner {
                config: self.config,
            }
            .end(req),
            LEGACY_BB_RUNNER => LegacyBbRunner {
                config: self.config,
                home: self.home,
            }
            .end(req),
            _ => Err(render_refusal(&unknown_runner_refusal(
                "seating.runner",
                runner_id,
            ))),
        }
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
            let prefix = if rc.options.is_empty() {
                String::from("seating.options")
            } else {
                format!("seating.roles.{role}.options")
            };
            check_claude_opts(&prefix, &seating.effective_options(role))?;
        }
    }
    Ok(())
}

fn check_known_id(path: &str, id: &str) -> Result<(), Refusal> {
    if id == CLAUDE_CODE_RUNNER_ID || id == LEGACY_BB_RUNNER {
        Ok(())
    } else {
        Err(unknown_runner_refusal(path, id))
    }
}

fn unknown_runner_refusal(path: &str, id: &str) -> Refusal {
    cli_refusal(
        "UNKNOWN_RUNNER",
        format!("{path}: unknown runner {id:?}"),
        format!("Use one of the known runners: {CLAUDE_CODE_RUNNER_ID:?}."),
    )
}

fn check_claude_opts(prefix: &str, opts: &BTreeMap<String, ExactJson>) -> Result<(), Refusal> {
    parse_claude_options(prefix, opts)
        .map(drop)
        .map_err(|(opt_path, msg)| {
            cli_refusal(
                "INVALID_SEATING",
                format!("{opt_path}: {msg}"),
                format!("Fix {opt_path} in telar.config.ts for {CLAUDE_CODE_RUNNER_ID}."),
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
        let addr = SeatAddress {
            installation: req.seat.installation.clone(),
            seat: req.seat.seat.clone(),
        };
        let issuer = GrantIssuer::from_roster(self.config.spec.roster(), "telar.std");
        let started = now_utc_ms()?;
        let out = exec_cmd(
            &issuer,
            Some("telar.std"),
            ClaudeCodeRunner::DEFAULT_BIN,
            &args,
            (
                vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())],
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
        let fallback_ref = req
            .runner_ref
            .map_or_else(|| format!("claude:{}", req.seat.seat), ToOwned::to_owned);
        let (started_iso, ended_iso) = (format_utc_iso(started), format_utc_iso(ended));
        let timing = ClaudeTurnTiming {
            started_at: &started_iso,
            ended_at: &ended_iso,
            turn_seq: req.turn_seq,
        };
        parse_claude_report(out.stdout(), &fallback_ref, &opts, timing)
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
        check_claude_opts("seating.options", req.options).map_err(|r| render_refusal(&r))?;
        Ok(())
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
        if let Some(existing) =
            find_bb_thread(self.config, &req.seat.seat, &req.seat.role, &threads)
        {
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
        let work = if snap.turn_marker == "completedTurns:0" || snap.turn_marker == "turn:0" {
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
            labels: BTreeMap::from([
                (String::from("runner"), String::from("bb")),
                (String::from("thread"), snap.id.clone()),
            ]),
            work,
        })
    }

    fn end(&self, req: &EndRequest<'_>) -> Result<(), String> {
        let out = run_bb_cmd(
            self.config,
            &BbProjection::archive_args(req.runner_ref),
            Vec::new(),
            None,
        )?;
        if out.exit_code() != 0 {
            return Err(format!(
                "RUNNER_ERROR: bb thread archive {} failed: {}",
                req.runner_ref,
                out.stderr().trim()
            ));
        }
        Ok(())
    }
}

impl LegacyBbRunner<'_> {
    fn spawn(&self, req: &WakeRequest<'_>) -> Result<RunnerReport, String> {
        let rel = format!("seats/{}/start.md", req.seat.seat);
        let start_only = req.prompt.split("\n\n").next().unwrap_or(&req.prompt);
        self.home
            .state_files()?
            .write_string(&rel, &format!("{start_only}\n"))
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let prompt_file = self
            .home
            .state_dir
            .join(&rel)
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 prompt path"))?
            .to_owned();
        let spec = bb_spawn_spec(self.config, &req.seat.seat, &req.seat.role, prompt_file);
        let addr = SeatAddress {
            installation: req.seat.installation.clone(),
            seat: req.seat.seat.clone(),
        };
        let out = run_bb_cmd(
            self.config,
            &BbProjection::spawn_args(&spec),
            vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())],
            None,
        )?;
        if out.exit_code() != 0 {
            return Err(format!(
                "RUNNER_ERROR: bb thread spawn failed: {}",
                out.stderr().trim()
            ));
        }
        let spawned =
            BbProjection::parse_spawn(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))?;
        let state = match spawned.status {
            ThreadStatus::Busy => RunnerState::Working,
            ThreadStatus::Idle => RunnerState::Idle,
        };
        Ok(RunnerReport {
            runner_ref: spawned.id.clone(),
            state,
            labels: BTreeMap::from([
                (String::from("runner"), String::from("bb")),
                (String::from("thread"), spawned.id),
            ]),
            work: Vec::new(),
        })
    }

    fn tell(&self, req: &WakeRequest<'_>, thread_id: &str) -> Result<RunnerReport, String> {
        let addr = SeatAddress {
            installation: req.seat.installation.clone(),
            seat: req.seat.seat.clone(),
        };
        let out = run_bb_cmd(
            self.config,
            &BbProjection::tell_args(thread_id),
            vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())],
            Some(&req.prompt),
        )?;
        if out.exit_code() != 0 {
            return Err(format!(
                "RUNNER_ERROR: bb thread tell {thread_id} failed: {}",
                out.stderr().trim()
            ));
        }
        Ok(RunnerReport {
            runner_ref: thread_id.to_owned(),
            state: RunnerState::Idle,
            labels: BTreeMap::new(),
            work: Vec::new(),
        })
    }
}

fn bb_spawn_spec(config: &HostConfig, seat: &str, role: &str, prompt_file: String) -> BbSpawnSpec {
    let rc = config.seating.roles.get(role);
    BbSpawnSpec {
        title: BbProjection::thread_title(&config.name, seat, role),
        prompt_file,
        project: config.seating.project.clone(),
        parent_thread: config.seating.parent_thread.clone(),
        environment: config.seating.environment.clone(),
        provider: rc
            .and_then(|r| r.provider.as_ref())
            .or(config.seating.provider.as_ref())
            .cloned(),
        model: rc
            .and_then(|r| r.model.as_ref())
            .or(config.seating.model.as_ref())
            .cloned(),
        effort: rc
            .and_then(|r| r.effort.as_ref())
            .or(config.seating.effort.as_ref())
            .cloned(),
        options: Vec::new(),
    }
}

fn list_bb_threads(config: &HostConfig) -> Result<Vec<ThreadSnapshot>, String> {
    let out = run_bb_cmd(
        config,
        &BbProjection::list_args(config.seating.parent_thread.as_deref()),
        Vec::new(),
        None,
    )?;
    if out.exit_code() != 0 {
        return Err(format!(
            "RUNNER_ERROR: bb thread list failed: {}",
            out.stderr().trim()
        ));
    }
    BbProjection::parse_thread_list(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))
}

fn find_bb_thread<'a>(
    config: &HostConfig,
    seat: &str,
    role: &str,
    threads: &'a [ThreadSnapshot],
) -> Option<&'a ThreadSnapshot> {
    if let Some(fixed_id) = config
        .seating
        .roles
        .get(role)
        .and_then(|r| r.thread_id.as_deref())
    {
        return threads.iter().find(|t| t.id == fixed_id);
    }
    let prefix = BbProjection::thread_prefix(&config.name, seat);
    threads.iter().find(|t| t.title.starts_with(&prefix))
}

fn run_bb_cmd(
    config: &HostConfig,
    args: &[String],
    env: Vec<(String, String)>,
    stdin: Option<&str>,
) -> Result<CommandOutput, String> {
    let allowed = AllowedCommand::new(&config.seating.bb_bin, args.to_vec()).map_err(|e| {
        format!(
            "RUNNER_ERROR: invalid command {:?}: {e}",
            config.seating.bb_bin
        )
    })?;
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
    let kind = PowerKind::Process {
        allowed_execs: vec![allowed],
    };
    let refuse_grant = || {
        grantee.map_or_else(
            || format!("RUNNER_ERROR: command {executable:?} not granted"),
            |g| render_refusal(&grant_refused_refusal(g, executable)),
        )
    };
    let grant = issuer.issue(kind).map_err(|_grant_err| refuse_grant())?;
    let power = ProcessPower::from_grant(grant).map_err(|_grant_err| refuse_grant())?;
    let mut req = CommandRequest::new(executable, args.to_vec())
        .with_env(env)
        .with_cwd(cwd.to_path_buf());
    if let Some(input) = stdin {
        req = req.with_stdin(input);
    }
    power.run_command(&req).map_err(|err| match err {
        ProcessError::NotFound { executable } => render_refusal(&not_found_refusal(&executable)),
        ProcessError::CommandNotGranted { .. } => refuse_grant(),
        ProcessError::InvalidLine { .. }
        | ProcessError::Spawn { .. }
        | ProcessError::TimedOut { .. }
        | ProcessError::Crashed { .. }
        | ProcessError::Io { .. } => {
            format!("RUNNER_ERROR: {err}")
        }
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

fn grant_refused_refusal(grantee: &str, executable: &str) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!("grantee {grantee:?} is not granted process execution for {executable:?}"),
        format!(
            "Add {{ executable: {executable:?}, argsPrefix: [] }} to roster.grants[{grantee:?}].process."
        ),
    )
}

fn not_found_refusal(executable: &str) -> Refusal {
    cli_refusal(
        "RUNNER_NOT_FOUND",
        format!("runner executable {executable:?} was not found"),
        format!(
            "Install {executable} on PATH or configure a different seating.runner (or manual: true on each role)."
        ),
    )
}
