use serde_json::json;
use telar_core::case::Refusal;

pub(super) fn cli_refusal(
    code: &'static str,
    message: impl Into<String>,
    fix: impl Into<String>,
) -> Refusal {
    Refusal::new(code, message.into(), fix.into(), None)
}

pub(super) fn render_refusal(refusal: &Refusal) -> String {
    let mut obj = json!({
        "code": refusal.code(),
        "message": refusal.message(),
        "fix": refusal.fix(),
    });
    if let (Some(map), Some(guide)) = (obj.as_object_mut(), refusal.guide()) {
        map.insert(String::from("guide"), json!(guide));
    }
    obj.to_string()
}
