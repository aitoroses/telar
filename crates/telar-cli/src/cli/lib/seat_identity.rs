use super::context::{Context, seat_address};
use super::home::{CliEnv, InstallationHome, read_env};
use super::query::open_readonly_store;
use super::refusal::{cli_refusal, render_refusal};
use super::{default_evaluators, default_validators};
use telar_core::case::{
    DebtSubject, Engine, Refusal, ReplayedWorld, SeatMessage, replay_from_store_with,
};
use telar_core::protocol::{CaseId, FactId, NonEmptyString};
use telar_core::seat::{SeatHolder, SeatId, SeatPhase, SeatRecord};
use telar_core::world::ManualClock;
use telar_std::host::SeatAddress;
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

pub(super) fn is_manual_holder(holder: &SeatHolder) -> bool {
    NonEmptyString::new("runner")
        .ok()
        .and_then(|key| holder.get(&key))
        .is_some_and(|val| val.as_str() == "manual")
}

pub(super) fn manual_holder() -> SeatHolder {
    let mut holder = SeatHolder::new();
    if let (Ok(k), Ok(v)) = (NonEmptyString::new("runner"), NonEmptyString::new("manual")) {
        holder.insert(k, v);
    }
    holder
}

pub(super) fn resolve_seat_context(
    explicit_seat: Option<&str>,
    cli_env: &CliEnv,
) -> Result<Context, String> {
    let env_seat = seat_address(cli_env).map_err(|r| render_refusal(&r))?;
    if let (Some(target), Some(address)) = (cli_env.explicit_instance.as_deref(), &env_seat)
        && target != address.installation
    {
        return Err(foreign_seat_verb_refusal(address, target));
    }
    let context = if let Some(raw) = explicit_seat {
        explicit_seat_context(raw, cli_env)?
    } else {
        let resolved = Context::resolve(cli_env).map_err(|r| render_refusal(&r))?;
        with_identity_seat(resolved, cli_env)?
    };
    if let Some(address) = &env_seat {
        let target = context.instance().map_err(|r| render_refusal(&r))?;
        let target_seat = context.seat().map(|s| s.seat.as_str());
        if target != address.installation || target_seat != Some(address.seat.as_str()) {
            return Err(conflicting_seat_refusal(address, &target, target_seat));
        }
    }
    Ok(context)
}

fn foreign_seat_verb_refusal(address: &SeatAddress, target: &str) -> String {
    render_refusal(&cli_refusal(
        "SEAT_VIEW_REFUSED",
        format!(
            "seat {}/{} cannot run a seat verb on foreign instance {target}",
            address.installation, address.seat
        ),
        "Unset TELAR_SEAT to act as a manual seat on another instance.",
    ))
}

fn conflicting_seat_refusal(
    address: &SeatAddress,
    target_instance: &str,
    target_seat: Option<&str>,
) -> String {
    let target = target_seat.map_or_else(
        || target_instance.to_owned(),
        |seat| format!("{target_instance}/{seat}"),
    );
    render_refusal(&cli_refusal(
        "SEAT_VIEW_REFUSED",
        format!(
            "seat {}/{} cannot act as seat {target}",
            address.installation, address.seat
        ),
        "Unset TELAR_SEAT to select a different seat with --seat.",
    ))
}

pub(super) fn parse_seat_for_context(raw: &str, context: &Context) -> Result<SeatAddress, String> {
    if raw.contains('/') {
        return SeatAddress::parse_env(raw).map_err(|err| {
            render_refusal(&cli_refusal(
                "INVALID_SEAT",
                err.to_string(),
                "Pass --seat <seat> or --seat <instance>/<seat>.",
            ))
        });
    }
    let seat_id = SeatId::new(raw).map_err(|e| {
        render_refusal(&cli_refusal(
            "INVALID_SEAT",
            e.to_string(),
            "Pass --seat <seat> or --seat <instance>/<seat>.",
        ))
    })?;
    let installation = context.instance().map_err(|r| render_refusal(&r))?;
    Ok(SeatAddress {
        installation,
        seat: seat_id.as_str().to_owned(),
    })
}

fn explicit_seat_context(raw: &str, cli_env: &CliEnv) -> Result<Context, String> {
    if raw.contains('/') {
        let addr = SeatAddress::parse_env(raw).map_err(|err| {
            render_refusal(&cli_refusal(
                "INVALID_SEAT",
                err.to_string(),
                "Pass --seat <seat> or --seat <instance>/<seat>.",
            ))
        })?;
        return Ok(Context::Seat(addr));
    }
    let context = Context::resolve(cli_env).map_err(|r| render_refusal(&r))?;
    parse_seat_for_context(raw, &context).map(Context::Seat)
}

pub(super) fn with_identity_seat(context: Context, cli_env: &CliEnv) -> Result<Context, String> {
    if context.seat().is_some() {
        return Ok(context);
    }
    let home = context.home(cli_env).map_err(|r| render_refusal(&r))?;
    Ok(interim_seat_by_identity_in_context_instance(&home)?.map_or(context, Context::Seat))
}

fn active_manual_seats(engine: &TrailEngine) -> Vec<(&SeatId, &SeatRecord)> {
    engine
        .seats()
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some() && is_manual_holder(rec.holder()))
        .collect()
}

