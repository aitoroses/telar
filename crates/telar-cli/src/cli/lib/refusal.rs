use core::fmt::{self, Display, Formatter};
use serde_json::json;

#[derive(Debug)]
pub(super) struct Refusal {
    code: &'static str,
    message: String,
    fix: &'static str,
}

impl Refusal {
    pub(super) fn new(code: &'static str, message: impl Into<String>, fix: &'static str) -> Self {
        Self {
            code,
            message: message.into(),
            fix,
        }
    }
}

impl Display for Refusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            json!({ "code": self.code, "message": self.message, "fix": self.fix })
        )
    }
}
