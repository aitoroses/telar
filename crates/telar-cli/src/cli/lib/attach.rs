use super::acp_client::build_evidence;
use super::attach_transcript::{Appended, Snapshot, physical_dir};
use super::config::{HostConfig, ProfileConfig};
use super::context::{Context, seat_address};
use super::draft::{OpenedTrail, TrailMode, close_plugins, engine_err, open_trail_with};
use super::home::{CliEnv, InstallationHome, files_for_dir};
use super::host::{load_host_state, mint_clock_power};
use super::host_runner::{attach_ok, granted_process};
use super::refusal::render_refusal;
use super::runner_impl::RunnerRegistry;
use super::seat_hold::{SeatHoldFile, claim_seat_hold, release_seat_hold, with_trail};
use super::seat_state::{SeatGuard, guard_seat, is_seat_busy, read_seat_state_opt};
use super::{Streams, completion};
use clap::Args;
use clap_complete::engine::ArgValueCandidates;
use core::cell::RefCell;
use core::{slice, time::Duration};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use telar_core::protocol::{CaseId, CasesSpec, NonEmptyString, data_map_to_value};
use telar_core::seat::{SeatId, SeatKey, SeatPhase, SeatRecord};
use telar_core::trail::{Work, WorkOutcome};
use telar_core::world::Clock;
use telar_powers::files::{FilesError, watch_publication};
use telar_powers::process::{CommandRequest, ExitCode, current_pid};
use telar_scenario::plugin::PluginHost;
use telar_std::host::{SeatRef, SeatRunnerState, format_utc_iso};

#[derive(Args)]
pub(super) struct AttachArgs {
    #[arg(value_name = "SEAT", add = ArgValueCandidates::new(completion::attach_targets), help = "Seat id or role with one active seat, optionally prefixed by <instance>/")]
    pub seat: String,
    #[arg(long, help = "Cancel the seat's running turn instead of waiting")]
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
    sid: &'a SeatId,
    wall: &'a dyn Clock,
}

impl AttachCtx<'_> {
    fn call(&self, t: &OpenedTrail, point: &str, args: Value) -> Result<Value, String> {
        self.reg
            .call_runtime(&t.engine, self.sid.as_str(), point, args)
    }
}

fn surface_cfg(cfg: &HostConfig, id: Option<&str>) -> Value {
    let cfg = id.and_then(|id| cfg.surfaces.get(id));
    cfg.map_or_else(|| json!({}), data_map_to_value)
}

pub(super) fn cmd_attach<O: Write, E: Write>(
    a: &AttachArgs,
    e: &CliEnv,
    s: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    run_attach(a, e, s.err).or_else(|m| s.failed(&m))
}

type Target = (InstallationHome, PathBuf, SeatId);
pub(super) type Admitted = (String, Option<String>);

pub(super) fn resolve_target(raw: &str, cli: &CliEnv, verb: &str) -> Result<Target, String> {
    let rr = |r| render_refusal(&r);
    if seat_address(cli).map_err(rr)?.is_some() {
        return Err(format!(
            "SEAT_VIEW_REFUSED: ask the operator to run telar {verb}"
        ));
    }
    let mut env = cli.clone();
    let seat = raw.split_once('/').map_or(raw, |(i, s)| {
        env.explicit_instance = Some(i.to_owned());
        s
    });
    let sid = SeatId::new(seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    let ctx = Context::resolve(&env).map_err(rr)?;
    let home = ctx.home(&env).map_err(rr)?;
    Ok((home, ctx.require_config_dir(&env).map_err(rr)?, sid))
}

pub(super) fn describe_target(name: &str, binding: &SeatKey) -> String {
    match binding {
        SeatKey::All => name.to_owned(),
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => {
            format!("{name} ({case_id})")
        }
        SeatKey::Field { field, value } => {
            let key = field.as_str().escape_debug();
            let text = value.as_str().escape_debug();
            format!("{name} ({key}={text})")
        }
    }
}

fn select_seat(trail: &OpenedTrail, instance: &str, target: SeatId) -> Result<SeatId, String> {
    let seats = trail.engine.seats();
    if seats.contains_key(&target) {
        return Ok(target);
    }
    let matches: Vec<_> = seats
        .iter()
        .filter(|(_, seat)| {
            seat.phase() == SeatPhase::Active && seat.role().as_str() == target.as_str()
        })
        .collect();
    match matches.as_slice() {
        [] => Err(format!("UNKNOWN_SEAT: {target}")),
        [(id, _)] => Ok((*id).clone()),
        _ => {
            let choices = matches
                .into_iter()
                .map(|(id, seat)| describe_target(&format!("{instance}/{id}"), seat.binding()))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "AMBIGUOUS_SEAT: {target} has several active seats. Choose one of {choices}"
            ))
        }
    }
}

