use super::config::{HostConfig, RoleSeatingConfig};
use super::home::InstallationHome;
use super::refusal::{cli_refusal, render_refusal};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::path::Path;
use telar_core::case::{DebtSubject, OpenDebt, SeatDelivery, SeatMessage};
use telar_core::protocol::{ExactJson, parse_exact_json};
use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
use telar_powers::process::{CommandOutput, CommandRequest, ProcessError, ProcessPower};
use telar_std::host::{
    BbProjection, BbSpawnSpec, ClaudeCodeRunner, ClaudeTurnResult, ClaudeTurnSpec, LocalSeatState,
    NudgePhase, PassOutcome, SeatAddress, SeatCli, SeatRunnerKind, SeatWork, TELAR_SEAT_ENV,
    TellKind, ThreadSnapshot, ToldRecord, decide_pass, nudge_prompt, start_prompt,
};

#[derive(Debug, Clone)]
pub(super) struct ActiveSeatInfo {
    pub id: String,
    pub role: String,
    pub work: SeatWork,
    pub debt_lines: Vec<String>,
    pub unread_lines: Vec<String>,
}

enum ExecError {
    Setup(String),
    Process(ProcessError),
}

fn exec_granted_command(
    executable: &str,
    args: &[String],
    env: Vec<(String, String)>,
    cwd: Option<&Path>,
    stdin: Option<&str>,
) -> Result<CommandOutput, ExecError> {
    let allowed = AllowedCommand::new(executable, args.to_vec()).map_err(|e| {
        ExecError::Setup(format!("RUNNER_ERROR: invalid command {executable:?}: {e}"))
    })?;
    let kind = PowerKind::Process {
        allowed_execs: vec![allowed],
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|e| ExecError::Setup(e.to_string()))?;
    let power = ProcessPower::from_grant(grant).map_err(|e| ExecError::Setup(e.to_string()))?;
    let mut req = CommandRequest::new(executable, args.to_vec()).with_env(env);
    if let Some(dir) = cwd {
        req = req.with_cwd(dir.to_path_buf());
    }
    if let Some(input) = stdin {
        req = req.with_stdin(input);
    }
    power.run_command(&req).map_err(ExecError::Process)
}

fn run_granted_command(
    executable: &str,
    args: &[String],
    env: Vec<(String, String)>,
    cwd: Option<&Path>,
    stdin: Option<&str>,
) -> Result<CommandOutput, String> {
    exec_granted_command(executable, args, env, cwd, stdin).map_err(|err| match err {
        ExecError::Setup(msg) => msg,
        ExecError::Process(e) => format!("RUNNER_ERROR: {e}"),
    })
}

fn run_runner_command(
    config: &HostConfig,
    runner: SeatRunnerKind,
    args: &[String],
    env: Vec<(String, String)>,
    stdin: Option<&str>,
) -> Result<CommandOutput, String> {
    let executable = match runner {
        SeatRunnerKind::Bb => config.seating.bb_bin.as_str(),
        SeatRunnerKind::ClaudeCode => config.seating.claude_bin.as_str(),
    };
    exec_granted_command(executable, args, env, Some(&config.checkout_dir), stdin).map_err(|err| {
        match err {
            ExecError::Setup(msg) => msg,
            ExecError::Process(e) => format_runner_process_error(runner, e),
        }
    })
}

fn format_runner_process_error(runner: SeatRunnerKind, err: ProcessError) -> String {
    match err {
        ProcessError::NotFound { executable } => missing_runner_refusal(runner, &executable),
        ProcessError::CommandNotGranted { .. }
        | ProcessError::InvalidLine { .. }
        | ProcessError::Spawn { .. }
        | ProcessError::TimedOut { .. }
        | ProcessError::Crashed { .. }
        | ProcessError::Io { .. } => format!("RUNNER_ERROR: {err}"),
    }
}

fn missing_runner_refusal(runner: SeatRunnerKind, executable: &str) -> String {
    let (name, bin_key, other) = match runner {
        SeatRunnerKind::Bb => ("bb", "seating.bbBin", "claude"),
        SeatRunnerKind::ClaudeCode => ("claude", "seating.claudeBin", "bb"),
    };
    let message = format!("{name} runner {executable:?} was not found");
    let fix = format!(
        "Install {name} on PATH, set {bin_key} in telar.config.ts, or configure seating.runner: {other:?} (or manual: true on each role)."
    );
    render_refusal(&cli_refusal("RUNNER_NOT_FOUND", message, fix))
}

