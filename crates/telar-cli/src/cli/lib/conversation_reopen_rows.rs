use super::super::conversation_source_view::SOURCE_PAGE_BYTES;
use serde_json::json;
pub(super) fn assistant_row(
    cwd: &str,
    sess: &str,
    uuid: Option<&str>,
    msg_id: Option<&str>,
    content: &str,
) -> String {
    let mut msg = json!({
        "role": "assistant",
        "model": "claude-opus-4-5",
        "content": content,
    });
    if let (Some(id), Some(obj)) = (msg_id, msg.as_object_mut()) {
        obj.insert(String::from("id"), json!(id));
    }
    let mut root = json!({
        "type": "assistant",
        "sessionId": sess,
        "cwd": cwd,
        "timestamp": "2026-12-14T10:00:00.000Z",
        "message": msg,
    });
    if let (Some(u), Some(obj)) = (uuid, root.as_object_mut()) {
        obj.insert(String::from("uuid"), json!(u));
    }
    format!("{root}\n")
}

fn padded_cold_alias_row(cwd: &str, slot: usize, body: &str) -> String {
    let head = format!(
        "{{\"type\":\"assistant\",\"sessionId\":\"s1\",\"cwd\":{},\"uuid\":\"u{slot:03}\",\"timestamp\":\"2026-12-14T10:00:00.000Z\",\"padding\":\"",
        serde_json::to_string(cwd).unwrap()
    );
    let tail = format!(
        "\",\"message\":{{\"role\":\"assistant\",\"id\":\"m{slot:03}\",\"model\":\"claude-opus-4-5\",\"content\":{}}}}}\n",
        serde_json::to_string(body).unwrap()
    );
    let pad = SOURCE_PAGE_BYTES
        .checked_sub(head.len().saturating_add(tail.len()))
        .unwrap();
    let complete = format!("{head}{}{tail}", "x".repeat(pad));
    assert_eq!(complete.len(), SOURCE_PAGE_BYTES);
    complete
}

pub(super) fn build_cold_prefix(cwd: &str, count: usize) -> String {
    let mut rows = String::new();
    for n in 0..count {
        let slot = u8::try_from(n).unwrap().reverse_bits();
        rows.push_str(&padded_cold_alias_row(
            cwd,
            usize::from(slot),
            &format!("body-{n:03}"),
        ));
    }
    rows
}

pub(super) fn mid_cold_row(
    cwd: &str,
    uuid: &str,
    msg_id: &str,
    pad_ch: &str,
    text: &str,
) -> String {
    format!(
        "{{\"type\":\"assistant\",\"sessionId\":\"s1\",\"cwd\":{},\"uuid\":\"{uuid}\",\"timestamp\":\"2026-12-14T10:00:00.000Z\",\"padding\":\"{}\",\"message\":{{\"role\":\"assistant\",\"id\":\"{msg_id}\",\"model\":\"claude-opus-4-5\",\"content\":\"{text}\"}}}}\n",
        serde_json::to_string(cwd).unwrap(),
        pad_ch.repeat(9_000)
    )
}