fn prepare_attach(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    surface: Option<&str>,
) -> Result<(SeatRef, String), String> {
    let sid = ac.sid;
    let Some(r) = t.engine.seats().get(sid) else {
        return Err(format!("UNKNOWN_SEAT: {sid}"));
    };
    if r.phase() != SeatPhase::Active {
        return Err(format!("SEAT_CLOSED: {sid}"));
    }
    let role = r.role().as_str().to_owned();
    if ac.cfg.seating.effective_profiles(&role).is_empty() {
        return Err(format!("ATTACH_UNSUPPORTED: {role} has no runtime profile"));
    }
    let surface = surface.or_else(|| ac.cfg.seating.role_surface(&role));
    let sref = SeatRef {
        installation: ac.cfg.name.clone(),
        seat: sid.as_str().to_owned(),
        role,
        binding: r.binding().clone(),
    };
    let (id, mode) = admit_surface(ac.reg, t, (ac.cfg, sid.as_str()), surface)?;
    match mode.as_deref() {
        None | Some("inherited-tty") => Ok((sref, id)),
        Some(mode) => Err(format!(
            "ATTACH_UNSUPPORTED: {id} opens a {mode} surface, which telar attach does not open yet"
        )),
    }
}

pub(super) fn admit_surface(
    reg: &RunnerRegistry<'_>,
    t: &OpenedTrail,
    (cfg, sid): (&HostConfig, &str),
    surface: Option<&str>,
) -> Result<Admitted, String> {
    let args = json!({ "surface": surface, "cfg": surface_cfg(cfg, surface) });
    let res = reg.call_runtime(&t.engine, sid, "install:surface-admit", args)?;
    let issues = res.get("issues").unwrap_or(&res);
    let mode = res.get("mode").map(Value::as_str);
    let ok = res.get("ok") == Some(&Value::Bool(true));
    match (res.get("surface").and_then(Value::as_str), mode) {
        (Some(id), None) if ok => Ok((id.to_owned(), None)),
        (Some(id), Some(Some(mode))) if ok => Ok((id.to_owned(), Some(mode.to_owned()))),
        _ => Err(format!("INVALID_SURFACE: {issues}")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionScope {
    Settled,
    InFlight,
}

pub(super) fn pick_session(
    (cfg, home): (&HostConfig, &InstallationHome),
    t: &OpenedTrail,
    target: (&SeatId, &str),
) -> Result<(ProfileConfig, String), String> {
    pick_session_in_scope((cfg, home), t, target, SessionScope::Settled)
}

pub(super) fn pick_session_in_scope(
    (cfg, home): (&HostConfig, &InstallationHome),
    t: &OpenedTrail,
    (sid, role): (&SeatId, &str),
    scope: SessionScope,
) -> Result<(ProfileConfig, String), String> {
    let state = read_seat_state_opt(home, sid.as_str())?;
    pick_session_from_in_scope(cfg, t, (sid, role), state.as_ref(), scope)
}

pub(super) fn pick_session_from(
    cfg: &HostConfig,
    t: &OpenedTrail,
    (sid, role): (&SeatId, &str),
    state: Option<&SeatRunnerState>,
) -> Result<(ProfileConfig, String), String> {
    pick_session_from_in_scope(cfg, t, (sid, role), state, SessionScope::Settled)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HolderPresence {
    Empty,
    Present,
}

fn in_flight_session(
    profiles: &[ProfileConfig],
    state: Option<&SeatRunnerState>,
    scope: SessionScope,
    holder: HolderPresence,
) -> Option<(ProfileConfig, String)> {
    let st = state?;
    let active = (scope == SessionScope::InFlight || st.active_pgid.is_some())
        && holder == HolderPresence::Empty;
    active
        .then(|| profiles.get(st.active_profile_index))
        .flatten()
        .and_then(|p| {
            st.profile_sessions
                .get(&p.key())
                .map(|s| (p.clone(), s.clone()))
        })
}

fn pick_session_from_in_scope(
    cfg: &HostConfig,
    t: &OpenedTrail,
    (sid, role): (&SeatId, &str),
    state: Option<&SeatRunnerState>,
    scope: SessionScope,
) -> Result<(ProfileConfig, String), String> {
    let profiles = cfg.seating.effective_profiles(role);
    let seat = t
        .engine
        .seats()
        .get(sid)
        .ok_or_else(|| format!("UNKNOWN_SEAT: {sid}"))?;
    let value = |name: &str| {
        NonEmptyString::new(name)
            .ok()
            .and_then(|key| seat.holder().get(&key))
            .map(NonEmptyString::as_str)
    };
    let Some(session) = value("ref") else {
        let holder = if value("runner").is_some()
            || value("runtime").is_some()
            || value("account").is_some()
        {
            HolderPresence::Present
        } else {
            HolderPresence::Empty
        };
        return in_flight_session(profiles, state, scope, holder)
            .ok_or_else(|| format!("NO_SESSION: {sid} has no session"));
    };
    let saved = state.map(|s| &s.profile_sessions);
    let owner = (value("runtime"), value("account"));
    let mut matching = profiles.iter().filter(|p| {
        let legacy = saved.is_none_or(BTreeMap::is_empty) && profiles.len() == 1;
        let agrees = saved
            .and_then(|m| m.get(&p.key()))
            .is_some_and(|s| s == session);
        match owner {
            (Some(runtime), Some(account)) => {
                p.runtime == runtime && p.account == account && (agrees || legacy)
            }
            (None, None) => legacy || (agrees && saved.is_some_and(|m| m.len() == 1)),
            _ => false,
        }
    });
    match (matching.next(), matching.next(), value("runner")) {
        (Some(profile), None, None) => Ok((profile.clone(), session.to_owned())),
        _ => Err(format!(
            "NO_SESSION: {sid} has no unique configured profile for its recorded session"
        )),
    }
}

fn hold_ready(h: &InstallationHome, sid: &SeatId, pid: u32) -> Result<bool, String> {
    match h.read_seat_hold(sid.as_str())? {
        Some(f) if f.pid == pid => {
            Ok(h.read_hold_ready(sid.as_str())? == Some(pid) || !h.is_host_running()?)
        }
        _ => Err(format!("SEAT_HELD: the hold on {sid} was cleared")),
    }
}

fn wait_until_ready(h: &InstallationHome, sid: &SeatId, pid: u32) -> Result<SeatGuard, String> {
    wait_for_guard(
        || {
            if !hold_ready(h, sid, pid)? {
                return Ok(None);
            }
            match guard_seat(h, sid.as_str()) {
                Err(e) if is_seat_busy(&e) && h.is_host_running()? => Ok(None),
                held => held.map(Some).map_err(|e| format!("ATTACH_BLOCKED: {e}")),
            }
        },
        || {
            watch_publication(&h.state_files()?, &format!("holds/{sid}.ready"))
                .map_err(|e| format!("STATE_ERROR: {e}"))
        },
    )
}

fn wait_for_guard<T, W: Fn(Duration) -> Result<bool, FilesError>>(
    mut acquire: impl FnMut() -> Result<Option<T>, String>,
    watch: impl FnOnce() -> Result<W, String>,
) -> Result<T, String> {
    if let Some(guard) = acquire()? {
        return Ok(guard);
    }
    let wait = watch()?;
    loop {
        if let Some(guard) = acquire()? {
            return Ok(guard);
        }
        wait(Duration::from_millis(250)).map_err(|e| format!("STATE_ERROR: {e}"))?;
    }
}

fn run_attach<E: Write>(args: &AttachArgs, env: &CliEnv, err: &mut E) -> Result<ExitCode, String> {
    let (home, dir, sid) = resolve_target(&args.seat, env, "attach")?;
    let loaded = load_host_state(&dir)?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
    let mut trail = open_trail_with(&home, TrailMode::ReadWriteLazy, plugins, None)?;
    let (reg, wall) = (
        RunnerRegistry::new(&loaded.config, &home),
        mint_clock_power()?,
    );
    let res = select_seat(&trail, &home.name, sid).and_then(|sid| {
        let ac = AttachCtx {
            reg: &reg,
            cfg: &loaded.config,
            home: &home,
            sid: &sid,
            wall: &wall,
        };
        attach_held(&ac, &mut trail, args)
    });
    close_plugins(&trail.plugins, err).map_err(|e| e.to_string())?;
    res
}

fn attach_held(
    ac: &AttachCtx<'_>,
    trail: &mut OpenedTrail,
    args: &AttachArgs,
) -> Result<ExitCode, String> {
    let (sref, surface) = prepare_attach(ac, trail, args.surface.as_deref())?;
    let hold_key = (ac.cfg.spec.cases(), ac.home, ac.sid);
    let pid = current_pid();
    let mut hold = SeatHoldFile {
        pid,
        force: args.now,
        requested_at_ms: ac.wall.now_utc_ms().as_i64(),
        attached_at_ms: None,
        child_pid: None,
    };
    claim_seat_hold(trail, hold_key, (&hold, &surface))?;
    let res = run_held(ac, trail, (&sref, &surface), &mut hold);
    let rel = release_seat_hold(trail, hold_key, (pid, ac.wall));
    res.and_then(|()| rel.map(|()| ExitCode::SUCCESS))
}

fn run_held(
    ac: &AttachCtx<'_>,
    t: &mut OpenedTrail,
    at: (&SeatRef, &str),
    hold: &mut SeatHoldFile,
) -> Result<(), String> {
    drop(authorized(ac, t, hold.pid)?);
    let (p, sess) = pick_session((ac.cfg, ac.home), t, (ac.sid, &at.0.role))?;
    let after = ac.wall.now_utc_ms().as_i64();
    hold.attached_at_ms = Some(after);
    let pv =
        json!({ "runtime": p.runtime, "account": p.account, "cfg": data_map_to_value(&p.cfg) });
    let ws = ac.home.ensure_seat_root(ac.sid.as_str())?.work;
    let ws = ws.display().to_string();
    let base = json!({ "runtime": p.runtime, "profile": pv, "session": sess, "workspace": ws });
    let (mut cmd, claim) = surface_command(ac, t, at, &base)?;
    let bound = claim.map(|c| bind_transcript(ac, t, (&base, &c), &mut cmd));
    exec_attach(ac, t, cmd, hold)?;
    let through = ac.wall.now_utc_ms().as_i64().max(after);
    let seen = bound.map(|b| b.and_then(|(cwd, s)| Some((cwd, s.appended()?))));
    let _locked = authorized(ac, t, hold.pid)?;
    let ended = ac.wall.now_utc_ms().as_i64();
    let sv = match seen {
        None => legacy_since(ac, t, &base, after)?,
        Some(seen) => bound_since(ac, t, &base, (after, through), seen),
    };
    record_attach_work(ac, t, (&p, &sess), (after, ended), &sv)
}

fn authorized(ac: &AttachCtx<'_>, t: &mut OpenedTrail, pid: u32) -> Result<SeatGuard, String> {
    let locked = wait_until_ready(ac.home, ac.sid, pid)?;
    t.sync_from_store(slice::from_ref(ac.cfg.spec.cases()))?;
    attach_ok(&t.engine, ac.home, ac.sid).map(|()| locked)
}

type Surfaced = (AttachCmd, Option<Claim>);
pub(super) type Resumed = (Value, Option<Claim>);

pub(super) struct Claim {
    pub(super) root_env: String,
    pub(super) resume_root: Option<String>,
}

pub(super) fn resume_meta(
    reg: &RunnerRegistry<'_>,
    t: &OpenedTrail,
    (sref, base): (&SeatRef, &Value),
) -> Result<Resumed, String> {
    let mut resume = base.clone();
    if let Some(m) = resume.as_object_mut() {
        m.insert(String::from("seat"), json!(sref));
        if let Some(guide) = reg.role_guide(&sref.role) {
            m.insert(String::from("roleGuide"), Value::String(guide));
        }
    }
    let mut res = reg.call_runtime(&t.engine, &sref.seat, "runtime:resume-cmd", resume)?;
    if res.is_null() {
        return Err("ATTACH_UNSUPPORTED: the runtime has no resume command".into());
    }
    let marker = res
        .as_object_mut()
        .and_then(|m| m.remove("transcriptRootEnv"));
    let claim = marker.map(|v| {
        let root_env = v.as_str().unwrap_or_default().to_owned();
        let root = res.get("env").and_then(|e| e.get(&root_env)?.as_str());
        let resume_root = root.map(ToOwned::to_owned);
        Claim {
            root_env,
            resume_root,
        }
    });
    Ok((res, claim))
}

fn surface_command(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    (sref, surface): (&SeatRef, &str),
    base: &Value,
) -> Result<Surfaced, String> {
    let (res, claim) = resume_meta(ac.reg, t, (sref, base))?;
    let (cfg, ws) = (surface_cfg(ac.cfg, Some(surface)), base.get("workspace"));
    let sa = json!({ "surface": surface, "cfg": cfg, "seat": sref, "session": base.get("session"), "workspace": ws, "resumeCmd": res });
    let raw = ac.call(t, "surface:attach", sa)?;
    let mut cmd: AttachCmd =
        serde_json::from_value(raw.get("command").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("INVALID_SURFACE: {e}"))?;
    if raw.get("mode").and_then(Value::as_str) != Some("inherited-tty") || cmd.executable.is_empty()
    {
        return Err(String::from("INVALID_SURFACE: needs inherited-tty mode"));
    }
    let ws = ws.and_then(Value::as_str).unwrap_or(".");
    cmd.cwd.get_or_insert_with(|| ws.to_owned());
    Ok((cmd, claim))
}

fn bind_transcript(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    (base, claim): (&Value, &Claim),
    cmd: &mut AttachCmd,
) -> Option<(String, Snapshot)> {
    let cwd = physical_dir(cmd.cwd.as_deref()?)?;
    cmd.cwd = Some(cwd.clone());
    let (root, path) = claimed_transcript((ac.reg, t, ac.sid.as_str()), (base, claim), &cwd)?;
    let in_cmd = cmd.env.get(&claim.root_env).map(String::as_str);
    (in_cmd == Some(root.as_str())).then_some(())?;
    Some((cwd, Snapshot::capture(&root, &path)?))
}

pub(super) fn claimed_transcript(
    (reg, t, seat): (&RunnerRegistry<'_>, &OpenedTrail, &str),
    (base, claim): (&Value, &Claim),
    cwd: &str,
) -> Option<(String, String)> {
    let env = base.get("profile")?.get("cfg")?.get("env")?;
    let root = env.get(&claim.root_env)?.as_str()?;
    if claim.resume_root.as_deref() != Some(root) || !Path::new(root).is_absolute() {
        return None;
    }
    let mut args = base.clone();
    args.as_object_mut()?
        .insert(String::from("context"), json!({ "cwd": cwd }));
    let reply = reg
        .call_runtime(&t.engine, seat, "runtime:transcript-path", args)
        .ok()?;
    Some((root.to_owned(), reply.get("path")?.as_str()?.to_owned()))
}

fn exec_attach(
    ac: &AttachCtx<'_>,
    t: &mut OpenedTrail,
    cmd: AttachCmd,
    hold: &mut SeatHoldFile,
) -> Result<(), String> {
    let seat_env = (
        String::from("TELAR_SEAT"),
        format!("{}/{}", ac.cfg.name, ac.sid),
    );
    let req = CommandRequest::new(&cmd.executable, cmd.args.clone())
        .with_env(cmd.env.into_iter().chain([seat_env]).collect())
        .with_cwd(PathBuf::from(cmd.cwd.unwrap_or_default()));
    let power = granted_process(&cmd.executable, &cmd.args)?;
    let mut on_spawn = |child| {
        hold.child_pid = Some(child);
        with_trail(t, ac.cfg.spec.cases(), |_| {
            ac.home.write_seat_hold(ac.sid.as_str(), hold)
        })
    };
    let ran = power.attach_to_inherited(&req, &mut on_spawn);
    ran.map(drop).map_err(|e| format!("ATTACH_FAILED: {e}"))
}

fn read_transcript(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    base: &Value,
) -> Result<Option<String>, String> {
    let tv = ac.call(t, "runtime:transcript-path", base.clone())?;
    let tp = tv.get("path").and_then(Value::as_str).map(Path::new);
    let Some((dir, name)) = tp.and_then(|p| Some((p.parent()?, p.file_name()?.to_str()?))) else {
        return Ok(None);
    };
    match files_for_dir(dir)?.read_to_string(name) {
        Ok(raw) => Ok(Some(raw)),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(err) => Err(format!("TRANSCRIPT_ERROR: {err}")),
    }
}

fn legacy_since(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    base: &Value,
    after: i64,
) -> Result<Value, String> {
    let tr = read_transcript(ac, t, base)?;
    let mut args = base.clone();
    if let Some(m) = args.as_object_mut() {
        m.insert(String::from("afterMs"), json!(after));
        m.insert(String::from("transcript"), json!(tr));
    }
    ac.call(t, "runtime:since", args)
}

fn bound_since(
    ac: &AttachCtx<'_>,
    t: &OpenedTrail,
    base: &Value,
    (after, through): (i64, i64),
    seen: Option<(String, Appended)>,
) -> Value {
    let Some((cwd, a)) = seen else {
        return Value::Null;
    };
    let mut args = base.clone();
    if let Some(m) = args.as_object_mut() {
        let context = json!({ "cwd": cwd, "throughMs": through, "priorLines": a.prior_lines });
        m.insert(String::from("afterMs"), json!(after));
        m.insert(String::from("transcript"), json!(a.text));
        m.insert(String::from("context"), context);
    }
    ac.call(t, "runtime:since", args).unwrap_or(Value::Null)
}

fn attach_cases(t: &OpenedTrail, sid: &SeatId) -> Vec<CaseId> {
    let debts = t.engine.seat_debts(sid);
    let mut cs: BTreeSet<CaseId> = debts.iter().map(|d| d.case_id().clone()).collect();
    if let Some(SeatKey::Case { case_id }) = t.engine.seats().get(sid).map(SeatRecord::binding) {
        cs.insert(case_id.clone());
    }
    cs.into_iter().collect()
}

fn record_attach_work(
    ac: &AttachCtx<'_>,
    trail: &mut OpenedTrail,
    (prof, sess): (&ProfileConfig, &str),
    (after, ended): (i64, i64),
    sv: &Value,
) -> Result<(), String> {
    let ne = |s: &str| NonEmptyString::new(s).map_err(|err| format!("ATTACH_FAILED: {err}"));
    let work = Work {
        id: ne(&format!("{sess}:attach-{after}"))?,
        started_at: ne(&format_utc_iso(after))?,
        ended_at: ne(&format_utc_iso(ended.max(after)))?,
        evidence: build_evidence(sv),
        cases: Vec::new(),
        outcome: Some(WorkOutcome::Done),
        profile: Some(ne(&prof.key())?),
        session: Some(ne(sess)?),
    };
    write_attach_work(trail, (ac.cfg.spec.cases(), ac.sid, ac.wall), work)?;
    let seat = ac.sid.as_str();
    ac.home.remove_turn(seat)?;
    ac.home.clear_runner_failure(seat)?;
    ac.home.clear_stuck_notice(seat)
}

pub(super) fn write_attach_work(
    t: &mut OpenedTrail,
    (cs, sid, wall): (&CasesSpec, &SeatId, &dyn Clock),
    work: Work,
) -> Result<(), String> {
    with_trail(t, cs, |tr| {
        tr.advance_to_wall(wall, None);
        let cases = attach_cases(tr, sid);
        let recorded = tr.engine.record_work(sid, Work { cases, ..work });
        recorded.map(drop).map_err(|e| engine_err(&e))
    })
}

#[cfg(test)]
mod tests {
    use super::{CaseId, NonEmptyString, SeatKey, describe_target};
    use core::cell::Cell;
    use telar_core::protocol::{FieldName, ProtocolName};

    #[test]
    fn ready_guard_needs_no_watcher_and_registration_cannot_miss_readiness() {
        let registered = Cell::new(false);
        let waited = Cell::new(false);
        let watch = || {
            registered.set(true);
            Ok(|_| {
                waited.set(true);
                Ok(true)
            })
        };
        assert_eq!(super::wait_for_guard(|| Ok(Some(1)), watch), Ok(1));
        assert!(!registered.get());
        let mut probes = [None, Some(2)].into_iter();
        assert_eq!(
            super::wait_for_guard(|| Ok(probes.next().unwrap()), watch),
            Ok(2)
        );
        assert!(registered.get());
        assert!(!waited.get());
    }

    #[test]
    fn attach_options_distinguish_projects_and_ancestors_on_one_line() {
        let project = SeatKey::Field {
            field: FieldName::new("project").unwrap(),
            value: NonEmptyString::new("alpha\nbeta\t\u{1b}").unwrap(),
        };
        assert_eq!(
            describe_target("reviewer", &project),
            r"reviewer (project=alpha\nbeta\t\u{1b})"
        );
        let parent = SeatKey::Ancestor {
            protocol: ProtocolName::new("review").unwrap(),
            case_id: CaseId::new("c-000001").unwrap(),
        };
        assert_eq!(
            describe_target("acme/s-000001", &parent),
            "acme/s-000001 (c-000001)"
        );
        assert_eq!(describe_target("reviewer", &SeatKey::All), "reviewer");
    }
}
