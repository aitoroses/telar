use super::draft::live_clock;
use super::home::{InstallationHome, TRAIL_FILE, files_for_dir};
use super::read_model::Viewed;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CasePhase, CaseSnapshot, ReplayedWorld};
use telar_core::protocol::{CaseId, RecordMode};
use telar_core::seat::{Principal, SeatId, SeatKey, SeatRecord};
use telar_core::trail::{
    BoundResolutionKind, CheckMethod, ChildEndOutcome, Entry, Fact, MessageOrigin, MissActionKind,
    OpenOrigin, Provenance, Seq,
};
use telar_core::world::Clock;
use telar_powers::files::FilesError;
use telar_store::sqlite::SqliteTrailStore;

pub(super) type QueryFailure = (&'static str, String);

type CaseSpan = (i64, Option<i64>);
type StoryParts = (String, String, String);
type Ctx<'a> = (&'a str, &'a str);

pub(super) fn try_run_std_query(
    name: &str,
    args: &[String],
    home: &InstallationHome,
    principal: &Principal,
) -> Option<Result<Value, QueryFailure>> {
    match name {
        "cases" => Some(run_cases(args, home, principal)),
        "case-story" => Some(run_case_story(args, home, principal)),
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

fn replay_readonly(home: &InstallationHome, principal: &Principal) -> Result<Viewed, QueryFailure> {
    let (path, store) = open_readonly_store(home)?;
    Viewed::replay(&store, principal).map_err(|e| ("QUERY_FAILED", format!("{path}: {e}")))
}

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

fn run_cases(
    args: &[String],
    home: &InstallationHome,
    principal: &Principal,
) -> Result<Value, QueryFailure> {
    if !args.is_empty() {
        return Err((
            "INVALID_QUERY_ARGS",
            String::from("query \"cases\" takes no arguments"),
        ));
    }
    let viewed = replay_readonly(home, principal)?;
    let (world, scope) = (&viewed.world, viewed.snapshot.scope());
    let last_at = world.entries().last().map(|e| e.at().as_i64());
    let now_ms = live_clock(last_at)
        .map_err(|msg| ("QUERY_FAILED", msg))?
        .now_utc_ms()
        .as_i64();
    let times = collect_case_times(world.entries());
    let rows = (world.cases().iter())
        .filter(|(cid, _)| scope.visible().contains(*cid))
        .map(|(cid, snap)| case_row(world, cid, snap, times.get(cid).copied(), now_ms))
        .collect();
    Ok(Value::Array(rows))
}

fn run_case_story(
    args: &[String],
    home: &InstallationHome,
    principal: &Principal,
) -> Result<Value, QueryFailure> {
    let [raw_id] = args else {
        return Err((
            "INVALID_QUERY_ARGS",
            String::from("query \"case-story\" requires one argument: <case-id>"),
        ));
    };
    let case_id = CaseId::new(raw_id)
        .map_err(|err| ("INVALID_CASE", format!("invalid case id {raw_id:?}: {err}")))?;
    let viewed = replay_readonly(home, principal)?;
    if !viewed.snapshot.scope().visible().contains(&case_id) {
        return Ok(Value::Array(Vec::new()));
    }
    let world = &viewed.world;
    let rows = (world.entries().iter())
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

fn binding_desc(b: &SeatKey) -> String {
    match b {
        SeatKey::Case { case_id } => format!("case {case_id}"),
        SeatKey::All => String::from("all"),
        SeatKey::Field { field, value } => format!("{field}={value}"),
        SeatKey::Ancestor { protocol, case_id } => format!("under {protocol} {case_id}"),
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
        OpenOrigin::Source(event) => format!("source {} key {}", event.instance, event.key),
    }
}

fn describe_fact(
    fact: &Fact,
    prov: &Provenance,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> StoryParts {
    let ctx = (prov.source(), prov.method());
    match fact {
        Fact::CaseOpened { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ChildEnded { .. }
        | Fact::CaseDataRecorded { .. } => describe_case_part(fact, ctx),
        Fact::SeatBound { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. } => describe_seat(fact, ctx),
        Fact::BoundLimitReached { .. } | Fact::BoundResolved { .. } => describe_bound(fact, ctx),
        Fact::MessageRecorded { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. } => describe_msg(fact, ctx, seats),
        Fact::CheckObserved { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. } => describe_world(fact, ctx),
        Fact::SpecAdopted { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::ExtensionObserved(_)
        | Fact::ClockAdvanced { .. }
        | Fact::WorkRecorded { .. } => sp(ctx.0, fact.kind_str(), ctx.1),
    }
}

fn describe_case_part(fact: &Fact, (src, meth): Ctx<'_>) -> StoryParts {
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
        return sp(src, what, open_origin_why(origin, meth));
    }
    if let Fact::StepTaken {
        step,
        from,
        to,
        visit,
        ..
    } = fact
    {
        return sp(
            src,
            format!("step {step}: {from} -> {to} (visit {})", visit.as_i64()),
            meth,
        );
    }
    describe_case_end(fact, (src, meth))
}

fn describe_case_end(fact: &Fact, (src, meth): Ctx<'_>) -> StoryParts {
    if let Fact::CaseClosed { state, .. } = fact {
        return sp(src, format!("closed in state {state}"), meth);
    }
    if let Fact::CaseCancelled { reason, .. } = fact {
        return sp(src, "cancelled case", reason.as_str());
    }
    if let Fact::ChildEnded {
        child_case_id: c,
        protocol: p,
        outcome,
        ..
    } = fact
    {
        let end = match outcome {
            ChildEndOutcome::Closed => "closed",
            ChildEndOutcome::Cancelled => "cancelled",
        };
        return sp(src, format!("child {c} ({p}) {end}"), meth);
    }
    if let Fact::CaseDataRecorded { field, mode, .. } = fact {
        let v = match mode {
            RecordMode::Set => "set",
            RecordMode::Append => "appended",
        };
        return sp(src, format!("{v} data field {field}"), meth);
    }
    sp(src, fact.kind_str(), meth)
}

fn describe_seat(fact: &Fact, (src, meth): Ctx<'_>) -> StoryParts {
    if let Fact::SeatBound {
        seat_id: s,
        role: r,
        binding: b,
        holder,
        ..
    } = fact
    {
        let what = if holder.is_empty() {
            format!("bound seat {s} as {r} ({})", binding_desc(b))
        } else {
            let held: Vec<String> = holder.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("seat {s} held by {}", held.join(", "))
        };
        return sp(format!("{r} ({s})"), what, meth);
    }
    if let Fact::AnswerRecorded {
        seat_id: s,
        role: r,
        shape,
        ..
    } = fact
    {
        return sp(
            format!("{r} ({s})"),
            format!("answered {}", shape.as_str()),
            meth,
        );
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
        return sp(format!("{r} ({s})"), what, meth);
    }
    sp(src, fact.kind_str(), meth)
}

fn describe_bound(fact: &Fact, (src, meth): Ctx<'_>) -> StoryParts {
    if let Fact::BoundLimitReached {
        step,
        limit,
        owner_role: r,
        ..
    } = fact
    {
        return sp(
            r.as_str(),
            format!("bound limit {} reached on step {step}", limit.get()),
            meth,
        );
    }
    if let Fact::BoundResolved {
        step,
        resolution,
        note,
        ..
    } = fact
    {
        let kind = match resolution {
            BoundResolutionKind::Hold => "hold",
            BoundResolutionKind::Abort => "abort",
        };
        return sp(
            src,
            format!("resolved bound on step {step}: {kind}"),
            note.as_str(),
        );
    }
    sp(src, fact.kind_str(), meth)
}

fn describe_msg(
    fact: &Fact,
    (src, meth): Ctx<'_>,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> StoryParts {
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
        return sp(who, format!("sent {message_kind} to {to_role}"), why);
    }
    if let Fact::MessageDelivered(d) = fact {
        return sp(
            seat_who(seats, d.seat_id()),
            format!("delivered {} (attempt {})", d.message(), d.attempt().get()),
            meth,
        );
    }
    if let Fact::MessageWithheld {
        message: m,
        seat_id: s,
        attempt: a,
        reason,
        ..
    } = fact
    {
        return sp(
            seat_who(seats, s),
            format!("withheld {m} (attempt {})", a.get()),
            reason.as_str(),
        );
    }
    describe_ack(fact, (src, meth), seats)
}

fn describe_ack(
    fact: &Fact,
    (src, meth): Ctx<'_>,
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> StoryParts {
    if let Fact::MessageRead {
        message: m,
        seat_id: s,
        ..
    } = fact
    {
        return sp(seat_who(seats, s), format!("read {m}"), meth);
    }
    if let Fact::MessageAcked {
        message: m,
        seat_id: s,
        role: r,
        ..
    } = fact
    {
        return sp(format!("{r} ({s})"), format!("acked {m}"), meth);
    }
    if let Fact::AckMissed {
        message: m,
        attempt: a,
        action,
        ..
    } = fact
    {
        let act = match action {
            MissActionKind::Redeliver => "redeliver",
            MissActionKind::Open => "open",
        };
        return sp(
            src,
            format!("ack missed on {m} (attempt {}): {act}", a.get()),
            meth,
        );
    }
    if let Fact::AckMissOpenRefused {
        message: m,
        attempt: a,
        code,
        ..
    } = fact
    {
        return sp(
            src,
            format!("ack-miss open refused on {m} (attempt {})", a.get()),
            code.as_str(),
        );
    }
    sp(src, fact.kind_str(), meth)
}

fn describe_world(fact: &Fact, (src, meth): Ctx<'_>) -> StoryParts {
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
        return sp(
            who,
            format!("check {check} {verdict}"),
            hint.as_deref().unwrap_or(meth),
        );
    }
    if let Fact::ActionRequested { step, action, .. } = fact {
        return sp(
            src,
            format!("requested action {action}"),
            format!("effect of step {step}"),
        );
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
        return sp(
            src,
            format!("action {action} {verdict} (request {req})"),
            why,
        );
    }
    sp(src, fact.kind_str(), meth)
}
