use super::Streams;
use super::args::Format;
use super::context::{Context, seat_address};
use super::draft::{OpenedTrail, TrailMode, open_trail_from};
use super::home::{CliEnv, InstallationHome, Links, RegisteredEntry, Terminal};
use super::host::mint_clock_power;
use super::plugins::InstallationSource;
use super::query::{SectionTarget, cache_for, evaluate_sections, open_readonly_store};
use super::refusal::cli_refusal;
use super::seat_identity::{is_manual_seat, merged_seat_holder};
use super::show::{StuckDetail, append_missing_note, case_gate_status_on_engine};
use super::watch::{
    StateWatch, WatchEnv, WatchFlow, WatchFrame, WatchMode, WatchSource, case_key,
    open_context_watcher, run_loop, run_loop_with, story_key,
};
use super::{default_evaluators, default_validators};
use anstream::{AutoStream, ColorChoice};
use anstyle::{AnsiColor, Style as Ansi};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use telar_core::case::{
    CasePhase, CaseSnapshot, Refusal, ReplayError, ReplayedWorld, replay_from_store_with,
    replay_view_from_store_with,
};
use telar_core::case::{CaseProgress, Engine, OpenDebt};
use telar_core::protocol::{
    CaseId, CasesSpec, RoleName, TypeSchema, TypeSchemaKind, is_valid_instance_name,
};
use telar_core::seat::{Principal, SeatId};
use telar_core::seat::{SeatKey, SeatPhase, SeatRecord};
use telar_core::trail::{Entry, Seq, StoreError, StoredEntry, TrailStore};
use telar_core::world::ManualClock;
use telar_core::world::{AllowedCommand, Clock, GrantIssuer, PowerKind, TimestampMs};
use telar_powers::process::{CommandRequest, ExitCode, ProcessPower};
use telar_std::host::{CaseSeatStatus, CaseStatus, RunnerState, TurnRecord, classify_case_status};
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{
    CaseInputs, DataMode, InstanceVocab, StoryMode, case_with_data, missing_need_reason, story,
};
use telar_view::build::{
    ChildCase, case_cost_from_index, case_title_with_spec, collect_advisory_checks,
    format_missing_need_with,
};
use telar_view::doc::{CaseStatusDoc, SkippedInstance};
use telar_view::layout::{Layout, Toggle};
use telar_view::render::{self, FieldError, Line, Span, Style};

const MAX_CANDIDATES: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CaseMode {
    Summary,
    Data,
    Story(StoryMode),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PagerMode {
    Auto,
    Never,
}

pub(super) struct CaseCmd {
    pub(super) query: Vec<String>,
    pub(super) mode: CaseMode,
    pub(super) fields: Vec<String>,
    pub(super) pager: PagerMode,
    pub(super) watch: WatchMode,
    pub(super) format: Format,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Single,
    Multi,
}

pub(super) struct Loaded {
    pub(super) instance: String,
    pub(super) home: InstallationHome,
    pub(super) world: ReplayedWorld,
    pub(super) visible: Option<BTreeSet<CaseId>>,
    pub(super) viewer_seat: Option<SeatId>,
    pub(super) vocab: InstanceVocab,
}

type CaseEngine = Engine<SqliteTrailStore, ManualClock>;
struct CaseCtx {
    instance: String,
    home: InstallationHome,
    opened: OpenedTrail,
    visible: Option<BTreeSet<CaseId>>,
    viewer_seat: Option<SeatId>,
}

type Qualified<'a> = (&'a str, Vec<String>);
type Hit<'a> = (usize, &'a CaseSnapshot, i64);
type CaseRef<'a> = (&'a str, &'a CaseEngine, &'a CaseSnapshot);
type PickOpts = (TimestampMs, CaseMode, super::release::CachePolicy);
type SeatDebt = (SeatId, OpenDebt);
type Seats = BTreeMap<SeatId, SeatRecord>;
type StrMap<'a, T> = &'a BTreeMap<String, T>;

pub(super) fn qualifier_conflict(query: &[String], flag_instance: &str) -> Result<(), String> {
    match split_qualifier(query) {
        Some((inst, _)) if inst != flag_instance => Err(format!(
            "instance qualifier {inst:?} disagrees with -i {flag_instance:?}"
        )),
        Some(_) | None => Ok(()),
    }
}

pub(super) fn split_qualifier(query: &[String]) -> Option<Qualified<'_>> {
    let (inst, rest) = query.first()?.split_once('/')?;
    is_valid_instance_name(inst).then(|| {
        let head = (!rest.is_empty()).then(|| rest.to_owned());
        (
            inst,
            head.into_iter()
                .chain(query.iter().skip(1).cloned())
                .collect(),
        )
    })
}

pub(super) fn cmd_case<O: Write, E: Write>(
    cmd: &CaseCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cmd.watch == WatchMode::Watch {
        return watch_case(cmd, cli_env, streams);
    }
    let resolved = match resolve_case(&cmd.query, cmd.mode, cli_env) {
        Ok(found) => found,
        Err(refusal) => return streams.refused(&refusal),
    };
    emit_case(
        cmd,
        &resolved.inputs,
        resolved.now,
        &cli_env.terminal,
        streams,
    )
}

struct ResolvedCase {
    inputs: CaseInputs,
    now: TimestampMs,
    phase: CasePhase,
}

fn watch_case<O: Write, E: Write>(
    cmd: &CaseCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let watcher = match open_context_watcher(cli_env, StateWatch::TrailAndState) {
        Ok(watcher) => watcher,
        Err(refusal) => return streams.refused(&refusal),
    };
    run_loop(watcher, cmd.format, &cli_env.terminal, streams, |_err| {
        render_case_frame(cmd, cli_env)
    })
}

