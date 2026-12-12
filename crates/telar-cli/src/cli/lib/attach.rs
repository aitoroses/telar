use super::{
    Streams,
    acp_client::build_evidence,
    completion,
    config::{HostConfig, ProfileConfig},
    context::{Context, seat_address},
    draft::{OpenedTrail, TrailMode, close_plugins, engine_err, open_trail_from},
    home::{CliEnv, InstallationHome, SeatHoldFile, files_for_dir},
    host::load_host_state,
    host_runner::granted_process,
    plugins::InstallationSource,
    refusal::render_refusal,
    runner_impl::{RunnerRegistry, now_utc_ms},
};
use clap::Args;
use clap_complete::engine::ArgValueCandidates;
use core::slice;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    path::{Path, PathBuf},
};
use telar_core::{
    protocol::{CaseId, CasesSpec, NonEmptyString, data_map_to_value},
    seat::{SeatId, SeatKey, SeatPhase},
    trail::{Work, WorkOutcome},
};
use telar_powers::{
    files::FilesError,
    process::{CommandRequest, ExitCode, current_pid, is_pid_alive},
};
use telar_std::host::{
    RunnerState, SeatRef, format_utc_iso, recorded_ref, seat_held_surface, set_seat_held,
};

pub(super) const TERMINAL_SURFACE_ID: &str = "telar.std/surface/terminal/1";

#[derive(Args)]
pub(super) struct AttachArgs {
    #[arg(value_name = "SEAT", add = ArgValueCandidates::new(completion::seats), help = "The seat (<seat> or <instance>/<seat>)")]
    pub seat: String,
    #[arg(long, help = "Cancel any active turn immediately before attaching")]
    pub now: bool,
    #[arg(long, value_name = "SURFACE", help = "Surface plugin id")]
    pub surface: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct AttachCmd {
    executable: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<String>,
}

struct AttachCtx<'a> {
    reg: &'a RunnerRegistry<'a>,
    cfg: &'a HostConfig,
    home: &'a InstallationHome,
}

struct Attached {
    sref: SeatRef,
    role: String,
    surface: String,
}

type Target = (InstallationHome, PathBuf, SeatId);
type SessionPick = (ProfileConfig, String);

fn holder_alive(hold: &SeatHoldFile) -> bool {
    is_pid_alive(hold.pid)
        || hold
            .child_pid
            .map_or_else(|| hold.launch_at_ms.is_some(), is_pid_alive)
}

pub(super) fn is_force_cancel_requested(h: &InstallationHome, seat: &str) -> Result<bool, String> {
    Ok(h.read_seat_hold(seat)?
        .is_some_and(|f| f.force && holder_alive(&f)))
}

fn live_seat_hold(
    t: &mut OpenedTrail,
    h: &InstallationHome,
    sid: &SeatId,
) -> Result<Option<String>, String> {
    let Some(surface) = t
        .engine
        .seats()
        .get(sid)
        .and_then(seat_held_surface)
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    if h.read_seat_hold(sid.as_str())?
        .is_some_and(|f| holder_alive(&f))
    {
        return Ok(Some(surface));
    }
    set_seat_held(&mut t.engine, sid, None).map_err(|e| engine_err(&e))?;
    h.remove_seat_hold(sid.as_str())?;
    Ok(None)
}

fn with_trail<T>(
    t: &mut OpenedTrail,
    cs: &CasesSpec,
    f: impl FnOnce(&mut OpenedTrail) -> Result<T, String>,
) -> Result<T, String> {
    t.begin_write()?;
    let res = t.sync_from_store(slice::from_ref(cs)).and_then(|()| f(t));
    match res {
        Ok(v) => t.commit().map(|()| v).inspect_err(|_| t.rollback()),
        Err(e) => {
            t.rollback();
            Err(e)
        }
    }
}

pub(super) fn start_turn_unless_held(
    t: &mut OpenedTrail,
    cs: &CasesSpec,
    h: &InstallationHome,
    sid: &SeatId,
    mark: impl FnOnce(bool) -> Result<(), String>,
) -> Result<bool, String> {
    with_trail(t, cs, |tr| {
        let free = live_seat_hold(tr, h, sid)?.is_none();
        mark(free).map(|()| free)
    })
}

