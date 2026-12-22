use super::{
    BTreeMap, BTreeSet, CaseId, Engine, Entry, ExactJson, Fact, ManualClock, MessageOrigin,
    SeatDelivery, SeatId, SeatMessage, SqliteTrailStore, UnreadLine,
};

fn stalled_seat(entry: &Entry) -> Option<&str> {
    let Fact::MessageRecorded {
        origin: MessageOrigin::System,
        message_kind,
        payload,
        ..
    } = entry.fact()
    else {
        return None;
    };
    match payload.get("seat") {
        Some(ExactJson::String(seat)) if message_kind.as_str() == "stuck-notice" => Some(seat),
        _ => None,
    }
}

fn is_passive_stuck_notice(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    msg: &SeatMessage,
    seat: &str,
) -> bool {
    if msg.message_kind.as_str() != "stuck-notice" {
        return false;
    }
    let Ok(entries) = engine.store().read_case(&msg.case_id) else {
        return false;
    };
    let Some((index, row)) = entries
        .iter()
        .enumerate()
        .find(|(_, row)| row.id == msg.message.as_str())
    else {
        return false;
    };
    let Ok(notice) = row.clone().check() else {
        return false;
    };
    let Some(other) = stalled_seat(&notice) else {
        return false;
    };
    if other == seat {
        return true;
    }
    let Ok(other) = SeatId::new(other) else {
        return false;
    };
    if !engine
        .seats()
        .get(&other)
        .is_some_and(|s| s.as_active().is_some())
        || !engine.seat_matches_binding(&other)
    {
        return false;
    }
    engine.seat_messages(&other).iter().any(|prior| {
        prior.case_id == msg.case_id
            && prior.message_kind.as_str() == "stuck-notice"
            && prior.is_actionable_unread()
            && entries.iter().take(index).any(|row| {
                row.id == prior.message.as_str()
                    && row
                        .clone()
                        .check()
                        .is_ok_and(|entry| stalled_seat(&entry) == Some(seat))
            })
    })
}

pub(super) fn collect_unread_work(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
    messages: &[SeatMessage],
    holds: &BTreeMap<String, String>,
    (cases, active_cases): (&mut BTreeSet<CaseId>, &mut BTreeSet<CaseId>),
) -> (Vec<ExactJson>, Vec<UnreadLine>) {
    let mut unread_items = Vec::new();
    let mut unread_lines = Vec::new();
    for msg in messages {
        if holds.contains_key(msg.case_id.as_str()) || !msg.is_actionable_unread() {
            continue;
        }
        if let SeatDelivery::Delivered { rendered, .. } = &msg.delivery {
            unread_lines.push(format_unread_line(msg, rendered));
            if !is_passive_stuck_notice(engine, msg, seat) {
                cases.insert(msg.case_id.clone());
                active_cases.insert(msg.case_id.clone());
                unread_items.push(unread_exact_json(msg, rendered));
            }
        }
    }
    (unread_items, unread_lines)
}

fn unread_exact_json(msg: &SeatMessage, rendered: &str) -> ExactJson {
    let text = |value: &str| ExactJson::String(value.to_owned());
    let mut map = BTreeMap::new();
    map.insert(String::from("case"), text(msg.case_id.as_str()));
    map.insert(String::from("kind"), text(msg.message_kind.as_str()));
    map.insert(String::from("message"), text(msg.message.as_str()));
    map.insert(String::from("text"), ExactJson::String(rendered.to_owned()));
    ExactJson::Object(map)
}

fn format_unread_line(msg: &SeatMessage, rendered: &str) -> UnreadLine {
    let text = if msg.message_kind.as_str() == "stuck-notice" {
        format!(
            "- unread {} {} on case {}: {}",
            msg.message_kind, msg.message, msg.case_id, rendered
        )
    } else {
        format!(
            "- unread {} {} on case {}",
            msg.message_kind, msg.message, msg.case_id
        )
    };
    UnreadLine {
        case_id: Some(msg.case_id.clone()),
        message: msg.message.clone(),
        kind: msg.message_kind.as_str().to_owned(),
        text,
    }
}
