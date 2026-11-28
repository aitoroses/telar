use serde_json::json;
use telar_core::protocol::{JsonInteger, StoredInstallationSpec};

fn main() {
    let _a: Result<JsonInteger, _> = "1".parse();
    let _b = StoredInstallationSpec::from_value(json!({}));
    let _c: Result<StoredInstallationSpec, _> = serde_json::from_str("{}");
}