pub(super) fn claim_seat_hold(
    t: &mut OpenedTrail,
    cs: &CasesSpec,
    h: &InstallationHome,
    sid: &SeatId,
    (hold, surface): (&SeatHoldFile, &str),
) -> Result<(), String> {
    let mut wrote = false;
    let res = with_trail(t, cs, |tr| {
        if let Some(by) = live_seat_hold(tr, h, sid)? {
            return Err(format!("SEAT_HELD: {sid} held by {by}"));
        }
        h.write_seat_hold(sid.as_str(), hold)?;
        wrote = true;
        set_seat_held(&mut tr.engine, sid, Some(surface)).map_err(|e| engine_err(&e))
    })
    .map(drop);
    if res.is_err() && wrote {
        drop(h.remove_seat_hold(sid.as_str()));
    }
    res
}

pub(super) fn release_seat_hold(
    t: &mut OpenedTrail,
    cs: &CasesSpec,
    h: &InstallationHome,
    sid: &SeatId,
    owner_pid: u32,
) -> Result<(), String> {
    with_trail(t, cs, |tr| {
        if h.read_seat_hold(sid.as_str())?
            .is_some_and(|f| f.pid == owner_pid)
        {
            set_seat_held(&mut tr.engine, sid, None).map_err(|e| engine_err(&e))?;
            h.remove_seat_hold(sid.as_str())?;
        }
        Ok(())
    })
}

pub(super) fn seat_turn_running(h: &InstallationHome, seat: &str) -> Result<bool, String> {
    Ok(h.read_seat_state(seat)?.last_state == RunnerState::Working && h.is_host_running()?)
}

pub(super) fn cmd_attach<O: Write, E: Write>(
    a: &AttachArgs,
    e: &CliEnv,
    s: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    run_attach(a, e, s.err).or_else(|m| s.failed(&m))
}

