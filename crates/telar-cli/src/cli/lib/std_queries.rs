use super::draft::live_clock;
use super::home::{InstallationHome, TRAIL_FILE, files_for_dir};
use super::{default_evaluators, default_validators};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CasePhase, CaseSnapshot, ReplayedWorld, replay_from_store_with};
use telar_core::protocol::{CaseId, RecordMode};
use telar_core::seat::{SeatBinding, SeatId, SeatRecord};
use telar_core::trail::{
    BoundResolutionKind, CheckMethod, ChildEndOutcome, Entry, Fact, MessageOrigin, MissActionKind,
    OpenOrigin, Provenance, Seq,
};
use telar_core::world::Clock;
use telar_powers::files::FilesError;
use telar_store::sqlite::SqliteTrailStore;

pub(super) const STD_QUERY_NAMES: [&str; 2] = ["cases", "case-story"];

pub(super) type QueryFailure = (&'static str, String);

type StoryParts = (String, String, String);
type Ctx<'a> = (&'a str, &'a str);

pub(super) fn try_run_std_query(
    name: &str,
    args: &[String],
    home: &InstallationHome,
) -> Option<Result<Value, QueryFailure>> {
    match name {
        "cases" => Some(run_cases(args, home)),
        "case-story" => Some(run_case_story(args, home)),
        _ => None,
    }
}

pub(super) fn open_readonly_store(
    home: &InstallationHome,
) -> Result<(String, SqliteTrailStore), QueryFailure> {
    let failed = |message: String| ("QUERY_FAILED", message);
    let path = home.trail_path_str().map_err(failed)?;
    let no_trail = || {
        (
            "NO_TRAIL",
            format!("{path} does not exist; run telar host first"),
        )
    };
    if !home.has_trail() {
        return Err(no_trail());
    }
    let files = files_for_dir(&home.data_dir).map_err(failed)?;
    let db = match files.open_existing_sqlite(TRAIL_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. }) => return Err(no_trail()),
        Err(err) => return Err(failed(format!("{path}: {err}"))),
    };
    let store = SqliteTrailStore::open_existing_granted(db).map_err(|e| failed(e.to_string()))?;
    Ok((path, store))
}

fn replay_readonly(home: &InstallationHome) -> Result<ReplayedWorld, QueryFailure> {
    let (path, store) = open_readonly_store(home)?;
    replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|e| ("QUERY_FAILED", format!("{path}: {e}")))
}

type CaseSpan = (i64, Option<i64>);

fn collect_case_times(entries: &[Entry]) -> BTreeMap<CaseId, CaseSpan> {
    let mut times: BTreeMap<CaseId, CaseSpan> = BTreeMap::new();
    for entry in entries {
        let at = entry.at().as_i64();
        if let Fact::CaseOpened { case_id, .. } = entry.fact() {
            times.insert(case_id.clone(), (at, None));
        } else if let Fact::StepTaken { case_id, .. } = entry.fact() {
            if let Some(rec) = times.get_mut(case_id) {
                rec.0 = at;
            }
        } else if let Fact::CaseClosed { case_id, .. } | Fact::CaseCancelled { case_id, .. } =
            entry.fact()
            && let Some(rec) = times.get_mut(case_id)
        {
            rec.1 = Some(at);
        }
    }
    times
}

fn case_row(
    world: &ReplayedWorld,
    cid: &CaseId,
    snap: &CaseSnapshot,
    times: Option<CaseSpan>,
    now_ms: i64,
) -> Value {
    let (entered_at, ended_at) = times.unwrap_or((now_ms, None));
    let end_ms = match snap.phase() {
        CasePhase::Closed | CasePhase::Cancelled => ended_at.unwrap_or(entered_at),
        CasePhase::Open | CasePhase::FinalPendingEffects => now_ms,
    };
    let waiting_on: BTreeSet<&str> = world
        .debts(cid)
        .iter()
        .filter(|d| d.is_waiting())
        .map(|d| d.role().as_str())
        .collect();
    json!({
        "case": cid.as_str(),
        "protocol": snap.protocol().as_str(),
        "state": snap.state().as_str(),
        "phase": snap.phase().as_str(),
        "parent": snap.parent().map(CaseId::as_str),
        "enteredAt": entered_at,
        "timeInStateMs": end_ms.saturating_sub(entered_at).max(0),
        "waitingOn": waiting_on.into_iter().collect::<Vec<_>>(),
    })
}