pub(super) fn observe_check_command(
    cmd: &[String],
    check: &str,
    args: &Value,
    cwd: &Path,
) -> Result<Option<bool>, String> {
    let Some((exe, rest)) = cmd.split_first() else {
        return Ok(None);
    };
    let payload = json!({"check": check, "args": args}).to_string();
    let out = run_granted_command(exe, rest, Vec::new(), Some(cwd), Some(&payload))?;
    if out.exit_code() != 0 {
        return Err(format!(
            "CHECK_ERROR: {check} observer exited {}: {}",
            out.exit_code(),
            out.stderr().trim()
        ));
    }
    let trimmed = out.stdout().trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = parse_exact_json(trimmed)
        .map_err(|e| format!("CHECK_ERROR: invalid observer JSON for {check}: {e}"))?;
    match parsed.get("ok") {
        Some(ExactJson::Bool(ok)) => Ok(Some(*ok)),
        Some(ExactJson::Null) | None => Ok(None),
        Some(_) => Err(format!(
            "CHECK_ERROR: observer reply ok must be boolean or null for {check}"
        )),
    }
}

pub(super) fn run_seat_nudge_pass(
    config: &HostConfig,
    home: &InstallationHome,
    seats: &[ActiveSeatInfo],
) -> Result<(), String> {
    let needs_bb = seats
        .iter()
        .any(|s| runner_for_role(config, &s.role) == SeatRunnerKind::Bb);
    let bb_threads = if needs_bb {
        list_bb_threads(config)?
    } else {
        Vec::new()
    };
    for seat in seats {
        match runner_for_role(config, &seat.role) {
            SeatRunnerKind::Bb => pass_bb_seat(config, home, seat, &bb_threads)?,
            SeatRunnerKind::ClaudeCode => pass_claude_seat(config, home, seat)?,
        }
    }
    Ok(())
}

pub(super) fn archive_ended_bb_threads(
    config: &HostConfig,
    ended: &[(String, String)],
) -> Result<(), String> {
    let bb_ended: Vec<&(String, String)> = ended
        .iter()
        .filter(|(_, role)| runner_for_role(config, role) == SeatRunnerKind::Bb)
        .collect();
    if bb_ended.is_empty() {
        return Ok(());
    }
    let threads = list_bb_threads(config)?;
    for (seat_id, role) in bb_ended {
        if role_cfg(config, role)
            .and_then(|r| r.thread_id.as_ref())
            .is_some()
        {
            continue;
        }
        let prefix = BbProjection::thread_prefix(&config.name, seat_id);
        if let Some(thread) = threads.iter().find(|t| t.title.starts_with(&prefix)) {
            let args = BbProjection::archive_args(&thread.id);
            let out = run_runner_command(config, SeatRunnerKind::Bb, &args, Vec::new(), None)?;
            if out.exit_code() != 0 {
                return Err(format!(
                    "RUNNER_ERROR: bb thread archive {} failed: {}",
                    thread.id,
                    out.stderr().trim()
                ));
            }
        }
    }
    Ok(())
}

fn list_bb_threads(config: &HostConfig) -> Result<Vec<ThreadSnapshot>, String> {
    let args = BbProjection::list_args(config.seating.parent_thread.as_deref());
    let out = run_runner_command(config, SeatRunnerKind::Bb, &args, Vec::new(), None)?;
    if out.exit_code() != 0 {
        return Err(format!(
            "RUNNER_ERROR: bb thread list failed: {}",
            out.stderr().trim()
        ));
    }
    BbProjection::parse_thread_list(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))
}