pub fn watch_case_with_source<S: WatchSource, O: Write, E: Write>(
    env: WatchEnv,
    query: &[String],
    source: S,
    out: &mut O,
    err: &mut E,
) -> io::Result<ExitCode> {
    let cli_env = env.into_cli_env();
    let cmd = CaseCmd {
        query: query.to_vec(),
        mode: CaseMode::Summary,
        fields: Vec::new(),
        pager: PagerMode::Never,
        watch: WatchMode::Watch,
        format: Format::Json,
    };
    let mut streams = Streams::new(out, err, Format::Json);
    run_loop_with(
        Some(source),
        cmd.format,
        &cli_env.terminal,
        &mut streams,
        |_err| render_case_frame(&cmd, &cli_env),
    )
}

fn render_case_frame(cmd: &CaseCmd, cli_env: &CliEnv) -> io::Result<Result<WatchFrame, Refusal>> {
    let resolved = match resolve_case(&cmd.query, cmd.mode, cli_env) {
        Ok(found) => found,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let lay = layout(&cli_env.terminal, resolved.now);
    let (key, prep) = match cmd.mode {
        CaseMode::Story(mode) => {
            let doc = story(&resolved.inputs, mode);
            let key = story_key(&doc)?;
            let prep = prepare(&doc, &cmd.fields, cmd.format, || render::story(&doc, &lay))
                .map_err(io::Error::other)?;
            (key, prep)
        }
        CaseMode::Summary | CaseMode::Data => {
            let dm = if cmd.mode == CaseMode::Data {
                DataMode::WithData
            } else {
                DataMode::Summary
            };
            let doc = case_with_data(&resolved.inputs, dm);
            let key = case_key(&doc)?;
            let prep = prepare(&doc, &cmd.fields, cmd.format, || render::case(&doc, &lay))
                .map_err(io::Error::other)?;
            (key, prep)
        }
    };
    let mut output = Vec::new();
    match prep {
        Err(err) => return Ok(Err(field_refusal(cmd, &err))),
        Ok(Prepared::Json(text)) => writeln!(output, "{text}")?,
        Ok(Prepared::Text(lines)) => emit(&lines, &cli_env.terminal, &mut output)?,
    }
    let flow = if matches!(resolved.phase, CasePhase::Closed | CasePhase::Cancelled) {
        WatchFlow::Done
    } else {
        WatchFlow::Continue
    };
    Ok(Ok(WatchFrame { key, output, flow }))
}

pub(super) fn now() -> TimestampMs {
    mint_clock_power().map_or(TimestampMs::new(0), |clock| clock.now_utc_ms())
}

fn resolve_case(
    query: &[String],
    mode: CaseMode,
    cli_env: &CliEnv,
) -> Result<ResolvedCase, Refusal> {
    let now = now();
    let cache = cache_for(cli_env);
    match Context::resolve(cli_env) {
        Ok(ctx) => pick(
            &[open_case_ctx(ctx.home(cli_env)?, Some(cli_env))?],
            query,
            (now, mode, cache),
            ScopeKind::Single,
        ),
        Err(r)
            if r.code() == "NO_INSTANCE"
                && cli_env.explicit_instance.is_none()
                && cli_env.telar_seat.is_none() =>
        {
            let reg = InstallationHome::list_registered(cli_env)
                .map_err(|m| cli_refusal("HOME_ERROR", m, "Check HOME and the XDG directories."))?;
            let ok = |e| match e {
                RegisteredEntry::Valid(v) => open_case_ctx(v.home, None).ok(),
                RegisteredEntry::Invalid { .. } => None,
            };
            let loaded: Vec<_> = reg.into_iter().filter_map(ok).collect();
            if loaded.is_empty() {
                return Err(r);
            }
            pick(&loaded, query, (now, mode, cache), ScopeKind::Multi)
        }
        Err(r) => Err(r),
    }
}

fn open_case_err(m: &str) -> Refusal {
    if let Some(s) = m.strip_prefix("TRAIL_ERROR: ") {
        return cli_refusal("TRAIL_ERROR", s, "Run telar host once to create the trail.");
    }
    let b = m.strip_prefix("REPLAY_ERROR: ").unwrap_or(m);
    let fix = "Run telar replay to see where the trail breaks.";
    cli_refusal("REPLAY_ERROR", b, fix)
}

fn open_case_ctx(home: InstallationHome, env: Option<&CliEnv>) -> Result<CaseCtx, Refusal> {
    let viewer_seat = if let Some(cli) = env
        && let Some(a) = seat_address(cli)?.filter(|a| a.installation == home.name)
    {
        let fix = "Set TELAR_SEAT=<instance>/<seat>.";
        Some(SeatId::new(&a.seat).map_err(|e| cli_refusal("INVALID_SEAT", e.to_string(), fix))?)
    } else {
        None
    };
    let err = |e: String| open_case_err(&e);
    if !home.probe_trail().map_err(err)? {
        let p = home.trail_path_str().map_err(err)?;
        let msg = format!("{p} does not exist; run telar host first");
        let fix = "Run telar host once to create the trail.";
        return Err(cli_refusal("NO_TRAIL", msg, fix));
    }
    let opened =
        open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).map_err(err)?;
    let vis = |s| {
        opened
            .engine
            .seat_view(s)
            .map_or_default(|v| v.visible_cases().clone())
    };
    let (instance, visible) = (home.name.clone(), viewer_seat.as_ref().map(vis));
    Ok(CaseCtx {
        instance,
        home,
        opened,
        visible,
        viewer_seat,
    })
}

