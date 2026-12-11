use super::seat_identity::is_manual_holder;
use super::status_view::seat_covers_case;
use core::net::Ipv6Addr;
use std::collections::BTreeSet;
use telar_core::case::{CaseSnapshot, Engine, SeatDelivery, SeatMessage};
use telar_core::protocol::{CaseId, DataMap, DisplaySpec, ExactJson, NonEmptyString, RoleName};
use telar_core::seat::SeatHolder;
use telar_core::world::ManualClock;
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{StatusCaseKind, case_title_with_spec};

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;
type YourTurnDisplay = (String, Option<String>, Option<String>);

pub(super) fn your_turn_case_kind(
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> StatusCaseKind {
    let (question, link, link_label) = resolve_your_turn_display(engine, cid, roles);
    StatusCaseKind::YourTurn {
        roles: roles.iter().map(|r| r.as_str().to_owned()).collect(),
        question,
        link,
        link_label,
    }
}

fn resolve_your_turn_display(
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> YourTurnDisplay {
    let Some(snap) = engine.snapshot(cid) else {
        return (String::from("awaiting answer"), None, None);
    };
    let display = engine
        .spec_for_case(cid)
        .and_then(|s| s.protocols().get(snap.protocol()))
        .and_then(|p| p.display.as_ref());
    let question = resolve_your_turn_question(engine, cid, snap, display, roles);
    let link = resolve_your_turn_link(engine, cid, snap, display, roles);
    let link_label = link
        .as_ref()
        .map(|_| resolve_your_turn_link_label(engine, snap));
    (question, link, link_label)
}

fn resolve_your_turn_question(
    engine: &TrailEngine,
    cid: &CaseId,
    snap: &CaseSnapshot,
    display: Option<&DisplaySpec>,
    roles: &BTreeSet<RoleName>,
) -> String {
    if let Some(prompt) = display.and_then(|d| d.prompt.as_ref())
        && let Ok(rendered) = prompt.render(snap.data())
    {
        let clean = collapse_single_line(&rendered);
        if !clean.is_empty() {
            return clean;
        }
    }
    if let Some(msg_line) = first_unread_manual_message_line(engine, cid, roles) {
        return msg_line;
    }
    let (title, src) = case_title_with_spec(engine.spec_for_case(cid), snap);
    if src == "declared" {
        let clean = collapse_single_line(&title);
        if !clean.is_empty() {
            return clean;
        }
    }
    snap.protocol().as_str().to_owned()
}

fn first_unread_manual_message_line(
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> Option<String> {
    engine
        .seats()
        .iter()
        .filter(|(_, rec)| {
            rec.as_active().is_some()
                && is_manual_holder(rec.holder())
                && roles.contains(rec.role())
        })
        .find_map(|(sid, _)| unread_message_line(&engine.seat_messages(sid), cid))
}

fn unread_message_line(messages: &[SeatMessage], cid: &CaseId) -> Option<String> {
    messages
        .iter()
        .filter(|m| &m.case_id == cid && m.is_actionable_unread())
        .find_map(|m| match &m.delivery {
            SeatDelivery::Delivered {
                rendered,
                read: false,
            } => first_non_empty_line(rendered),
            SeatDelivery::Delivered { read: true, .. } | SeatDelivery::Withheld => None,
        })
}

fn resolve_your_turn_link(
    engine: &TrailEngine,
    cid: &CaseId,
    snap: &CaseSnapshot,
    display: Option<&DisplaySpec>,
    roles: &BTreeSet<RoleName>,
) -> Option<String> {
    if let Some(link) = display.and_then(|d| d.link.as_ref())
        && let Ok(rendered) = link.render(snap.data())
        && let Some(url) = valid_http_url(&rendered)
    {
        return Some(url);
    }
    manual_holder_url_for_case(engine, cid, roles).or_else(|| data_url_ref(snap.data()))
}

fn manual_holder_url_for_case(
    engine: &TrailEngine,
    cid: &CaseId,
    roles: &BTreeSet<RoleName>,
) -> Option<String> {
    engine
        .seats()
        .iter()
        .filter(|(sid, rec)| {
            rec.as_active().is_some()
                && is_manual_holder(rec.holder())
                && roles.contains(rec.role())
                && seat_covers_case(engine, sid, cid)
        })
        .find_map(|(_, rec)| holder_url(rec.holder()))
}

fn holder_url(holder: &SeatHolder) -> Option<String> {
    let key = NonEmptyString::new("url").ok()?;
    holder
        .get(&key)
        .and_then(|val| valid_http_url(val.as_str()))
}

fn data_url_ref(data: &DataMap) -> Option<String> {
    if let Some(ExactJson::String(raw)) = data.get("url")
        && let Some(url) = valid_http_url(raw)
    {
        return Some(url);
    }
    data.values().find_map(extract_url_from_ref)
}

fn extract_url_from_ref(value: &ExactJson) -> Option<String> {
    let ExactJson::Object(map) = value else {
        return None;
    };
    if let Some(ExactJson::String(raw)) = map.get("url")
        && let Some(url) = valid_http_url(raw)
    {
        return Some(url);
    }
    let is_url_kind = matches!(map.get("kind"), Some(ExactJson::String(k)) if k == "url");
    if is_url_kind && let Some(ExactJson::String(raw)) = map.get("id") {
        return valid_http_url(raw);
    }
    None
}

fn resolve_your_turn_link_label(engine: &TrailEngine, snap: &CaseSnapshot) -> String {
    if let Some(parent_id) = snap.parent()
        && let Some(parent_snap) = engine.snapshot(parent_id)
    {
        let (title, src) = case_title_with_spec(engine.spec_for_case(parent_id), parent_snap);
        if src == "declared" {
            let clean = collapse_single_line(&title);
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    String::from("answer")
}

fn valid_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\u{007f}')
    {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..authority_end)?;
    is_valid_authority(authority).then(|| trimmed.to_owned())
}

fn is_valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('\\') {
        return false;
    }
    let hostport = match authority.rsplit_once('@') {
        Some((userinfo, hp)) if !userinfo.is_empty() => hp,
        Some(_) => return false,
        None => authority,
    };
    if let Some(rest) = hostport.strip_prefix('[') {
        return is_valid_ipv6_hostport(rest);
    }
    match hostport.split_once(':') {
        Some((host, port)) => is_valid_host(host) && is_valid_port(port),
        None => is_valid_host(hostport),
    }
}

fn is_valid_ipv6_hostport(after_open: &str) -> bool {
    let Some((addr, rest)) = after_open.split_once(']') else {
        return false;
    };
    if addr.parse::<Ipv6Addr>().is_err() {
        return false;
    }
    if rest.is_empty() {
        true
    } else {
        rest.strip_prefix(':').is_some_and(is_valid_port)
    }
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.split('.').all(is_valid_host_label)
}

fn is_valid_host_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn first_non_empty_line(raw: &str) -> Option<String> {
    raw.lines()
        .map(collapse_single_line)
        .find(|line| !line.is_empty())
}

fn collapse_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::valid_http_url;

    #[test]
    fn valid_http_url_requires_absolute_http_scheme_and_valid_host() {
        for good in [
            "https://chat.example/t/alpha",
            "http://localhost:3000/thread/1",
            "http://127.0.0.1:8080/a?b=1#c",
            "https://[::1]:8443/chat",
            "https://chat.example",
        ] {
            assert_eq!(valid_http_url(good).as_deref(), Some(good), "{good}");
        }
        for bad in [
            "",
            "https://",
            "https:///",
            "http:///",
            "https://?x=1",
            "https://#frag",
            "https://:8080/path",
            "https://example.com:/path",
            "https://example.com:0/path",
            "https://example.com:99999/path",
            "https://example.com:abc/path",
            "https://..example/path",
            "https://-bad.example/path",
            "https://@example.com/path",
            "https://[bad]/path",
            "https://chat.example/a b",
            "ftp://chat.example/file",
            "javascript:alert(1)",
        ] {
            assert_eq!(valid_http_url(bad), None, "should reject {bad:?}");
        }
    }
}