fn pass_bb_seat(
    config: &HostConfig,
    home: &InstallationHome,
    seat: &ActiveSeatInfo,
    threads: &[ThreadSnapshot],
) -> Result<(), String> {
    let thread = find_bb_thread(config, seat, threads);
    let Some(snapshot) = thread else {
        return spawn_bb_seat(config, home, seat);
    };
    let prev = home.read_told(&seat.id)?;
    let outcome =
        decide_pass(prev.as_ref(), &seat.work, snapshot).map_err(|e| format!("HOST_ERROR: {e}"))?;
    match outcome {
        PassOutcome::SkipBusy | PassOutcome::NoOp => Ok(()),
        PassOutcome::RecordOnly { record } | PassOutcome::MarkStuck { record } => {
            home.write_told(&record)
        }
        PassOutcome::Tell {
            kind,
            digest,
            record,
        } => {
            tell_bb_seat(config, seat, &snapshot.id, kind, &digest)?;
            home.write_told(&record)
        }
    }
}

fn find_bb_thread<'a>(
    config: &HostConfig,
    seat: &ActiveSeatInfo,
    threads: &'a [ThreadSnapshot],
) -> Option<&'a ThreadSnapshot> {
    if let Some(fixed_id) = role_cfg(config, &seat.role).and_then(|r| r.thread_id.as_deref()) {
        return threads.iter().find(|t| t.id == fixed_id);
    }
    let prefix = BbProjection::thread_prefix(&config.name, &seat.id);
    threads.iter().find(|t| t.title.starts_with(&prefix))
}

fn current_telar_bin() -> Result<String, String> {
    let exe = env::current_exe()
        .map_err(|e| format!("HOST_ERROR: cannot resolve current telar binary: {e}"))?;
    exe.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| String::from("HOST_ERROR: non-UTF-8 current telar binary path"))
}

fn write_start_prompt(
    home: &InstallationHome,
    seat: &ActiveSeatInfo,
    cli: SeatCli<'_>,
) -> Result<String, String> {
    let state_files = home.state_files()?;
    let rel_prompt = format!("seats/{}/start.md", seat.id);
    state_files
        .write_string(&rel_prompt, &format!("{}\n", start_prompt(cli)))
        .map_err(|e| format!("STATE_ERROR: {e}"))?;
    home.state_dir
        .join(&rel_prompt)
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 prompt path"))
        .map(ToOwned::to_owned)
}

fn spawn_bb_seat(
    config: &HostConfig,
    home: &InstallationHome,
    seat: &ActiveSeatInfo,
) -> Result<(), String> {
    if !seat.work.has_work() {
        return Ok(());
    }
    let addr = SeatAddress {
        installation: config.name.clone(),
        seat: seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let prompt_file = write_start_prompt(home, seat, cli)?;
    let spec = build_bb_spawn_spec(config, seat, prompt_file);
    let args = BbProjection::spawn_args(&spec);
    let env = vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())];
    let out = run_runner_command(config, SeatRunnerKind::Bb, &args, env, None)?;
    if out.exit_code() != 0 {
        return Err(format!(
            "RUNNER_ERROR: bb thread spawn failed: {}",
            out.stderr().trim()
        ));
    }
    let spawned =
        BbProjection::parse_spawn(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))?;
    let digest = seat.work.digest().map_err(|e| format!("HOST_ERROR: {e}"))?;
    home.write_told(&ToldRecord {
        seat: seat.id.clone(),
        thread: spawned.id,
        digest,
        told_turn: spawned.turn_marker,
        phase: NudgePhase::WokenOnce,
    })
}

fn build_bb_spawn_spec(
    config: &HostConfig,
    seat: &ActiveSeatInfo,
    prompt_file: String,
) -> BbSpawnSpec {
    let rc = role_cfg(config, &seat.role);
    let pick = |role_val: Option<&String>, def_val: Option<&String>| role_val.or(def_val).cloned();
    let options = rc.map_or_else(
        || config.seating.options.clone(),
        |r| {
            if r.options.is_empty() {
                config.seating.options.clone()
            } else {
                r.options.clone()
            }
        },
    );
    BbSpawnSpec {
        title: BbProjection::thread_title(&config.name, &seat.id, &seat.role),
        prompt_file,
        project: config.seating.project.clone(),
        parent_thread: config.seating.parent_thread.clone(),
        environment: config.seating.environment.clone(),
        provider: pick(
            rc.and_then(|r| r.provider.as_ref()),
            config.seating.provider.as_ref(),
        ),
        model: pick(
            rc.and_then(|r| r.model.as_ref()),
            config.seating.model.as_ref(),
        ),
        effort: pick(
            rc.and_then(|r| r.effort.as_ref()),
            config.seating.effort.as_ref(),
        ),
        options,
    }
}

