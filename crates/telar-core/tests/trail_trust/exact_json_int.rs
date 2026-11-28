use serde_json::json;
use telar_core::protocol::{BoundLimit, JsonInteger};
use telar_core::trail::{Seq, StepIndex};

fn main() {
    let _a = JsonInteger(1);
    let _b = JsonInteger::from_f64(1.0);
    let _c = JsonInteger::from_value(&json!(1));
    let _d = BoundLimit(JsonInteger::from_u64(1).unwrap());
    let _e = Seq(JsonInteger::from_u64(1).unwrap());
    let _f = StepIndex(JsonInteger::from_u64(0).unwrap());
}
