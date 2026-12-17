use super::attach::pick_session_from;
use super::config::{HostConfig, ProfileConfig};
use super::conversation_auth::{Binding, Credentials, KeyError, Purpose, generation};
use super::conversation_host::{Dispatch, Keys, admitted};
use super::conversation_requests::{
    Aim, Candidate, ConversationRequests, Interrupt, Invalidation, Reason, Receipt, Target, blocked,
};
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::seat_hold::{live_seat_hold, with_trail};
use super::seat_state::{deferred, is_seat_local, read_seat_state_opt};
use std::io::Write;
use std::path::Path;
use telar_core::seat::{SeatId, SeatPhase};

pub(super) type Host<'a> = (&'a HostConfig, &'a InstallationHome, &'a Keys);

#[derive(Debug, Clone)]
pub(super) struct ApprovedSubmit {
    pub(super) candidate: Candidate,
    pub(super) profile: ProfileConfig,
    pub(super) session: String,
}

#[derive(Debug, Clone)]
pub(super) enum RequestDecision {
    Free,
    Deferred,
    Approved(Box<ApprovedSubmit>),
}

struct VerifiedTarget {
    target: Target,
    profile: ProfileConfig,
    session: String,
}

enum Check {
    Valid(Box<VerifiedTarget>),
    Unchecked,
    Invalid(Invalidation),
    Uncertain(String),
}

fn check_key(
    keys: &Keys,
    b: &Binding,
    surfaces: impl Iterator<Item = String>,
    (profile, session): (ProfileConfig, String),
) -> Check {
    let dir = match keys {
        Keys::At(dir) => dir.as_path(),
        Keys::Unset => return Check::Invalid(Invalidation::Revoked),
        Keys::Off => return Check::Unchecked,
    };
    let unavail = || Check::Uncertain(blocked(&b.seat, "its surface credentials are unavailable"));
    let Ok(creds) = Credentials::open(dir) else {
        return unavail();
    };
    let key_str = profile.key();
    match creds.distinct_key(&b.instance, (Purpose::Surface, &b.surface), surfaces) {
        Ok(key) => key
            .authority(b)
            .map_or(Check::Invalid(Invalidation::Revoked), |a| {
                Check::Valid(Box::new(VerifiedTarget {
                    target: Target::new(&key_str, &session, &a),
                    profile,
                    session,
                }))
            }),
        Err(KeyError::Invalid(_)) => Check::Invalid(Invalidation::Revoked),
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
        return Check::Invalid(Invalidation::SeatEnded);
    };
    let seat = t.engine.seats().get(&sid);
    let Some(seat) = seat.filter(|r| r.phase() == SeatPhase::Active) else {
        return Check::Invalid(Invalidation::SeatEnded);
    };
    let role = seat.role().as_str().to_owned();
    let surfaces = match admitted(cfg, home, t) {
        Ok(Some(s)) if s.contains(&b.surface) => s,
        Ok(_) => return Check::Invalid(Invalidation::Revoked),
        Err(_) => {
            return Check::Uncertain(blocked(&b.seat, "its surface authority cannot be checked"));
        }
    };
    let unread = || Check::Uncertain(blocked(&b.seat, "its seat state is unreadable"));
    let Ok(state) = read_seat_state_opt(home, &b.seat) else {
        return unread();
    };
    if matches!(scope, Scope::Recheck) && state.is_none() {
        #[cfg(test)]
        admit_seam::on_absent(home, &b.seat);
        return unread();
    }
    let Ok((profile, session)) = pick_session_from(cfg, t, (&sid, &role), state.as_ref()) else {
        return Check::Invalid(Invalidation::SessionChanged);
    };
    if generation(&profile.key(), &session) != b.generation {
        return Check::Invalid(Invalidation::SessionChanged);
    }
    check_key(keys, b, surfaces.into_iter(), (profile, session))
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
            Check::Valid(verified) => verified.target,
            Check::Invalid(r) => return Err(format!("STALE_BINDING: binding not current ({r:?})")),
            Check::Uncertain(err) => return Err(err),
            Check::Unchecked => return Err(String::from("STALE_BINDING: cannot verify binding")),
        };
        let held = live_seat_hold(tr, home, &sid)?.is_some();
        journal.record((binding, id), &target, text, held.then_some(Reason::Held))
    })
}

pub(super) fn interrupt(
    (cfg, home, creds): (&HostConfig, &InstallationHome, &Path),
    (t, turns): (&mut OpenedTrail, &super::turn_pool::TurnPool),
    (binding, id): (&Binding, &str),
    (attempt, dispatch): (&str, Dispatch),
) -> Result<Receipt, String> {
    if dispatch != Dispatch::Allow {
        return Err(String::from(
            "REFUSED: this host session accepts no interventions",
        ));
    }
    let journal = ConversationRequests::for_home(home);
    journal.admissible(binding, id)?;
    let _guard = journal.guard(&binding.seat)?;
    let sid = SeatId::new(binding.seat.as_str()).map_err(|e| format!("STALE_BINDING: {e}"))?;
    let keys = Keys::At(creds.to_path_buf());
    let (target, held, same) = with_trail(t, cfg.spec.cases(), |tr| {
        let (target, owner) = match current_target((cfg, home, &keys), tr, binding, Scope::Admit) {
            Check::Valid(verified) => (verified.target, (verified.profile.key(), verified.session)),
            Check::Invalid(r) => return Err(format!("STALE_BINDING: binding not current ({r:?})")),
            Check::Uncertain(err) => return Err(err),
            Check::Unchecked => return Err(String::from("STALE_BINDING: cannot verify binding")),
        };
        let same = turns
            .attempt_owner(&binding.seat, attempt)
            .is_some_and(|(profile, session)| {
                profile == owner.0 && session.as_deref() == Some(owner.1.as_str())
            });
        Ok((target, live_seat_hold(tr, home, &sid)?.is_some(), same))
    })?;
    let live = !held && same && turns.attempt_live(&binding.seat, attempt);
    let aim = if live { Aim::Running } else { Aim::Gone };
    match journal.begin_interrupt((binding, id), &target, attempt, aim)? {
        Interrupt::Stored(receipt) => Ok(receipt),
        Interrupt::Accepted if turns.interrupt_if_current(&binding.seat, attempt) => {
            Ok(Receipt::Executing)
        }
        Interrupt::Accepted => journal.refuse_control((binding, id)),
    }
}