fn tell_bb_seat(
    config: &HostConfig,
    seat: &ActiveSeatInfo,
    thread_id: &str,
    kind: TellKind,
    digest: &str,
) -> Result<(), String> {
    let addr = SeatAddress {
        installation: config.name.clone(),
        seat: seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let body = nudge_prompt(cli, kind, digest, &seat.debt_lines, &seat.unread_lines);
    let args = BbProjection::tell_args(thread_id);
    let env = vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())];
    let out = run_runner_command(config, SeatRunnerKind::Bb, &args, env, Some(&body))?;
    if out.exit_code() != 0 {
        return Err(format!(
            "RUNNER_ERROR: bb thread tell {thread_id} failed: {}",
            out.stderr().trim()
        ));
    }
    Ok(())
}

fn pass_claude_seat(
    config: &HostConfig,
    home: &InstallationHome,
    seat: &ActiveSeatInfo,
) -> Result<(), String> {
    let mut local = read_local_seat_state(home, &seat.id)?;
    let snapshot = ThreadSnapshot {
        id: format!("claude:{}", seat.id),
        title: format!("telar {} {} · {}", config.name, seat.id, seat.role),
        status: local.status,
        turn_marker: format!("completedTurns:{}", local.completed_turns),
    };
    let prev = home.read_told(&seat.id)?;
    let outcome = decide_pass(prev.as_ref(), &seat.work, &snapshot)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    match outcome {
        PassOutcome::SkipBusy | PassOutcome::NoOp => Ok(()),
        PassOutcome::RecordOnly { record } | PassOutcome::MarkStuck { record } => {
            home.write_told(&record)
        }
        PassOutcome::Tell {
            kind,
            digest,
            record,
        } => {
            let result = invoke_claude_turn(config, seat, &local, kind, &digest)?;
            local.completed_turns = local.completed_turns.saturating_add(1);
            if let Some(sid) = result.session_id {
                local.session_id = Some(sid);
            }
            write_local_seat_state(home, &seat.id, &local)?;
            home.write_told(&record)
        }
    }
}

