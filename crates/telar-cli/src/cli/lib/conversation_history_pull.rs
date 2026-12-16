use super::conversation_history_batch::PoolRef;
use super::conversation_history_compact::{
    CompactHistoryItem, CompactRole, StringInterner, parse_pull_chunk_id,
};
use super::conversation_history_index::{MAX_RECORD_BYTES, json_u64};
use super::conversation_history_stage::{DoneHeaderCheck, PullItemBuilder};
use super::conversation_live_ledger::live_ledger;
use serde_json::Value;

fn preflight_inline_changes(raw_inline: &[Value], max_bytes: usize) -> Result<(), DoneHeaderCheck> {
    let mut bytes = 0_usize;
    for entry in raw_inline {
        let text = entry
            .get("text")
            .and_then(Value::as_str)
            .ok_or(DoneHeaderCheck::Invalid)?;
        bytes = bytes.saturating_add(text.len());
        if bytes > max_bytes {
            return Err(DoneHeaderCheck::CapacityExceeded);
        }
    }
    if !raw_inline.is_empty() && bytes != max_bytes {
        return Err(DoneHeaderCheck::Invalid);
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn parse_inline_changes_bounded(
    raw_inline: &[Value],
    max_bytes: usize,
) -> Result<Vec<CompactHistoryItem>, DoneHeaderCheck> {
    preflight_inline_changes(raw_inline, max_bytes)?;
    let mut interner = StringInterner::default();
    let mut inline_changes = Vec::with_capacity(raw_inline.len());
    for entry in raw_inline {
        inline_changes.push(
            CompactHistoryItem::from_value(entry, &mut interner).ok_or(DoneHeaderCheck::Invalid)?,
        );
    }
    Ok(inline_changes)
}

pub(super) fn parse_inline_changes_moving(
    raw_inline: &mut [Value],
    max_bytes: usize,
) -> Result<Vec<CompactHistoryItem>, DoneHeaderCheck> {
    preflight_inline_changes(raw_inline, max_bytes)?;
    let mut interner = StringInterner::default();
    let mut inline_changes = Vec::with_capacity(raw_inline.len());
    for entry in raw_inline {
        inline_changes.push(
            CompactHistoryItem::take_from_value(entry, &mut interner)
                .ok_or(DoneHeaderCheck::Invalid)?,
        );
    }
    Ok(inline_changes)
}

pub(super) fn apply_pull_chunk(
    items: &mut [Option<PullItemBuilder>],
    raw: Value,
    pools: PoolRef<'_>,
    incoming: (&mut usize, usize),
) -> Option<()> {
    #[cfg(test)]
    let out =
        live_ledger::measure_loop_alloc(|| apply_pull_chunk_inner(items, raw, pools, incoming));
    #[cfg(not(test))]
    let out = apply_pull_chunk_inner(items, raw, pools, incoming);
    out
}

fn apply_pull_chunk_inner(
    items: &mut [Option<PullItemBuilder>],
    raw: Value,
    (str_pool, pinned): PoolRef<'_>,
    (pulled_bytes, reserved_incoming): (&mut usize, usize),
) -> Option<()> {
    let Value::Object(mut obj) = raw else {
        return None;
    };
    let idx = usize::try_from(json_u64(obj.get("index")?)?).ok()?;
    let role = CompactRole::from_name(obj.get("role")?.as_str()?)?;
    let id = parse_pull_chunk_id(&obj, role, str_pool, pinned)?;
    let order = json_u64(obj.get("order")?)?;
    let revision = json_u64(obj.get("revision")?)?;
    let Value::String(text) = obj.remove("text")? else {
        return None;
    };
    let complete = obj.get("complete")?.as_bool()?;
    let slot = items.get_mut(idx)?;
    if let Some(existing) = slot {
        let next = existing.text.len().checked_add(text.len())?;
        if existing.complete
            || existing.id != id
            || existing.order != order
            || existing.revision != revision
            || existing.role != role
            || obj.contains_key("textBytes")
            || next > existing.text_bytes
            || complete != (next == existing.text_bytes)
            || text.is_empty()
        {
            return None;
        }
        existing.text.push_str(&text);
        existing.complete = complete;
        return Some(());
    }
    let text_bytes = match obj.get("textBytes") {
        Some(n) if !complete => usize::try_from(json_u64(n)?).ok()?,
        None if complete => text.len(),
        _ => return None,
    };
    if complete != (text.len() == text_bytes) || (!complete && text.is_empty()) {
        return None;
    }
    let text = reserve_text(text, text_bytes, (pulled_bytes, reserved_incoming))?;
    *slot = Some(PullItemBuilder {
        text_bytes,
        id,
        order,
        revision,
        role,
        text,
        complete,
    });
    Some(())
}

fn reserve_text(
    text: String,
    text_bytes: usize,
    (pulled_bytes, reserved_incoming): (&mut usize, usize),
) -> Option<String> {
    let next = pulled_bytes.checked_add(text_bytes)?;
    if next > reserved_incoming || text_bytes > MAX_RECORD_BYTES || text_bytes < text.len() {
        return None;
    }
    let text = if text.len() == text_bytes {
        text
    } else {
        let mut target = String::with_capacity(text_bytes);
        target.push_str(&text);
        target
    };
    *pulled_bytes = next;
    Some(text)
}