pub(super) fn inspect_for_dispatch(
    host: Host<'_>,
    t: &mut OpenedTrail,
    seat: &str,
) -> Result<RequestDecision, String> {
    let journal = ConversationRequests::for_home(host.1);
    if !journal.reserved(seat)? {
        return Ok(RequestDecision::Free);
    }
    let _guard = journal.guard(seat)?;
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    with_trail(t, host.0.spec.cases(), |tr| {
        if journal.has_unresolved_send(seat)? {
            return Ok(RequestDecision::Deferred);
        }
        let Some(found) = journal.candidate(seat)? else {
            return Ok(if journal.reserved(seat)? {
                RequestDecision::Deferred
            } else {
                RequestDecision::Free
            });
        };
        let verified = match current_target(host, tr, &found.binding, Scope::Recheck) {
            Check::Valid(now) if now.target == found.target => *now,
            Check::Valid(_) | Check::Unchecked | Check::Invalid(_) | Check::Uncertain(_) => {
                return Ok(RequestDecision::Deferred);
            }
        };
        if live_seat_hold(tr, host.1, &sid)?.is_some() {
            return Ok(RequestDecision::Deferred);
        }
        Ok(RequestDecision::Approved(Box::new(ApprovedSubmit {
            candidate: found,
            profile: verified.profile,
            session: verified.session,
        })))
    })
}

pub(super) fn inspect_locked(
    (host, dispatch): (Host<'_>, Dispatch),
    tr: &mut OpenedTrail,
    seat: &str,
    err: &mut impl Write,
) -> Result<RequestDecision, String> {
    let journal = ConversationRequests::for_home(host.1);
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    journal.resume_refusals(seat, Some(err))?;
    if journal.has_unresolved_send(seat)? {
        return Ok(RequestDecision::Deferred);
    }
    let Some(found) = journal.candidate(seat)? else {
        return Ok(if journal.reserved(seat)? {
            RequestDecision::Deferred
        } else {
            RequestDecision::Free
        });
    };
    let verified = match current_target(host, tr, &found.binding, Scope::Recheck) {
        Check::Valid(now) if now.target == found.target => Some(*now),
        Check::Valid(_) => {
            let _ = journal.refuse_pending_with(seat, Invalidation::Revoked, Some(err))?;
            return Ok(RequestDecision::Free);
        }
        Check::Unchecked => None,
        Check::Invalid(reason) => {
            let _ = journal.refuse_pending_with(seat, reason, Some(err))?;
            return Ok(RequestDecision::Free);
        }
        Check::Uncertain(msg) => return Err(msg),
    };
    if live_seat_hold(tr, host.1, &sid)?.is_some() {
        return Ok(RequestDecision::Deferred);
    }
    match (dispatch, verified) {
        (Dispatch::Allow, Some(v)) => Ok(RequestDecision::Approved(Box::new(ApprovedSubmit {
            candidate: found,
            profile: v.profile,
            session: v.session,
        }))),
        (Dispatch::ReconcileOnly, _) | (Dispatch::Allow, None) => Ok(RequestDecision::Deferred),
    }
}

pub(super) fn inspect_seat_request(
    (host, dispatch): (Host<'_>, Dispatch),
    t: &mut OpenedTrail,
    seat: &str,
    err: &mut impl Write,
) -> Result<RequestDecision, String> {
    let journal = ConversationRequests::for_home(host.1);
    let _guard = journal.guard(seat)?;
    with_trail(t, host.0.spec.cases(), |tr| {
        inspect_locked((host, dispatch), tr, seat, err)
    })
}

fn recheck_seat(
    host: Host<'_>,
    t: &mut OpenedTrail,
    seat: &str,
    err: &mut impl Write,
) -> Result<Option<Candidate>, String> {
    match inspect_seat_request((host, Dispatch::Allow), t, seat, err)? {
        RequestDecision::Approved(approved) => Ok(Some(approved.candidate)),
        RequestDecision::Free | RequestDecision::Deferred => Ok(None),
    }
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
    let journal = ConversationRequests::for_home(host.1);
    let seats = match journal.seats() {
        Ok(seats) => seats,
        Err(e) if is_seat_local(&e) => {
            drop(writeln!(err, "{e}"));
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    for seat in seats {
        match journal.needs_reconcile(&seat) {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) if is_seat_local(&e) => {
                deferred(err, &seat, &e);
                continue;
            }
            Err(e) => return Err(e),
        }
        match recheck_seat(host, t, &seat, err) {
            Ok(_) => {}
            Err(e) if is_seat_local(&e) => deferred(err, &seat, &e),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "conversation_admit_test.rs"]
mod admit_seam;