fn run_cases(args: &[String], home: &InstallationHome) -> Result<Value, QueryFailure> {
    if !args.is_empty() {
        return Err((
            "INVALID_QUERY_ARGS",
            String::from("query \"cases\" takes no arguments"),
        ));
    }
    let world = replay_readonly(home)?;
    let last_at = world.entries().last().map(|e| e.at().as_i64());
    let now_ms = live_clock(last_at)
        .map_err(|msg| ("QUERY_FAILED", msg))?
        .now_utc_ms()
        .as_i64();
    let times = collect_case_times(world.entries());
    let rows = world
        .cases()
        .iter()
        .map(|(cid, snap)| case_row(&world, cid, snap, times.get(cid).copied(), now_ms))
        .collect();
    Ok(Value::Array(rows))
}

fn run_case_story(args: &[String], home: &InstallationHome) -> Result<Value, QueryFailure> {
    let [raw_id] = args else {
        return Err((
            "INVALID_QUERY_ARGS",
            String::from("query \"case-story\" requires one argument: <case-id>"),
        ));
    };
    let case_id = CaseId::new(raw_id)
        .map_err(|err| ("INVALID_CASE", format!("invalid case id {raw_id:?}: {err}")))?;
    let world = replay_readonly(home)?;
    let rows = world
        .entries()
        .iter()
        .filter(|entry| entry.fact().case_id() == Some(&case_id))
        .map(|entry| story_row(entry, world.seats()))
        .collect();
    Ok(Value::Array(rows))
}

fn story_row(entry: &Entry, seats: &BTreeMap<SeatId, SeatRecord>) -> Value {
    let (who, what, why) = describe_fact(entry.fact(), entry.provenance(), seats);
    json!({
        "seq": entry.seq().map_or(0, Seq::as_u64),
        "id": entry.id().as_str(),
        "when": entry.at().as_i64(),
        "kind": entry.fact().kind_str(),
        "who": who,
        "what": what,
        "why": why,
    })
}

fn sp(who: impl Into<String>, what: impl Into<String>, why: impl Into<String>) -> StoryParts {
    (who.into(), what.into(), why.into())
}

fn seat_who(seats: &BTreeMap<SeatId, SeatRecord>, id: &SeatId) -> String {
    seats.get(id).map_or_else(
        || id.as_str().to_owned(),
        |r| format!("{} ({id})", r.role()),
    )
}

fn binding_desc(b: &SeatBinding) -> String {
    match b {
        SeatBinding::Case { case_id } => format!("case {case_id}"),
        SeatBinding::Scope { scope } => format!("scope {scope}"),
        SeatBinding::All => String::from("all"),
    }
}

const fn end_word(o: ChildEndOutcome) -> &'static str {
    match o {
        ChildEndOutcome::Closed => "closed",
        ChildEndOutcome::Cancelled => "cancelled",
    }
}

const fn mode_word(m: RecordMode) -> &'static str {
    match m {
        RecordMode::Set => "set",
        RecordMode::Append => "appended",
    }
}

const fn res_word(r: BoundResolutionKind) -> &'static str {
    match r {
        BoundResolutionKind::Hold => "hold",
        BoundResolutionKind::Abort => "abort",
    }
}

const fn miss_word(a: MissActionKind) -> &'static str {
    match a {
        MissActionKind::Redeliver => "redeliver",
        MissActionKind::Open => "open",
    }
}