pub(super) fn load_context(context: &Context, cli_env: &CliEnv) -> Result<Loaded, Refusal> {
    let instance = context.instance()?;
    let home = context.home(cli_env)?;
    let store = open_readonly_store(&home).map_err(|(code, message)| {
        cli_refusal(code, message, "Run telar host once to create the trail.")
    })?;
    let vocab = read_vocab(&store);
    let replay_err = |err: ReplayError| {
        cli_refusal(
            "REPLAY_ERROR",
            err.to_string(),
            "Run telar replay to see where the trail breaks.",
        )
    };
    if let Some(addr) = seat_address(cli_env)?
        && addr.installation == instance
    {
        let seat = SeatId::new(&addr.seat).map_err(|e| {
            cli_refusal(
                "INVALID_SEAT",
                e.to_string(),
                "Set TELAR_SEAT=<instance>/<seat>.",
            )
        })?;
        let (world, snap) = replay_view_from_store_with(
            &store,
            &default_validators(),
            &mut default_evaluators(),
            &Principal::Seat(seat.clone()),
        )
        .map_err(replay_err)?;
        let visible = snap.scope().visible().clone();
        return Ok(Loaded {
            instance,
            home,
            world,
            visible: Some(visible),
            viewer_seat: Some(seat),
            vocab,
        });
    }
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(replay_err)?;
    Ok(Loaded {
        instance,
        home,
        world,
        visible: None,
        viewer_seat: None,
        vocab,
    })
}

fn read_vocab(store: &SqliteTrailStore) -> InstanceVocab {
    let mut vocab = InstanceVocab::default();
    let Ok(artifacts) = store.read_spec_artifacts() else {
        return vocab;
    };
    for raw in artifacts {
        let Ok(art) = raw.check() else {
            continue;
        };
        let Ok(spec) = CasesSpec::from_canonical_json(art.canonical_json()) else {
            continue;
        };
        for (name, proto) in spec.protocols() {
            vocab.protocols.insert(name.as_str().to_owned());
            vocab
                .states
                .extend(proto.states.iter().map(|s| s.as_str().to_owned()));
            if let Some(TypeSchema {
                kind: TypeSchemaKind::Struct { fields, .. },
                ..
            }) = spec.schemas().get(&proto.data_schema)
            {
                vocab.fields.extend(fields.keys().cloned());
            }
        }
        vocab
            .roles
            .extend(spec.roles().keys().map(|r| r.as_str().to_owned()));
    }
    vocab
}

pub(super) type AllLoaded = (Vec<Loaded>, Vec<SkippedInstance>);

pub(super) fn load_all_with_skipped(cli_env: &CliEnv) -> Result<AllLoaded, Refusal> {
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    let (mut loaded, mut skipped) = (Vec::new(), Vec::new());
    for entry in entries {
        let home = match entry {
            RegisteredEntry::Invalid { home, error } => {
                skipped.push(SkippedInstance {
                    instance: home.name,
                    reason: error,
                });
                continue;
            }
            RegisteredEntry::Valid(reg) => reg.home,
        };
        let instance = home.name.clone();
        let reason = match home.probe_trail() {
            Ok(true) => match open_readonly_store(&home) {
                Ok(store) => {
                    let vocab = read_vocab(&store);
                    match replay_from_store_with(
                        &store,
                        &default_validators(),
                        &mut default_evaluators(),
                    ) {
                        Ok(world) => {
                            loaded.push(Loaded {
                                instance,
                                home,
                                world,
                                visible: None,
                                viewer_seat: None,
                                vocab,
                            });
                            continue;
                        }
                        Err(_) => String::from("REPLAY_ERROR"),
                    }
                }
                Err(_) => String::from("TRAIL_ERROR"),
            },
            Ok(false) => String::from("NO_TRAIL"),
            Err(r) => r,
        };
        skipped.push(SkippedInstance { instance, reason });
    }
    Ok((loaded, skipped))
}

fn pick(
    loaded: &[CaseCtx],
    query: &[String],
    opts: PickOpts,
    scope: ScopeKind,
) -> Result<ResolvedCase, Refusal> {
    let mut hits: Vec<Hit<'_>> = loaded
        .iter()
        .enumerate()
        .flat_map(|(i, item)| {
            match_cases(item, query)
                .into_iter()
                .map(move |(s, at)| (i, s, at))
        })
        .collect();
    hits.sort_by(|(ia, a, ta), (ib, b, tb)| {
        let open = |s: &CaseSnapshot| s.phase() == CasePhase::Open;
        open(b)
            .cmp(&open(a))
            .then_with(|| tb.cmp(ta))
            .then_with(|| {
                loaded
                    .get(*ia)
                    .map(|l| &l.instance)
                    .cmp(&loaded.get(*ib).map(|l| &l.instance))
            })
            .then_with(|| b.id().cmp(a.id()))
    });
    match hits.as_slice() {
        [] => Err(not_found(query, loaded, scope)),
        [(idx, snap, _)] => build_picked_inputs(loaded, *idx, snap, opts, scope),
        many => Err(ambiguous(query, loaded, many, scope)),
    }
}

fn read_checked(raw: Result<Vec<StoredEntry>, StoreError>) -> Result<Vec<Entry>, Refusal> {
    let f = |e: StoredEntry| e.check().map_err(|e| open_case_err(&e.to_string()));
    let xs = raw.map_err(|e| open_case_err(&format!("TRAIL_ERROR: {e}")))?;
    xs.into_iter().map(f).collect()
}

