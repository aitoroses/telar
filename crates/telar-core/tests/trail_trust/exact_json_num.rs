use std::collections::BTreeMap;
use telar_core::protocol::{ExactJson, JsonNumber, Namespace};
use telar_core::trail::ExtensionOutput;

fn main() {
    let _a: ExactJson = ExactJson::Number(JsonNumber::from_u64(9_007_199_254_740_993));
    let _b = JsonNumber {
        raw: String::from("9007199254740993"),
    };
    let _c = ExtensionOutput {
        namespace: Namespace::new("guild").unwrap(),
        entries: BTreeMap::new(),
        exact_entries: BTreeMap::new(),
    };
}