fn resolve_target(raw: &str, cli: &CliEnv) -> Result<Target, String> {
    let rr = |r| render_refusal(&r);
    if seat_address(cli).map_err(rr)?.is_some() {
        return Err(String::from("SEAT_VIEW_REFUSED: TELAR_SEAT set"));
    }
    let mut env = cli.clone();
    let seat = raw.split_once('/').map_or(raw, |(i, s)| {
        env.explicit_instance = Some(i.to_owned());
        s
    });
    let sid = SeatId::new(seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    let ctx = Context::resolve(&env).map_err(rr)?;
    let home = ctx.home(&env).map_err(rr)?;
    let dir = ctx.require_config_dir(&env).map_err(rr)?;
    Ok((home, dir, sid))
}

fn prepare_attach(
    cfg: &HostConfig,
    t: &OpenedTrail,
    sid: &SeatId,
    surface: Option<&str>,
) -> Result<Attached, String> {
    let r = t
        .engine
        .seats()
        .get(sid)
        .ok_or_else(|| format!("UNKNOWN_SEAT: {sid}"))?;
    if r.phase() != SeatPhase::Active {
        return Err(format!("SEAT_CLOSED: {sid}"));
    }
    let role = r.role().as_str().to_owned();
    if cfg.seating.effective_profiles(&role).is_empty() {
        return Err(format!(
            "ATTACH_UNSUPPORTED: role {role} has no runtime profile"
        ));
    }
    Ok(Attached {
        sref: SeatRef {
            installation: cfg.name.clone(),
            seat: sid.as_str().to_owned(),
            role: role.clone(),
            binding: r.binding().clone(),
        },
        role,
        surface: surface.unwrap_or(TERMINAL_SURFACE_ID).to_owned(),
    })
}

fn pick_session(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    sid: &SeatId,
    role: &str,
) -> Result<SessionPick, String> {
    let state = ac.home.read_seat_state(sid.as_str())?;
    let profiles = ac.cfg.seating.effective_profiles(role);
    let idx = state
        .active_profile_index
        .checked_rem(profiles.len())
        .unwrap_or(0);
    let p = profiles
        .get(idx)
        .ok_or_else(|| format!("ATTACH_UNSUPPORTED: role {role} has no runtime profile"))?;
    let legacy = (profiles.len() == 1 && state.profile_sessions.is_empty())
        .then(|| recorded_ref(&t.engine, sid))
        .flatten();
    let sess = state
        .profile_sessions
        .get(&p.key())
        .cloned()
        .or(legacy)
        .ok_or_else(|| format!("NO_SESSION: {sid}"))?;
    Ok((p.clone(), sess))
}

fn wait_for_running_turn(h: &InstallationHome, sid: &SeatId) -> Result<(), String> {
    if !seat_turn_running(h, sid.as_str())? {
        return Ok(());
    }
    let sf = h.state_files()?;
    let mut w = sf
        .watch(&format!("seats/{sid}.json"))
        .map_err(|e| format!("STATE_ERROR: {e}"))?;
    w.add_dir_json(&sf, ".", &["seats"])
        .map_err(|e| format!("STATE_ERROR: {e}"))?;
    while seat_turn_running(h, sid.as_str())? && w.recv().is_ok() {}
    Ok(())
}

fn run_attach<E: Write>(args: &AttachArgs, env: &CliEnv, err: &mut E) -> Result<ExitCode, String> {
    let (home, dir, sid) = resolve_target(&args.seat, env)?;
    let loaded = load_host_state(&dir)?;
    let mut trail = open_trail_from(&home, TrailMode::ReadWriteLazy, InstallationSource::None)?;
    let reg = RunnerRegistry::new(&loaded.config, &home);
    let ac = AttachCtx {
        reg: &reg,
        cfg: &loaded.config,
        home: &home,
    };
    let at = prepare_attach(ac.cfg, &trail, &sid, args.surface.as_deref())?;
    let cs = ac.cfg.spec.cases();
    let pid = current_pid();
    let mut hold = SeatHoldFile {
        pid,
        force: args.now,
        requested_at_ms: now_utc_ms()?,
        attached_at_ms: None,
        launch_at_ms: None,
        child_pid: None,
    };
    claim_seat_hold(&mut trail, cs, &home, &sid, (&hold, &at.surface))?;
    let res = run_held(&ac, &mut trail, (&sid, &at), &mut hold);
    let rel = release_seat_hold(&mut trail, cs, &home, &sid, pid);
    close_plugins(&trail.plugins, err).map_err(|e| e.to_string())?;
    res.and_then(|c| rel.map(|()| c))
}

fn run_held(
    ac: &AttachCtx<'_>,
    t: &mut OpenedTrail,
    (sid, at): (&SeatId, &Attached),
    hold: &mut SeatHoldFile,
) -> Result<ExitCode, String> {
    wait_for_running_turn(ac.home, sid)?;
    t.sync_from_store(slice::from_ref(ac.cfg.spec.cases()))?;
    let (p, sess) = pick_session(ac, t, sid, &at.role)?;
    let after = now_utc_ms()?;
    hold.attached_at_ms = Some(after);
    let pv =
        json!({ "runtime": p.runtime, "account": p.account, "cfg": data_map_to_value(&p.cfg) });
    let ws = ac.cfg.checkout_dir.display().to_string();
    let base = json!({ "runtime": p.runtime, "profile": pv, "session": sess, "workspace": ws });
    let code = exec_attach(ac, t, (sid, at, &p, &sess), (&base, hold))?;
    record_attach_work(ac, t, (sid, &p, &sess), (&base, after, now_utc_ms()?))?;
    Ok(code)
}

fn exec_attach(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    (sid, at, p, sess): (&SeatId, &Attached, &ProfileConfig, &str),
    (base, hold): (&Value, &mut SeatHoldFile),
) -> Result<ExitCode, String> {
    let res = ac
        .reg
        .call_runtime(&t.engine, sid.as_str(), "runtime:resume-cmd", base.clone())?;
    if res.is_null() {
        return Err(format!("ATTACH_UNSUPPORTED: {}", p.runtime));
    }
    let scfg = ac
        .cfg
        .surfaces
        .get(&at.surface)
        .map_or_else(|| json!({}), data_map_to_value);
    let sa = json!({ "surface": at.surface, "cfg": scfg, "seat": at.sref, "session": sess, "workspace": base.get("workspace"), "resumeCmd": res });
    let raw = ac
        .reg
        .call_runtime(&t.engine, sid.as_str(), "surface:attach", sa)?;
    let cmd: AttachCmd = serde_json::from_value(raw.get("command").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("INVALID_SURFACE: {e}"))?;
    if raw.get("mode").and_then(Value::as_str) != Some("inherited-tty") || cmd.executable.is_empty()
    {
        return Err(String::from("INVALID_SURFACE: needs inherited-tty mode"));
    }
    let seat_env = [(String::from("TELAR_SEAT"), format!("{}/{sid}", ac.cfg.name))];
    let env: Vec<_> = cmd.env.into_iter().chain(seat_env).collect();
    let cwd = cmd
        .cwd
        .as_deref()
        .map_or(ac.cfg.checkout_dir.as_path(), Path::new)
        .to_path_buf();
    let req = CommandRequest::new(&cmd.executable, cmd.args.clone())
        .with_env(env)
        .with_cwd(cwd);
    let power = granted_process(&cmd.executable, &cmd.args)?;
    hold.launch_at_ms = Some(now_utc_ms()?);
    ac.home.write_seat_hold(sid.as_str(), hold)?;
    power
        .attach_to_inherited(&req, &mut |child| {
            hold.child_pid = Some(child);
            ac.home.write_seat_hold(sid.as_str(), hold)
        })
        .map_err(|e| format!("ATTACH_FAILED: {e}"))
}

fn read_transcript(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    sid: &SeatId,
    base: &Value,
) -> Result<Option<String>, String> {
    let tv = ac.reg.call_runtime(
        &t.engine,
        sid.as_str(),
        "runtime:transcript-path",
        base.clone(),
    )?;
    let tp = tv.get("path").and_then(Value::as_str).map(Path::new);
    let Some((dir, name)) = tp.and_then(|pt| Some((pt.parent()?, pt.file_name()?.to_str()?)))
    else {
        return Ok(None);
    };
    match files_for_dir(dir)?.read_to_string(name) {
        Ok(raw) => Ok(Some(raw)),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(err) => Err(format!("TRANSCRIPT_ERROR: {err}")),
    }
}

fn attach_cases(t: &OpenedTrail, sid: &SeatId) -> Vec<CaseId> {
    let mut cs: BTreeSet<CaseId> = t
        .engine
        .seat_debts(sid)
        .iter()
        .map(|d| d.case_id().clone())
        .collect();
    if let Some(rec) = t.engine.seats().get(sid)
        && let SeatKey::Case { case_id } = rec.binding()
    {
        cs.insert(case_id.clone());
    }
    cs.into_iter().collect()
}

fn record_attach_work(
    ac: &AttachCtx<'_>,
    trail: &mut OpenedTrail,
    (sid, prof, sess): (&SeatId, &ProfileConfig, &str),
    (base, after, ended): (&Value, i64, i64),
) -> Result<(), String> {
    let tr = read_transcript(ac, trail, sid, base)?;
    let args = json!({ "runtime": prof.runtime, "profile": base.get("profile"), "session": sess, "workspace": base.get("workspace"), "afterMs": after, "transcript": tr });
    let sv = ac
        .reg
        .call_runtime(&trail.engine, sid.as_str(), "runtime:since", args)?;
    let ne = |s: &str| NonEmptyString::new(s).map_err(|err| format!("ATTACH_FAILED: {err}"));
    with_trail(trail, ac.cfg.spec.cases(), |tr| {
        let work = Work {
            id: ne(&format!("{sess}:attach-{after}"))?,
            started_at: ne(&format_utc_iso(after))?,
            ended_at: ne(&format_utc_iso(ended.max(after)))?,
            evidence: (!sv.is_null()).then(|| build_evidence(&sv)).flatten(),
            cases: attach_cases(tr, sid),
            outcome: Some(WorkOutcome::Done),
            profile: Some(ne(&prof.key())?),
            session: Some(ne(sess)?),
        };
        tr.engine.record_work(sid, work).map_err(|e| engine_err(&e))
    })?;
    ac.home.remove_turn(sid.as_str())?;
    ac.home.clear_runner_failure(sid.as_str())?;
    ac.home.clear_stuck_notice(sid.as_str())
}