fn read_story_trail(eng: &CaseEngine, cid: &CaseId, base: &[Entry]) -> Result<Vec<Entry>, Refusal> {
    let mut closed = Vec::new();
    for (s, r) in eng.seats() {
        if r.phase() == SeatPhase::Closed
            && matches!(r.binding(), SeatKey::Case { case_id } if case_id == cid)
        {
            closed.push(s.as_str().to_owned());
        }
    }
    let mut merged = base.to_vec();
    if !closed.is_empty() {
        let raw = eng.store().read_seat_closed_for_seats(&closed);
        merged.extend(read_checked(raw)?);
        merged.sort_by_key(|e| e.seq().map_or(0, Seq::as_u64));
    }
    Ok(merged)
}

fn case_inputs(item: &CaseCtx, snap: &CaseSnapshot, opts: PickOpts) -> Result<CaseInputs, Refusal> {
    let ((now, mode, _), eng, cid) = (opts, &item.opened.engine, snap.id());
    let vis = item.visible.as_ref();
    let entries = read_checked(eng.store().read_case(cid))?;
    #[cfg(test)]
    super::case_view_test::note_case_rows(entries.len(), eng.facts_replayed());
    let (trail, cost) = if matches!(mode, CaseMode::Story(_)) {
        (read_story_trail(eng, cid, &entries)?, None)
    } else {
        let known: BTreeSet<_> = eng.case_snapshots().map(CaseSnapshot::id).collect();
        let c = case_cost_from_index(cid, &known, eng.cost_index(), eng.seats());
        (Vec::new(), Some(c))
    };
    let (progress, debts) = (eng.case_progress(cid), eng.case_seat_answerable(cid));
    let (mut waiting, mut unread_messages) = (Vec::new(), Vec::new());
    if let Some(CaseProgress::Actionable {
        debts: d,
        unread_messages: u,
        ..
    }) = progress.as_ref()
    {
        for x in d {
            let (r, s) = (x.role(), x.shape());
            let fit = |(_, h): &&SeatDebt| !h.is_optional() && h.role() == r && h.shape() == s;
            waiting.push((x.clone(), debts.iter().find(fit).map(|(s, _)| s.clone())));
        }
        unread_messages.clone_from(u);
    }
    let ctx = (snap, progress.as_ref(), debts.as_slice());
    let refined = refine_case_status(&item.home, eng, ctx, (vis, item.viewer_seat.as_ref()));
    let (status, running_turn_started_at) = refined.map_or((None, None), |(s, t)| (Some(s), t));
    Ok(CaseInputs {
        case: snap.clone(),
        spec: eng.spec_for_case(cid).cloned(),
        advisory_checks: collect_advisory_checks(|v| eng.spec(v), &entries, snap.spec_version()),
        status,
        sections: Vec::new(),
        waiting,
        unread_messages,
        next_steps: eng.next_steps(cid),
        children: engine_children(eng, cid, vis),
        entries,
        trail,
        seats: eng.seats().clone(),
        visible_cases: vis.cloned(),
        viewer_seat: item.viewer_seat.clone(),
        cost,
        last_step_at: eng.case_last_step_at(cid),
        running_turn_started_at,
        now,
    })
}

fn engine_children(e: &CaseEngine, cid: &CaseId, vis: Option<&BTreeSet<CaseId>>) -> Vec<ChildCase> {
    let mut out = Vec::new();
    for id in e.case_children(cid).into_iter().flatten() {
        if vis.is_none_or(|s| s.contains(id))
            && let Some(s) = e.snapshot(id)
        {
            let role = if let Some(CaseProgress::Actionable { roles, .. }) = e.case_progress(id) {
                roles.first().map(|r| r.as_str().to_owned())
            } else {
                None
            };
            out.push((s.clone(), role));
        }
    }
    out
}

fn build_picked_inputs(
    loaded: &[CaseCtx],
    idx: usize,
    snap: &CaseSnapshot,
    (now, mode, cache): PickOpts,
    scope_kind: ScopeKind,
) -> Result<ResolvedCase, Refusal> {
    let Some(item) = loaded.get(idx) else {
        return Err(not_found(&[], loaded, scope_kind));
    };
    let mut inputs = case_inputs(item, snap, (now, mode, cache))?;
    if !matches!(mode, CaseMode::Story(_))
        && let Some(secs) = inputs
            .spec
            .as_ref()
            .and_then(|s| s.protocols().get(snap.protocol()))
            .and_then(|p| p.display.as_ref())
            .map(|d| d.sections.as_slice())
        && !secs.is_empty()
    {
        let principal = item
            .viewer_seat
            .as_ref()
            .map_or(Principal::Installation, |s| Principal::Seat(s.clone()));
        let eng = &item.opened.engine;
        let snapshot = eng.read_snapshot(&principal);
        let pre = Some((
            eng.store(),
            &snapshot,
            eng.last_at().map(TimestampMs::as_i64),
        ));
        let target = [SectionTarget {
            case: snap,
            sections: secs,
        }];
        let mut evaluated = evaluate_sections(&item.home, pre, &principal, (cache, now), &target)?;
        inputs.sections = evaluated.remove(snap.id()).unwrap_or_default();
    }
    Ok(ResolvedCase {
        inputs,
        now,
        phase: snap.phase(),
    })
}

type ViewerScope<'a> = (Option<&'a BTreeSet<CaseId>>, Option<&'a SeatId>);
type RefinedStatus = (CaseStatusDoc, Option<TimestampMs>);
type EngineCaseContext<'a> = (&'a CaseSnapshot, Option<&'a CaseProgress>, &'a [SeatDebt]);