fn invoke_claude_turn(
    config: &HostConfig,
    seat: &ActiveSeatInfo,
    local: &LocalSeatState,
    kind: TellKind,
    digest: &str,
) -> Result<ClaudeTurnResult, String> {
    let addr = SeatAddress {
        installation: config.name.clone(),
        seat: seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let prompt = if local.session_id.is_none() && kind == TellKind::Work {
        format!(
            "{}\n\n{}",
            start_prompt(cli),
            nudge_prompt(cli, kind, digest, &seat.debt_lines, &seat.unread_lines)
        )
    } else {
        nudge_prompt(cli, kind, digest, &seat.debt_lines, &seat.unread_lines)
    };
    let rc = role_cfg(config, &seat.role);
    let spec = ClaudeTurnSpec {
        prompt,
        session_id: local.session_id.clone(),
        model: rc
            .and_then(|r| r.model.as_ref())
            .or(config.seating.model.as_ref())
            .cloned(),
        effort: rc
            .and_then(|r| r.effort.as_ref())
            .or(config.seating.effort.as_ref())
            .cloned(),
    };
    let args = ClaudeCodeRunner::turn_args(&spec);
    let env = vec![(TELAR_SEAT_ENV.to_owned(), addr.format_env())];
    let out = run_runner_command(config, SeatRunnerKind::ClaudeCode, &args, env, None)?;
    if out.exit_code() != 0 {
        return Err(format!(
            "RUNNER_ERROR: claude turn failed (exit {}): {}",
            out.exit_code(),
            out.stderr().trim()
        ));
    }
    ClaudeCodeRunner::parse_turn_output(out.stdout()).map_err(|e| format!("RUNNER_ERROR: {e}"))
}

fn read_local_seat_state(home: &InstallationHome, seat: &str) -> Result<LocalSeatState, String> {
    let state = home.state_files()?;
    let rel = format!("seats/{seat}.json");
    if !state
        .exists(&rel)
        .map_err(|e| format!("STATE_ERROR: {e}"))?
    {
        return Ok(LocalSeatState::default());
    }
    let raw = state
        .read_to_string(&rel)
        .map_err(|e| format!("STATE_ERROR: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("STATE_ERROR: invalid seat state {rel}: {e}"))
}

fn write_local_seat_state(
    home: &InstallationHome,
    seat: &str,
    local: &LocalSeatState,
) -> Result<(), String> {
    let state = home.state_files()?;
    let rel = format!("seats/{seat}.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(local).map_err(|e| e.to_string())?
    );
    state
        .write_string(&rel, &text)
        .map_err(|e| format!("STATE_ERROR: {e}"))
}

fn role_cfg<'a>(config: &'a HostConfig, role: &str) -> Option<&'a RoleSeatingConfig> {
    config.seating.roles.get(role)
}

fn runner_for_role(config: &HostConfig, role: &str) -> SeatRunnerKind {
    role_cfg(config, role)
        .and_then(|r| r.runner)
        .unwrap_or(config.seating.runner)
}

pub(super) type BuiltSeatWork = (SeatWork, Vec<String>, Vec<String>);

pub(super) fn build_seat_work(
    seat: &str,
    debts: &[OpenDebt],
    messages: &[SeatMessage],
) -> BuiltSeatWork {
    let mut debt_items = Vec::new();
    let mut debt_lines = Vec::new();
    for debt in debts {
        if !debt.is_waiting() {
            continue;
        }
        debt_items.push(debt_exact_json(debt));
        debt_lines.push(describe_debt(debt));
    }
    let mut unread_items = Vec::new();
    let mut unread_lines = Vec::new();
    for msg in messages {
        if let SeatDelivery::Delivered { rendered, read } = &msg.delivery
            && !read
        {
            unread_items.push(unread_exact_json(msg, rendered));
            unread_lines.push(format!(
                "- unread {} {} on case {}",
                msg.message_kind, msg.message, msg.case_id
            ));
        }
    }
    (
        SeatWork {
            seat: seat.to_owned(),
            debts: debt_items,
            unread: unread_items,
        },
        debt_lines,
        unread_lines,
    )
}

fn debt_exact_json(debt: &OpenDebt) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        String::from("case"),
        ExactJson::String(debt.case_id().as_str().to_owned()),
    );
    map.insert(
        String::from("role"),
        ExactJson::String(debt.role().as_str().to_owned()),
    );
    map.insert(
        String::from("shape"),
        ExactJson::String(debt.shape().as_str().to_owned()),
    );
    let variants = debt.variants().map_or(ExactJson::Null, |vs| {
        ExactJson::Array(vs.iter().cloned().map(ExactJson::String).collect())
    });
    map.insert(String::from("variants"), variants);
    map.insert(String::from("waiting"), ExactJson::Bool(debt.is_waiting()));
    if let DebtSubject::Message(id) = debt.subject() {
        map.insert(
            String::from("message"),
            ExactJson::String(id.as_str().to_owned()),
        );
    }
    if let Some(label) = debt.seat_label() {
        let mut lmap = BTreeMap::new();
        lmap.insert(
            String::from("key"),
            ExactJson::String(label.key().as_str().to_owned()),
        );
        let vals = label
            .values()
            .iter()
            .map(|v| ExactJson::String(v.as_str().to_owned()))
            .collect();
        lmap.insert(String::from("values"), ExactJson::Array(vals));
        map.insert(String::from("seatLabel"), ExactJson::Object(lmap));
    }
    ExactJson::Object(map)
}

fn unread_exact_json(msg: &SeatMessage, rendered: &str) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        String::from("case"),
        ExactJson::String(msg.case_id.as_str().to_owned()),
    );
    map.insert(
        String::from("kind"),
        ExactJson::String(msg.message_kind.as_str().to_owned()),
    );
    map.insert(
        String::from("message"),
        ExactJson::String(msg.message.as_str().to_owned()),
    );
    map.insert(String::from("text"), ExactJson::String(rendered.to_owned()));
    ExactJson::Object(map)
}

fn describe_debt(debt: &OpenDebt) -> String {
    let msg = match debt.subject() {
        DebtSubject::Message(id) => format!(" (message {id})"),
        DebtSubject::State => String::new(),
    };
    format!(
        "- {} owes `{}` on case {}{}",
        debt.role(),
        debt.shape().as_str(),
        debt.case_id(),
        msg
    )
}
