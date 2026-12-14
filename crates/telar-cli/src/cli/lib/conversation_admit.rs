use super::attach::pick_session;
use super::config::HostConfig;
use super::conversation_auth::{Binding, Credentials, Purpose, generation};
use super::conversation_host::admitted;
use super::conversation_requests::{Candidate, ConversationRequests, Reason, Receipt, Target};
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::seat_hold::{live_seat_hold, with_trail};
use super::seat_state::{deferred, is_seat_local};
use std::io::Write;
use std::path::Path;
use telar_core::seat::{SeatId, SeatPhase};

pub(super) type Host<'a> = (&'a HostConfig, &'a InstallationHome, &'a Path);

fn current_target(
    (cfg, home, creds): Host<'_>,
    t: &OpenedTrail,
    b: &Binding,
) -> Result<Target, Reason> {
    let sid = SeatId::new(b.seat.as_str()).ok().ok_or(Reason::SeatEnded)?;
    let seat = t.engine.seats().get(&sid);
    let active = seat.filter(|r| r.phase() == SeatPhase::Active);
    let role = active.ok_or(Reason::SeatEnded)?.role().as_str().to_owned();
    let open = admitted(cfg, home, t).is_some_and(|s| s.contains(&b.surface));
    let creds = Credentials::open(creds).ok().filter(|_| open);
    let key = creds.and_then(|c| c.key(&b.instance, Purpose::Surface, &b.surface).ok());
    let authority = key.and_then(|k| k.authority(b)).ok_or(Reason::Revoked)?;
    let picked = pick_session((cfg, home), t, (&sid, &role));
    let (profile, session) = picked.ok().ok_or(Reason::SessionChanged)?;
    let profile = profile.key();
    if generation(&profile, &session) != b.generation {
        return Err(Reason::SessionChanged);
    }
    Ok(Target::new(&profile, &session, &authority))
}

pub(super) fn admit(
    host: Host<'_>,
    t: &mut OpenedTrail,
    (binding, id): (&Binding, &str),
    text: &str,
) -> Result<Receipt, String> {
    let journal = ConversationRequests::for_home(host.1);
    journal.admissible(binding, id)?;
    let _guard = journal.guard(&binding.seat)?;
    let sid = SeatId::new(binding.seat.as_str()).map_err(|e| format!("STALE_BINDING: {e}"))?;
    with_trail(t, host.0.spec.cases(), |tr| {
        let target = current_target(host, tr, binding).map_err(|reason| {
            format!("STALE_BINDING: the binding is no longer current ({reason:?})")
        })?;
        let held = live_seat_hold(tr, host.1, &sid)?.is_some();
        journal.record((binding, id), &target, text, held.then_some(Reason::Held))
    })
}

pub(super) fn recheck(
    host: Host<'_>,
    t: &mut OpenedTrail,
    seat: &str,
) -> Result<Option<Candidate>, String> {
    let journal = ConversationRequests::for_home(host.1);
    let _guard = journal.guard(seat)?;
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    with_trail(t, host.0.spec.cases(), |tr| {
        let Some(found) = journal.candidate(seat)? else {
            return Ok(None);
        };
        let now = current_target(host, tr, &found.binding);
        let same = now.and_then(|n| (n == found.target).then_some(()).ok_or(Reason::Revoked));
        match same {
            Err(reason) => journal.refuse_pending(seat, reason).map(|_| None),
            Ok(()) if live_seat_hold(tr, host.1, &sid)?.is_some() => Ok(None),
            Ok(()) => Ok(Some(found)),
        }
    })
}

pub(super) fn reconcile(
    host: Host<'_>,
    t: &mut OpenedTrail,
    err: &mut impl Write,
) -> Result<(), String> {
    for seat in ConversationRequests::for_home(host.1).seats()? {
        match recheck(host, t, &seat) {
            Err(e) if is_seat_local(&e) => deferred(err, &seat, &e)?,
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Ok(())
}