fn refine_case_status(
    home: &InstallationHome,
    engine: &CaseEngine,
    (snap, progress, case_debts): EngineCaseContext<'_>,
    (visible, viewer_seat): ViewerScope<'_>,
) -> Option<RefinedStatus> {
    let (cid, progress) = (snap.id(), progress?);
    let detail = if visible.is_some() || viewer_seat.is_some() {
        StuckDetail::Scoped
    } else {
        StuckDetail::Host
    };
    let gate = case_gate_status_on_engine(engine, home, cid, detail);
    if let Some(why) = gate.stranded {
        return Some((
            CaseStatusDoc {
                kind: String::from("stuck"),
                roles: Vec::new(),
                missing: None,
                role: None,
                seat: None,
                thread: None,
                reason: Some(why),
                last_reply: None,
            },
            None,
        ));
    }
    let scoped_ids = scoped_active_seat_ids(engine.seats(), viewer_seat);
    let turns = home.read_turns(&scoped_ids).unwrap_or_default();
    let replies = read_case_replies(home, &scoped_ids);
    let manual_roles = world_manual_roles(home, engine.seats());
    let cov = |s: &SeatId| {
        let u = matches!(progress, CaseProgress::Actionable { unread_messages: u, .. } if u.iter().any(|x| x.unread_seats.contains(s)));
        u || case_debts.iter().any(|(d, x)| d == s && x.is_waiting())
    };
    let seats = build_case_seat_statuses(engine.seats(), cid, viewer_seat, (&turns, &replies), cov);
    let status = classify_case_status(progress, |role| manual_roles.contains(role), &seats);
    let running_turn_started_at = match &status {
        CaseStatus::Running(a) => Some(a.since_ms),
        CaseStatus::YourTurn(_)
        | CaseStatus::Waiting { .. }
        | CaseStatus::Idle { .. }
        | CaseStatus::Stuck { .. } => None,
    };
    Some((
        case_status_to_doc(
            (home, engine),
            visible,
            &turns,
            status,
            (gate.waiting.as_deref(), gate.transient.as_deref()),
        ),
        running_turn_started_at,
    ))
}

pub(super) fn running_turn_starts(
    home: &InstallationHome,
    world: &ReplayedWorld,
    viewer_seat: Option<&SeatId>,
    stranded: Option<&BTreeSet<CaseId>>,
) -> BTreeMap<CaseId, TimestampMs> {
    let scoped_ids = scoped_active_seat_ids(world.seats(), viewer_seat);
    let turns = home.read_turns(&scoped_ids).unwrap_or_default();
    if turns.is_empty() {
        return BTreeMap::new();
    }
    let manual_roles = world_manual_roles(home, world.seats());
    let no_replies = BTreeMap::new();
    let mut out = BTreeMap::new();
    for (cid, snap) in world.cases() {
        if snap.phase() != CasePhase::Open || stranded.is_some_and(|set| set.contains(cid)) {
            continue;
        }
        let Some(progress) = world.case_progress(cid) else {
            continue;
        };
        let cov = |s: &SeatId| {
            let d = |d: &OpenDebt| d.case_id() == cid && d.is_waiting();
            let (ds, ms) = (world.seat_debts(s), world.seat_messages(s));
            let m = ms
                .iter()
                .any(|m| &m.case_id == cid && m.is_actionable_unread());
            ds.iter().any(d) || m
        };
        let tr = (&turns, &no_replies);
        let seats = build_case_seat_statuses(world.seats(), cid, viewer_seat, tr, cov);
        if let CaseStatus::Running(a) =
            classify_case_status(progress, |role| manual_roles.contains(role), &seats)
        {
            out.insert(cid.clone(), a.since_ms);
        }
    }
    out
}

fn world_manual_roles(home: &InstallationHome, seats: &Seats) -> BTreeSet<RoleName> {
    seats
        .iter()
        .filter(|(id, rec)| {
            rec.as_active().is_some() && is_manual_seat(home, id.as_str(), rec.holder())
        })
        .map(|(_, rec)| rec.role().clone())
        .collect()
}

fn scoped_active_seat_ids(seats: &Seats, viewer_seat: Option<&SeatId>) -> BTreeSet<String> {
    if let Some(viewer) = viewer_seat {
        if seats
            .get(viewer)
            .is_some_and(|rec| rec.as_active().is_some())
        {
            return BTreeSet::from([viewer.as_str().to_owned()]);
        }
        return BTreeSet::new();
    }
    seats
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some())
        .map(|(id, _)| id.as_str().to_owned())
        .collect()
}

fn read_case_replies(
    home: &InstallationHome,
    active: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for sid in active {
        if let Ok(state) = home.read_seat_state(sid)
            && let Some(reply) = state.last_reply
        {
            out.insert(sid.clone(), reply);
        }
    }
    out
}

fn build_case_seat_statuses<'a>(
    seats: &'a Seats,
    cid: &CaseId,
    viewer_seat: Option<&SeatId>,
    (turns, replies): (StrMap<'a, TurnRecord>, StrMap<'a, String>),
    covers: impl Fn(&SeatId) -> bool,
) -> Vec<CaseSeatStatus<'a>> {
    let mut out = Vec::new();
    for (sid, rec) in seats {
        if viewer_seat.is_some_and(|viewer| viewer != sid) {
            continue;
        }
        if rec.as_active().is_none() || !covers(sid) {
            continue;
        }
        let turn = turns
            .get(sid.as_str())
            .filter(|t| t.cases.is_empty() || t.cases.iter().any(|c| c == cid.as_str()));
        out.push(CaseSeatStatus {
            role: rec.role().clone(),
            seat: sid.as_str(),
            runner_state: RunnerState::Idle,
            turn,
            last_reply: replies.get(sid.as_str()).map(String::as_str),
        });
    }
    out
}

