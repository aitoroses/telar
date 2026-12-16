#[cfg(test)]
pub(super) use imp::*;
#[cfg(test)]
mod imp {
    use serde_json::json;
    use std::{fs::OpenOptions, io::Write, path::Path};
    pub(in super::super) fn hidden_row(session: &str, cwd: &str, idx: usize) -> String {
        json!({
            "type": "assistant",
            "uuid": format!("h-{idx}"),
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": {
                "id": format!("mh-{idx}"),
                "role": "assistant",
                "model": "claude-opus-4-5",
                "content": [{ "type": "thinking", "thinking": format!("secret-{idx}") }]
            }
        })
        .to_string()
    }

    pub(in super::super) fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }
}
