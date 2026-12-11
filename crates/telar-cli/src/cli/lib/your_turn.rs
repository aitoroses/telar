use super::home::InstallationHome;
use super::seat_identity::{is_manual_seat, merged_seat_holder};
use super::status_view::seat_covers_case;
use core::net::{Ipv4Addr, Ipv6Addr};
use std::collections::BTreeSet;
use telar_core::case::{CaseSnapshot, Engine, SeatDelivery};
use telar_core::protocol::{CaseId, DataMap, DisplaySpec, ExactJson, RoleName};
use telar_core::world::ManualClock;
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{StatusCaseKind, case_title_with_spec};

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

pub(super) fn your_turn_case_kind(
    home: &InstallationHome,
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> StatusCaseKind {
    let role_names = roles.iter().map(|r| r.as_str().to_owned()).collect();
    let Some(snap) = engine.snapshot(cid) else {
        return StatusCaseKind::YourTurn {
            roles: role_names,
            question: String::from("awaiting answer"),
            link: None,
            link_label: None,
        };
    };
    let display = engine
        .spec_for_case(cid)
        .and_then(|s| s.protocols().get(snap.protocol()))
        .and_then(|p| p.display.as_ref());
    let question = resolve_question((home, engine), cid, snap, display, roles);
    let link = resolve_link((home, engine), cid, snap, display, roles);
    let link_label = link.as_ref().map(|_| resolve_link_label(engine, snap));
    StatusCaseKind::YourTurn {
        roles: role_names,
        question,
        link,
        link_label,
    }
}

fn resolve_question(
    (home, engine): (&InstallationHome, &TrailEngine),
    cid: &CaseId,
    snap: &CaseSnapshot,
    display: Option<&DisplaySpec>,
    roles: &BTreeSet<RoleName>,
) -> String {
    if let Some(clean) = display
        .and_then(|d| d.prompt.as_ref())
        .and_then(|p| p.render(snap.data()).ok())
        .and_then(|r| non_empty_single_line(&r))
    {
        return clean;
    }
    if let Some(msg) = engine
        .seats()
        .iter()
        .filter(|(sid, r)| {
            r.as_active().is_some()
                && is_manual_seat(home, sid.as_str(), r.holder())
                && roles.contains(r.role())
        })
        .find_map(|(sid, _)| {
            engine
                .seat_messages(sid)
                .into_iter()
                .filter(|m| &m.case_id == cid && m.is_actionable_unread())
                .find_map(|m| match m.delivery {
                    SeatDelivery::Delivered {
                        rendered,
                        read: false,
                    } => rendered.lines().find_map(non_empty_single_line),
                    SeatDelivery::Delivered { read: true, .. } | SeatDelivery::Withheld => None,
                })
        })
    {
        return msg;
    }
    let (title, src) = case_title_with_spec(engine.spec_for_case(cid), snap);
    (src == "declared")
        .then(|| non_empty_single_line(&title))
        .flatten()
        .unwrap_or_else(|| snap.protocol().as_str().to_owned())
}

fn resolve_link(
    (home, engine): (&InstallationHome, &TrailEngine),
    cid: &CaseId,
    snap: &CaseSnapshot,
    display: Option<&DisplaySpec>,
    roles: &BTreeSet<RoleName>,
) -> Option<String> {
    display
        .and_then(|d| d.link.as_ref())
        .and_then(|l| l.render(snap.data()).ok())
        .and_then(|r| valid_http_url(&r))
        .or_else(|| manual_holder_url(home, engine, cid, roles))
        .or_else(|| data_url_ref(snap.data()))
}

fn manual_holder_url(
    home: &InstallationHome,
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> Option<String> {
    engine
        .seats()
        .iter()
        .filter(|(sid, r)| {
            r.as_active().is_some()
                && is_manual_seat(home, sid.as_str(), r.holder())
                && roles.contains(r.role())
                && seat_covers_case(engine, sid, cid)
        })
        .find_map(|(sid, r)| {
            merged_seat_holder(Some(home), sid.as_str(), r.holder())
                .get("url")
                .and_then(|v| valid_http_url(v.as_str()))
        })
}

fn data_url_ref(data: &DataMap) -> Option<String> {
    data.get("url")
        .and_then(ExactJson::as_str)
        .and_then(valid_http_url)
        .or_else(|| {
            data.values().find_map(|val| {
                let ExactJson::Object(map) = val else {
                    return None;
                };
                map.get("url")
                    .and_then(ExactJson::as_str)
                    .and_then(valid_http_url)
                    .or_else(|| {
                        (map.get("kind").and_then(ExactJson::as_str) == Some("url"))
                            .then(|| map.get("id").and_then(ExactJson::as_str))
                            .flatten()
                            .and_then(valid_http_url)
                    })
            })
        })
}

fn resolve_link_label(engine: &TrailEngine, snap: &CaseSnapshot) -> String {
    snap.parent()
        .and_then(|pid| {
            let ps = engine.snapshot(pid)?;
            let (title, src) = case_title_with_spec(engine.spec_for_case(pid), ps);
            (src == "declared").then(|| non_empty_single_line(&title))?
        })
        .unwrap_or_else(|| String::from("answer"))
}

fn valid_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let clean = !trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\u{007f}');
    let auth = rest.get(..rest.find(['/', '?', '#']).unwrap_or(rest.len()))?;
    (clean && is_valid_authority(auth)).then(|| trimmed.to_owned())
}

fn is_valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('\\') {
        return false;
    }
    let hp = match authority.rsplit_once('@') {
        Some((u, hp)) if !u.is_empty() => hp,
        Some(_) => return false,
        None => authority,
    };
    let port_ok =
        |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0);
    if let Some(rest) = hp.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(a, t)| {
            a.parse::<Ipv6Addr>().is_ok()
                && (t.is_empty() || t.strip_prefix(':').is_some_and(port_ok))
        });
    }
    match hp.split_once(':') {
        Some((host, port)) => is_valid_host(host) && port_ok(port),
        None => is_valid_host(hp),
    }
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let Some(last) = host.rsplit('.').next() else {
        return false;
    };
    let numeric_last = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .or_else(|| last.strip_prefix("0X"))
            .is_some_and(|h| h.is_empty() || h.bytes().all(|b| b.is_ascii_hexdigit()));
    !numeric_last
        && host.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn non_empty_single_line(raw: &str) -> Option<String> {
    let clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    (!clean.is_empty()).then_some(clean)
}

#[cfg(test)]
mod tests {
    use super::valid_http_url;

    #[test]
    fn valid_http_url_validates_hosts() {
        for url in "https://chat.example/t/alpha|http://localhost:3000/t/1|http://127.0.0.1:8080/a?b=1#c|https://[::1]:8443/chat|https://chat.example".split('|') {
            assert_eq!(valid_http_url(url).as_deref(), Some(url), "{url}");
        }
        for url in "|https://|https:///|http:///|https://?x=1|https://#f|https://:8080/p|https://ex.com:/p|https://ex.com:0/p|https://ex.com:99999/p|https://ex.com:abc/p|https://..ex/p|https://-bad.ex/p|https://@ex.com/p|https://[bad]/p|https://256.256.256.256/a|https://192.168.1.999/a|https://1.2.3.4.5/a|https://1.2.3/a|https://01.2.3.4/a|https://999999/a|https://foo.123/a|https://foo.0x10/a|https://chat.example/a b|ftp://chat.example/f|javascript:alert(1)".split('|') {
            assert_eq!(valid_http_url(url), None, "should reject {url:?}");
        }
    }
}