fn actionable_status_doc(kind: &str, roles: &BTreeSet<RoleName>) -> CaseStatusDoc {
    CaseStatusDoc {
        kind: kind.to_owned(),
        roles: roles.iter().map(|r| r.as_str().to_owned()).collect(),
        missing: None,
        role: None,
        seat: None,
        thread: None,
        reason: None,
        last_reply: None,
    }
}

fn case_status_to_doc(
    (home, engine): (&InstallationHome, &CaseEngine),
    visible: Option<&BTreeSet<CaseId>>,
    turns: &BTreeMap<String, TurnRecord>,
    status: CaseStatus,
    (waiting_note, transient_note): (Option<&str>, Option<&str>),
) -> CaseStatusDoc {
    match status {
        CaseStatus::YourTurn(a) => actionable_status_doc("your-turn", &a.roles),
        CaseStatus::Running(a) => actionable_status_doc("running", &a.roles),
        CaseStatus::Waiting { missing, .. } => {
            let mut text = format_missing_need_with(&missing, |id| engine.snapshot(id), visible);
            append_missing_note(&mut text, waiting_note);
            append_missing_note(&mut text, transient_note);
            CaseStatusDoc {
                kind: String::from("waiting"),
                roles: Vec::new(),
                missing: Some(text),
                role: None,
                seat: None,
                thread: None,
                reason: missing_need_reason(&missing),
                last_reply: None,
            }
        }
        CaseStatus::Idle { .. } => CaseStatusDoc {
            kind: String::from("idle"),
            roles: Vec::new(),
            missing: None,
            role: None,
            seat: None,
            thread: None,
            reason: None,
            last_reply: None,
        },
        CaseStatus::Stuck {
            role,
            seat,
            reason,
            last_reply,
            ..
        } => {
            let thread = stuck_seat_thread(home, engine.seats(), turns, &seat);
            CaseStatusDoc {
                kind: String::from("stuck"),
                roles: Vec::new(),
                missing: None,
                role: Some(role.as_str().to_owned()),
                seat: Some(seat),
                thread,
                reason: Some(reason.summary()),
                last_reply,
            }
        }
    }
}

fn stuck_seat_thread(
    home: &InstallationHome,
    seats: &BTreeMap<SeatId, SeatRecord>,
    turns: &BTreeMap<String, TurnRecord>,
    seat: &str,
) -> Option<String> {
    if let Some(rec) = turns.get(seat)
        && !rec.thread.is_empty()
    {
        return Some(rec.thread.clone());
    }
    let sid = SeatId::new(seat).ok()?;
    let rec = seats.get(&sid)?;
    merged_seat_holder(Some(home), seat, rec.holder())
        .get("thread")
        .filter(|v| !v.is_empty())
        .cloned()
}

fn is_case_id_query(token: &str) -> bool {
    token
        .strip_prefix("c-")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

fn title_of(e: &CaseEngine, s: &CaseSnapshot) -> String {
    case_title_with_spec(e.spec_for_case(s.id()), s).0
}
fn match_cases<'a>(loaded: &'a CaseCtx, query: &[String]) -> Vec<(&'a CaseSnapshot, i64)> {
    let engine = &loaded.opened.engine;
    let vis = |id: &CaseId| loaded.visible.as_ref().is_none_or(|s| s.contains(id));
    let opened = |id: &CaseId| engine.case_timing(id).map_or(0, |t| t.0.as_i64());
    if let [single] = query
        && let Ok(id) = CaseId::new(single)
    {
        let exact = engine.snapshot(&id).filter(|_| vis(&id));
        if is_case_id_query(single) || exact.is_some() {
            return exact.map(|snap| (snap, opened(&id))).into_iter().collect();
        }
    }
    let words: Vec<String> = query
        .iter()
        .flat_map(|s| s.split_whitespace())
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    engine
        .case_snapshots()
        .filter(|s| {
            vis(s.id()) && {
                let low = title_of(engine, s).to_lowercase();
                words.iter().all(|w| low.contains(w.as_str()))
            }
        })
        .map(|s| (s, opened(s.id())))
        .collect()
}