fn describe_seats(seats: &[(&SeatId, &SeatRecord)]) -> String {
    seats
        .iter()
        .map(|(id, rec)| format!("{id} ({})", rec.role()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn pick_manual_seat(
    matches: &[(&SeatId, &SeatRecord)],
    instance: &str,
    empty_msg: String,
    ambiguous_msg: &str,
    empty_fix: String,
) -> Result<SeatId, String> {
    match matches {
        [(seat, _)] => Ok((*seat).clone()),
        [] => Err(render_refusal(&cli_refusal(
            "NO_SEAT", empty_msg, empty_fix,
        ))),
        many => Err(render_refusal(&cli_refusal(
            "AMBIGUOUS_SEAT",
            format!("{ambiguous_msg}: {}", describe_seats(many)),
            format!("Pass --seat <seat> or set TELAR_SEAT={instance}/<seat> to pick one of them."),
        ))),
    }
}

pub(super) fn resolve_manual_seat_for_answer(
    engine: &TrailEngine,
    instance: &str,
    raw_target: &str,
) -> Result<SeatId, String> {
    let matches: Vec<(&SeatId, &SeatRecord)> = if raw_target.starts_with("f-") {
        let msg_id = FactId::new(raw_target).map_err(|e| format!("INVALID_MESSAGE: {e}"))?;
        let subject = DebtSubject::Message(msg_id);
        active_manual_seats(engine)
            .into_iter()
            .filter(|(sid, _)| {
                engine
                    .seat_answerable(sid)
                    .iter()
                    .any(|d| d.subject() == &subject)
            })
            .collect()
    } else {
        let case_id = CaseId::new(raw_target).map_err(|e| format!("INVALID_CASE: {e}"))?;
        active_manual_seats(engine)
            .into_iter()
            .filter(|(sid, _)| {
                engine
                    .seat_answerable(sid)
                    .iter()
                    .any(|d| d.case_id() == &case_id && d.subject() == &DebtSubject::State)
            })
            .collect()
    };
    pick_manual_seat(
        &matches,
        instance,
        format!("no active manual seat owes on {raw_target}"),
        &format!("multiple manual seats owe on {raw_target}"),
        format!("Pass --seat <seat> or set TELAR_SEAT={instance}/<seat>."),
    )
}

pub(super) fn resolve_manual_seat_for_read(
    engine: &TrailEngine,
    instance: &str,
    message: &FactId,
) -> Result<SeatId, String> {
    let matches: Vec<(&SeatId, &SeatRecord)> = active_manual_seats(engine)
        .into_iter()
        .filter(|(sid, _)| {
            engine
                .seat_messages(sid)
                .iter()
                .any(|m| &m.message == message)
        })
        .collect();
    pick_manual_seat(
        &matches,
        instance,
        format!("no active manual seat holds message {message}"),
        &format!("multiple manual seats hold message {message}"),
        format!(
            "Pass --seat <seat> or set TELAR_SEAT={instance}/<seat>. For the host view, run telar status."
        ),
    )
}

pub(super) fn resolve_manual_seat_for_show_world(
    world: &ReplayedWorld,
    instance: &str,
) -> Result<SeatId, Refusal> {
    let all: Vec<(&SeatId, &SeatRecord)> = world
        .seats()
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some() && is_manual_holder(rec.holder()))
        .collect();
    let owing: Vec<(&SeatId, &SeatRecord)> = all
        .iter()
        .copied()
        .filter(|(sid, _)| {
            !world.seat_debts(sid).is_empty()
                || world.seat_messages(sid).iter().any(SeatMessage::is_unread)
        })
        .collect();
    let candidates = if owing.is_empty() { all } else { owing };
    match candidates.as_slice() {
        [(seat, _)] => Ok((*seat).clone()),
        [] => Err(cli_refusal(
            "NO_SEAT",
            "no seat resolves from this context",
            format!(
                "Pass --seat <seat> or set TELAR_SEAT={instance}/<seat>. For the host view, run telar status."
            ),
        )),
        many => Err(cli_refusal(
            "AMBIGUOUS_SEAT",
            format!("multiple manual seats are active: {}", describe_seats(many)),
            format!("Pass --seat <seat> or set TELAR_SEAT={instance}/<seat> to pick one of them."),
        )),
    }
}

fn interim_seat_by_identity_in_context_instance(
    home: &InstallationHome,
) -> Result<Option<SeatAddress>, String> {
    if !home.has_trail() {
        return Ok(None);
    }
    let store = open_readonly_store(home).map_err(|(code, msg)| {
        render_refusal(&cli_refusal(
            code,
            msg,
            "Run telar host once to create the trail.",
        ))
    })?;
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|err| {
            render_refusal(&cli_refusal(
                "REPLAY_ERROR",
                err.to_string(),
                "Run telar replay to see where the trail breaks.",
            ))
        })?;
    let seats: Vec<SeatId> = world
        .seats()
        .values()
        .filter(|seat| seat.phase() == SeatPhase::Active)
        .filter(|seat| {
            seat.identity()
                .is_some_and(|id| read_env(id.env.as_str()).as_deref() == Some(id.value.as_str()))
        })
        .map(|seat| seat.id().clone())
        .collect();
    let name = &home.name;
    match seats.as_slice() {
        [] => Ok(None),
        [seat] => Ok(Some(SeatAddress {
            installation: name.clone(),
            seat: seat.as_str().to_owned(),
        })),
        many => {
            let ids: Vec<&str> = many.iter().map(SeatId::as_str).collect();
            Err(render_refusal(&cli_refusal(
                "AMBIGUOUS_SEAT",
                format!(
                    "seats {} of installation {name} all declared this environment's identity",
                    ids.join(", ")
                ),
                format!("Set TELAR_SEAT={name}/<seat> to pick one of them."),
            )))
        }
    }
}
