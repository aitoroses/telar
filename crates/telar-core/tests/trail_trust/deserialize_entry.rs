use telar_core::trail::Entry;

fn main() {
    let _entry: Result<Entry, _> = serde_json::from_str(r#"{"id":"unchecked"}"#);
}