fn ambiguous(query: &[String], loaded: &[CaseCtx], hits: &[Hit<'_>], scope: ScopeKind) -> Refusal {
    let label = |idx: usize, id: &CaseId| match (scope, loaded.get(idx)) {
        (ScopeKind::Multi, Some(l)) => format!("{}/{}", l.instance, id.as_str()),
        _ => id.as_str().to_owned(),
    };
    let rows: Vec<String> = hits
        .iter()
        .take(MAX_CANDIDATES)
        .map(|(i, s, _)| {
            let title = loaded.get(*i).map_or_else(
                || s.protocol().as_str().to_owned(),
                |l| title_of(&l.opened.engine, s),
            );
            format!("  {}  {}  {}", label(*i, s.id()), s.state(), title)
        })
        .collect();
    let first = hits
        .first()
        .map_or_else(String::new, |(i, s, _)| label(*i, s.id()));
    cli_refusal(
        "AMBIGUOUS_CASE",
        format!(
            "multiple cases match {:?}:\n{}",
            query.join(" "),
            rows.join("\n")
        ),
        format!("telar case {first}"),
    )
}

fn not_found(query: &[String], loaded: &[CaseCtx], scope: ScopeKind) -> Refusal {
    let raw = query.join(" ");
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let wanted = (!digits.is_empty() && raw.starts_with("c-"))
        .then(|| digits.parse::<u64>().ok())
        .flatten();
    let cases: Vec<CaseRef<'_>> = loaded
        .iter()
        .flat_map(|l| {
            let eng = &l.opened.engine;
            eng.case_snapshots()
                .filter(|s| l.visible.as_ref().is_none_or(|v| v.contains(s.id())))
                .map(move |s| (l.instance.as_str(), eng, s))
        })
        .collect();
    let fmt_id = |inst: &str, id: &CaseId| match scope {
        ScopeKind::Single => format!("telar case {} -i {inst}", id.as_str()),
        ScopeKind::Multi => format!("telar case {inst}/{}", id.as_str()),
    };
    let fix = wanted
        .and_then(|w| {
            let num = |id: &CaseId| id.as_str().trim_start_matches("c-").parse::<u64>().ok();
            cases
                .iter()
                .min_by_key(|(_, _, s)| num(s.id()).map_or(u64::MAX, |n| w.abs_diff(n)))
        })
        .map(|(inst, _, s)| fmt_id(inst, s.id()))
        .or_else(|| {
            let titles: Vec<_> = cases
                .iter()
                .map(|(i, eng, s)| (title_of(eng, s), *i, s.id()))
                .collect();
            let best = render::suggest(&raw, titles.iter().map(|(t, _, _)| t.as_str()))?;
            titles
                .iter()
                .find(|(t, _, _)| t == &best)
                .map(|(_, i, id)| fmt_id(i, id))
        })
        .unwrap_or_else(|| match loaded.first() {
            Some(l) if scope == ScopeKind::Single => format!("telar status -i {}", l.instance),
            _ => String::from("telar status"),
        });
    cli_refusal(
        "NOT_FOUND",
        format!("no case {raw} on this trail (case ids have 6 digits)"),
        fix,
    )
}

fn emit_case<O: Write, E: Write>(
    cmd: &CaseCmd,
    inputs: &CaseInputs,
    now: TimestampMs,
    terminal: &Terminal,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let lay = layout(terminal, now);
    let prep = match cmd.mode {
        CaseMode::Story(mode) => {
            let doc = story(inputs, mode);
            prepare(&doc, &cmd.fields, cmd.format, || render::story(&doc, &lay))
        }
        CaseMode::Summary | CaseMode::Data => {
            let dm = if cmd.mode == CaseMode::Data {
                DataMode::WithData
            } else {
                DataMode::Summary
            };
            let doc = case_with_data(inputs, dm);
            prepare(&doc, &cmd.fields, cmd.format, || render::case(&doc, &lay))
        }
    }
    .map_err(io::Error::other)?;
    match prep {
        Err(err) => streams.refused(&field_refusal(cmd, &err)),
        Ok(Prepared::Json(text)) => {
            writeln!(streams.out, "{text}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Prepared::Text(lines)) => emit_lines(&lines, cmd, terminal, streams.out),
    }
}

enum Prepared {
    Json(String),
    Text(Vec<Line>),
}

fn prepare<T: Serialize>(
    doc: &T,
    fields: &[String],
    format: Format,
    render_fn: impl FnOnce() -> serde_json::Result<Vec<Line>>,
) -> serde_json::Result<Result<Prepared, FieldError>> {
    if format == Format::Json {
        return Ok(if fields.is_empty() {
            Ok(Prepared::Json(render::json(doc)?))
        } else {
            render::json_fields(doc, fields).map(Prepared::Json)
        });
    }
    let raw = render_fn()?;
    if fields.is_empty() {
        return Ok(Ok(Prepared::Text(raw)));
    }
    let value = serde_json::to_value(doc)?;
    Ok(render::filter_lines(&value, raw, fields).map(Prepared::Text))
}

fn field_refusal(cmd: &CaseCmd, err: &FieldError) -> Refusal {
    let fix = err.suggestion.as_ref().map_or_else(
        || String::from("telar case --help"),
        |s| format!("telar case {} --fields {s}", cmd.query.join(" ")),
    );
    cli_refusal(
        "UNKNOWN_FIELD",
        format!("unknown field {:?}", err.field),
        fix,
    )
}

fn emit_lines(
    lines: &[Line],
    cmd: &CaseCmd,
    terminal: &Terminal,
    out: &mut impl Write,
) -> io::Result<ExitCode> {
    let pager = if matches!(cmd.mode, CaseMode::Story(_) | CaseMode::Data) {
        cmd.pager
    } else {
        PagerMode::Never
    };
    emit_paged(lines, pager, terminal, out)
}

pub(super) fn emit_paged(
    lines: &[Line],
    pager: PagerMode,
    terminal: &Terminal,
    out: &mut impl Write,
) -> io::Result<ExitCode> {
    let tall = terminal
        .height
        .is_some_and(|h| lines.len() > usize::from(h));
    if terminal.tty && pager == PagerMode::Auto && tall {
        let mut buf = Vec::new();
        emit(lines, terminal, &mut buf)?;
        if let Ok(text) = String::from_utf8(buf)
            && run_pager(terminal.pager.as_deref(), text) == Ok(ExitCode::SUCCESS)
        {
            return Ok(ExitCode::SUCCESS);
        }
    }
    emit(lines, terminal, out)?;
    Ok(ExitCode::SUCCESS)
}

fn run_pager(configured: Option<&str>, text: String) -> Result<ExitCode, String> {
    let parts: Vec<String> = configured
        .into_iter()
        .flat_map(str::split_whitespace)
        .map(ToOwned::to_owned)
        .collect();
    let (exe, args) = match parts.split_first() {
        Some((exe, rest)) => (exe.clone(), rest.to_vec()),
        None => (String::from("less"), vec![String::from("-FRX")]),
    };
    let allowed = AllowedCommand::new(exe.clone(), args.clone()).map_err(|e| e.to_string())?;
    let kind = PowerKind::Process {
        allowed_execs: vec![allowed],
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|e| e.to_string())?;
    ProcessPower::from_grant(grant)
        .map_err(|e| e.to_string())?
        .pipe_to_inherited(&CommandRequest::new(exe, args).with_stdin(text))
        .map_err(|e| e.to_string())
}

pub(super) fn layout(terminal: &Terminal, now: TimestampMs) -> Layout {
    let on = |yes: bool| if yes { Toggle::On } else { Toggle::Off };
    Layout {
        width: terminal.tty.then_some(terminal.width).flatten(),
        color: on(matches!(
            terminal.color,
            ColorChoice::Always | ColorChoice::AlwaysAnsi
        )),
        links: on(matches!(terminal.links, Links::Osc8)),
        now,
    }
}

pub(super) fn emit(lines: &[Line], terminal: &Terminal, out: &mut impl Write) -> io::Result<()> {
    let mut buf = Vec::new();
    for line in lines {
        for span in line {
            emit_span(span, terminal, &mut buf)?;
        }
        buf.push(b'\n');
    }
    out.write_all(&buf)
}

fn emit_span(span: &Span, terminal: &Terminal, out: &mut Vec<u8>) -> io::Result<()> {
    let url = (terminal.links == Links::Osc8)
        .then_some(span.link.as_deref())
        .flatten()
        .map(sanitize_osc8_url)
        .filter(|clean| !clean.is_empty());
    if let Some(ref clean) = url {
        write!(out, "\x1b]8;;{clean}\x1b\\")?;
    }
    let mut styled = AutoStream::new(Vec::new(), terminal.color);
    let style = ansi(span.style);
    write!(styled, "{style}{}{style:#}", span.text)?;
    out.extend_from_slice(&styled.into_inner());
    if url.is_some() {
        out.extend_from_slice(b"\x1b]8;;\x1b\\");
    }
    Ok(())
}

fn sanitize_osc8_url(url: &str) -> String {
    url.chars()
        .filter(|ch| !ch.is_control() && *ch != '\u{007f}')
        .collect()
}

const fn ansi(style: Style) -> Ansi {
    match style {
        Style::Plain => Ansi::new(),
        Style::Label => Ansi::new().bold(),
        Style::Id => AnsiColor::Cyan.on_default(),
        Style::State => AnsiColor::Green.on_default(),
        Style::Dim => Ansi::new().dimmed(),
    }
}

#[cfg(test)]
mod tests {
    use super::{CaseCmd, CaseMode, PagerMode, emit_lines};
    use crate::cli::lib::args::Format;
    use crate::cli::lib::home::{Links, Terminal};
    use anstream::ColorChoice;
    use telar_powers::process::ExitCode;
    use telar_view::build::StoryMode;
    use telar_view::render::Span;

    fn story_cmd() -> CaseCmd {
        CaseCmd {
            query: vec![String::from("c-000001")],
            mode: CaseMode::Story(StoryMode::All),
            fields: Vec::new(),
            pager: PagerMode::Auto,
            watch: super::WatchMode::Once,
            format: Format::Text,
        }
    }

    fn tty_with(pager: &str) -> Terminal {
        Terminal {
            tty: true,
            width: Some(80),
            height: Some(1),
            color: ColorChoice::Never,
            links: Links::Plain,
            pager: Some(pager.to_owned()),
        }
    }

    fn span(text: &str) -> Span {
        Span {
            text: text.to_owned(),
            style: super::Style::Plain,
            source: None,
            link: None,
        }
    }

    #[test]
    fn failed_pager_falls_back_to_unpaged_output() {
        let lines = vec![vec![span("line-one")], vec![span("line-two")]];
        let mut failed_out = Vec::new();
        let code = emit_lines(&lines, &story_cmd(), &tty_with("false"), &mut failed_out).unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let text = String::from_utf8(failed_out).unwrap();
        assert!(
            text.contains("line-one") && text.contains("line-two"),
            "{text}"
        );

        let mut ok_out = Vec::new();
        let ok_code = emit_lines(&lines, &story_cmd(), &tty_with("true"), &mut ok_out).unwrap();
        assert_eq!(ok_code, ExitCode::SUCCESS);
        assert_eq!(ok_out, Vec::<u8>::new());
    }

    #[test]
    fn emit_wraps_osc8_on_tty_preserves_under_no_color_and_sanitizes_control_chars() {
        let linked = Span {
            text: String::from("#491"),
            style: super::Style::Id,
            source: Some(String::from("/links/0/id")),
            link: Some(String::from("https://github.com/a/b/pull/491\x1b\r\n")),
        };
        let lines = vec![vec![linked]];

        let mut no_color_tty = tty_with("cat");
        no_color_tty.links = Links::Osc8;
        let mut out = Vec::new();
        super::emit(&lines, &no_color_tty, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("\x1b]8;;https://github.com/a/b/pull/491\x1b\\#491\x1b]8;;\x1b\\"),
            "{text:?}"
        );
        assert!(!text.contains("\x1b["), "NO_COLOR must strip SGR: {text:?}");

        let mut plain_term = tty_with("cat");
        plain_term.links = Links::Plain;
        let mut plain_out = Vec::new();
        super::emit(&lines, &plain_term, &mut plain_out).unwrap();
        assert_eq!(String::from_utf8(plain_out).unwrap(), "#491\n");
    }
}
