use super::attach::pick_session;
use super::config::HostConfig;
use super::conversation_auth::{Binding, Credentials, KeyError, Purpose, generation};
use super::conversation_host::{Keys, admitted};
use super::conversation_requests::{
    Candidate, ConversationRequests, Reason, Receipt, Target, blocked,
};
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::seat_hold::{live_seat_hold, with_trail};
use super::seat_state::{deferred, is_seat_local};
use std::io::Write;
use std::path::Path;
use telar_core::seat::{SeatId, SeatPhase};

pub(super) type Host<'a> = (&'a HostConfig, &'a InstallationHome, &'a Keys);

enum Check {
    Valid(Target),
    Unchecked,
    Invalid(Reason),
    Uncertain(String),
}

fn has_seat_state(home: &InstallationHome, seat: &str) -> bool {
    let rel = format!("seats/{seat}.json");
    home.state_files()
        .and_then(|s| s.probe_exists(&rel).map_err(|e| e.to_string()))
        .unwrap_or(false)
}

fn check_key(
    keys: &Keys,
    b: &Binding,
    surfaces: impl Iterator<Item = String>,
    (profile, session): (&str, &str),
) -> Check {
    let dir = match keys {
        Keys::At(dir) => dir.as_path(),
        Keys::Unset => return Check::Invalid(Reason::Revoked),
        Keys::Off => return Check::Unchecked,
    };
    let unavail = || Check::Uncertain(blocked(&b.seat, "its surface credentials are unavailable"));
    let Ok(creds) = Credentials::open(dir) else {
        return unavail();
    };
    match creds.distinct_key(&b.instance, (Purpose::Surface, &b.surface), surfaces) {
        Ok(key) => key
            .authority(b)
            .map_or(Check::Invalid(Reason::Revoked), |a| {
                Check::Valid(Target::new(profile, session, &a))
            }),
        Err(KeyError::Invalid(_)) => Check::Invalid(Reason::Revoked),
        Err(KeyError::Unavailable(_)) => unavail(),
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Admit,
    Recheck,
}

fn current_target(
    (cfg, home, keys): Host<'_>,
    t: &OpenedTrail,
    b: &Binding,
    scope: Scope,
) -> Check {
    let Ok(sid) = SeatId::new(b.seat.as_str()) else {
        return Check::Invalid(Reason::SeatEnded);
    };
    let seat = t.engine.seats().get(&sid);
    let Some(seat) = seat.filter(|r| r.phase() == SeatPhase::Active) else {
        return Check::Invalid(Reason::SeatEnded);
    };
    let role = seat.role().as_str().to_owned();
    let surfaces = match admitted(cfg, home, t) {
        Ok(Some(s)) if s.contains(&b.surface) => s,
        Ok(_) => return Check::Invalid(Reason::Revoked),
        Err(_) => {
            return Check::Uncertain(blocked(&b.seat, "its surface authority cannot be checked"));
        }
    };
    let (profile, session) = match pick_session((cfg, home), t, (&sid, &role)) {
        Ok(pair) => pair,
        Err(e) if e.starts_with("STATE_ERROR") => {
            return Check::Uncertain(blocked(&b.seat, "its seat state is unreadable"));
        }
        Err(e)
            if matches!(scope, Scope::Recheck)
                && e.starts_with("NO_SESSION")
                && !has_seat_state(home, &b.seat) =>
        {
            return Check::Uncertain(blocked(&b.seat, "its seat state is unreadable"));
        }
        Err(_) => return Check::Invalid(Reason::SessionChanged),
    };
    let profile = profile.key();
    if generation(&profile, &session) != b.generation {
        return Check::Invalid(Reason::SessionChanged);
    }
    check_key(keys, b, surfaces.into_iter(), (&profile, &session))
}

pub(super) fn admit(
    (cfg, home, creds): (&HostConfig, &InstallationHome, &Path),
    t: &mut OpenedTrail,
    (binding, id): (&Binding, &str),
    text: &str,
) -> Result<Receipt, String> {
    let journal = ConversationRequests::for_home(home);
    journal.admissible(binding, id)?;
    let _guard = journal.guard(&binding.seat)?;
    let sid = SeatId::new(binding.seat.as_str()).map_err(|e| format!("STALE_BINDING: {e}"))?;
    let keys = Keys::At(creds.to_path_buf());
    with_trail(t, cfg.spec.cases(), |tr| {
        let target = match current_target((cfg, home, &keys), tr, binding, Scope::Admit) {
            Check::Valid(target) => target,
            Check::Invalid(r) => {
                return Err(format!(
                    "STALE_BINDING: the binding is no longer current ({r:?})"
                ));
            }
            Check::Uncertain(err) => return Err(err),
            Check::Unchecked => {
                return Err(String::from(
                    "STALE_BINDING: the binding cannot be verified",
                ));
            }
        };
        let held = live_seat_hold(tr, home, &sid)?.is_some();
        journal.record((binding, id), &target, text, held.then_some(Reason::Held))
    })
}

fn recheck_seat(
    host: Host<'_>,
    t: &mut OpenedTrail,
    seat: &str,
    err: &mut impl Write,
) -> Result<Option<Candidate>, String> {
    let journal = ConversationRequests::for_home(host.1);
    let _guard = journal.guard(seat)?;
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    with_trail(t, host.0.spec.cases(), |tr| {
        journal.flush_notices(seat, err)?;
        let Some(found) = journal.candidate(seat)? else {
            return Ok(None);
        };
        let invalid = match current_target(host, tr, &found.binding, Scope::Recheck) {
            Check::Valid(now) if now == found.target => None,
            Check::Valid(_) => Some(Reason::Revoked),
            Check::Unchecked => None,
            Check::Invalid(reason) => Some(reason),
            Check::Uncertain(msg) => return Err(msg),
        };
        if let Some(reason) = invalid {
            journal.refuse_and_notify(seat, reason, err)?;
            return Ok(None);
        }
        if live_seat_hold(tr, host.1, &sid)?.is_some() {
            return Ok(None);
        }
        Ok(Some(found))
    })
}

pub(super) fn recheck(
    (cfg, home, creds): (&HostConfig, &InstallationHome, &Path),
    t: &mut OpenedTrail,
    seat: &str,
    err: &mut impl Write,
) -> Result<Option<Candidate>, String> {
    let keys = Keys::At(creds.to_path_buf());
    recheck_seat((cfg, home, &keys), t, seat, err)
}

pub(super) fn reconcile(
    host: Host<'_>,
    t: &mut OpenedTrail,
    err: &mut impl Write,
) -> Result<(), String> {
    let seats = match ConversationRequests::for_home(host.1).seats() {
        Ok(seats) => seats,
        Err(e) if is_seat_local(&e) => return writeln!(err, "{e}").map_err(|w| w.to_string()),
        Err(e) => return Err(e),
    };
    for seat in seats {
        match recheck_seat(host, t, &seat, err) {
            Ok(_) => {}
            Err(e) if is_seat_local(&e) => deferred(err, &seat, &e)?,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