fn open_origin_why(origin: &OpenOrigin, method: &str) -> String {
    match origin {
        OpenOrigin::External => format!("external ({method})"),
        OpenOrigin::ChildEffect {
            parent_case_id,
            parent_step,
        } => {
            format!("step {parent_step} on {parent_case_id}")
        }
        OpenOrigin::AckMissed { message, attempt } => {
            format!("ack missed on {message} (attempt {})", attempt.get())
        }
    }
}

fn describe_fact(
    fact: &Fact,
    prov: &Provenance,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> StoryParts {
    let ctx = (prov.source(), prov.method());
    story_case(fact, ctx)
        .or_else(|| story_case_end(fact, ctx))
        .or_else(|| story_seat(fact, ctx))
        .or_else(|| story_bound(fact, ctx))
        .or_else(|| story_message(fact, ctx, seats))
        .or_else(|| story_world(fact, ctx))
        .unwrap_or_else(|| sp(ctx.0, fact.kind_str(), ctx.1))
}

fn story_case(fact: &Fact, (src, meth): Ctx<'_>) -> Option<StoryParts> {
    if let Fact::CaseOpened {
        case_id: c,
        protocol: p,
        parent,
        origin,
        ..
    } = fact
    {
        let what = parent.as_ref().map_or_else(
            || format!("opened {p} {c}"),
            |par| format!("opened {p} {c} under {par}"),
        );
        return Some(sp(src, what, open_origin_why(origin, meth)));
    }
    if let Fact::StepTaken {
        step,
        from,
        to,
        visit,
        ..
    } = fact
    {
        return Some(sp(
            src,
            format!("step {step}: {from} -> {to} (visit {})", visit.as_i64()),
            meth,
        ));
    }
    None
}

fn story_case_end(fact: &Fact, (src, meth): Ctx<'_>) -> Option<StoryParts> {
    if let Fact::CaseClosed { state, .. } = fact {
        return Some(sp(src, format!("closed in state {state}"), meth));
    }
    if let Fact::CaseCancelled { reason, .. } = fact {
        return Some(sp(src, "cancelled case", reason.as_str()));
    }
    if let Fact::ChildEnded {
        child_case_id: c,
        protocol: p,
        outcome,
        ..
    } = fact
    {
        return Some(sp(
            src,
            format!("child {c} ({p}) {}", end_word(*outcome)),
            meth,
        ));
    }
    if let Fact::CaseDataRecorded { field, mode, .. } = fact {
        return Some(sp(
            src,
            format!("{} data field {field}", mode_word(*mode)),
            meth,
        ));
    }
    None
}

fn story_seat(fact: &Fact, (_src, meth): Ctx<'_>) -> Option<StoryParts> {
    if let Fact::SeatBound {
        seat_id: s,
        role: r,
        binding: b,
        ..
    } = fact
    {
        return Some(sp(
            format!("{r} ({s})"),
            format!("bound seat {s} as {r} ({})", binding_desc(b)),
            meth,
        ));
    }
    if let Fact::AnswerRecorded {
        seat_id: s,
        role: r,
        shape,
        ..
    } = fact
    {
        return Some(sp(
            format!("{r} ({s})"),
            format!("answered {}", shape.as_str()),
            meth,
        ));
    }
    if let Fact::AuthorizationRecorded {
        class,
        by_seat: s,
        by_role: r,
        on_behalf_of: b,
        ..
    } = fact
    {
        let what = b.as_ref().map_or_else(
            || format!("authorized {class}"),
            |x| format!("authorized {class} on behalf of {x}"),
        );
        return Some(sp(format!("{r} ({s})"), what, meth));
    }
    None
}

fn story_bound(fact: &Fact, (src, meth): Ctx<'_>) -> Option<StoryParts> {
    if let Fact::BoundLimitReached {
        step,
        limit,
        owner_role: r,
        ..
    } = fact
    {
        return Some(sp(
            r.as_str(),
            format!("bound limit {} reached on step {step}", limit.get()),
            meth,
        ));
    }
    if let Fact::BoundResolved {
        step,
        resolution,
        note,
        ..
    } = fact
    {
        return Some(sp(
            src,
            format!("resolved bound on step {step}: {}", res_word(*resolution)),
            note.as_str(),
        ));
    }
    None
}

fn story_message(
    fact: &Fact,
    (src, meth): Ctx<'_>,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> Option<StoryParts> {
    if let Fact::MessageRecorded {
        origin,
        from_role,
        to_role,
        message_kind,
        ..
    } = fact
    {
        let who = match origin {
            MessageOrigin::DirectSeat { from_seat } => from_role.as_ref().map_or_else(
                || seat_who(seats, from_seat),
                |r| format!("{r} ({from_seat})"),
            ),
            MessageOrigin::StepEffect { .. } => {
                from_role.as_ref().map_or(src, |r| r.as_str()).to_owned()
            }
        };
        let why = match origin {
            MessageOrigin::DirectSeat { .. } => format!("direct message ({meth})"),
            MessageOrigin::StepEffect { step } => format!("effect of step {step}"),
        };
        return Some(sp(who, format!("sent {message_kind} to {to_role}"), why));
    }
    if let Fact::MessageDelivered(d) = fact {
        return Some(sp(
            seat_who(seats, d.seat_id()),
            format!("delivered {} (attempt {})", d.message(), d.attempt().get()),
            meth,
        ));
    }
    if let Fact::MessageWithheld {
        message: m,
        seat_id: s,
        attempt: a,
        reason,
        ..
    } = fact
    {
        return Some(sp(
            seat_who(seats, s),
            format!("withheld {m} (attempt {})", a.get()),
            reason.as_str(),
        ));
    }
    story_ack(fact, (src, meth), seats)
}

fn story_ack(
    fact: &Fact,
    (src, meth): Ctx<'_>,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> Option<StoryParts> {
    if let Fact::MessageRead {
        message: m,
        seat_id: s,
        ..
    } = fact
    {
        return Some(sp(seat_who(seats, s), format!("read {m}"), meth));
    }
    if let Fact::MessageAcked {
        message: m,
        seat_id: s,
        role: r,
        ..
    } = fact
    {
        return Some(sp(format!("{r} ({s})"), format!("acked {m}"), meth));
    }
    if let Fact::AckMissed {
        message: m,
        attempt: a,
        action,
        ..
    } = fact
    {
        return Some(sp(
            src,
            format!(
                "ack missed on {m} (attempt {}): {}",
                a.get(),
                miss_word(*action)
            ),
            meth,
        ));
    }
    if let Fact::AckMissOpenRefused {
        message: m,
        attempt: a,
        code,
        ..
    } = fact
    {
        return Some(sp(
            src,
            format!("ack-miss open refused on {m} (attempt {})", a.get()),
            code.as_str(),
        ));
    }
    None
}

fn story_world(fact: &Fact, (src, meth): Ctx<'_>) -> Option<StoryParts> {
    if let Fact::CheckObserved {
        check,
        ok,
        hint,
        method,
        ..
    } = fact
    {
        let who = match method {
            CheckMethod::Observed => src,
            CheckMethod::Computed { evaluator } => evaluator.as_str(),
        };
        let verdict = if *ok { "passed" } else { "failed" };
        return Some(sp(
            who,
            format!("check {check} {verdict}"),
            hint.as_deref().unwrap_or(meth),
        ));
    }
    if let Fact::ActionRequested { step, action, .. } = fact {
        return Some(sp(
            src,
            format!("requested action {action}"),
            format!("effect of step {step}"),
        ));
    }
    if let Fact::ActionCompleted {
        request: req,
        action,
        ok,
        code,
        ..
    } = fact
    {
        let verdict = if *ok { "succeeded" } else { "failed" };
        let why = code.as_ref().map_or(meth, |c| c.as_str());
        return Some(sp(
            src,
            format!("action {action} {verdict} (request {req})"),
            why,
        ));
    }
    None
}
