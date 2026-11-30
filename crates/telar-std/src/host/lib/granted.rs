use super::process::piece_namespace;
use serde_json::Value;
use telar_core::case::Refusal;

pub trait GrantedBridge {
    fn call_as(&self, grantee: Option<String>);
    fn take_refusal(&self) -> Option<Refusal>;
}

#[derive(Debug)]
pub struct Granted<T> {
    pub reply: T,
    pub refusals: Vec<Refusal>,
}

impl<T> Granted<T> {
    #[must_use]
    pub fn refusal_for(&self, code: &str, message: &str) -> Option<&Refusal> {
        self.refusals
            .iter()
            .find(|r| r.code() == code && r.message() == message)
            .or_else(|| self.refusals.iter().find(|r| r.code() == code))
    }
}

pub fn exchange_granted<T>(
    bridges: &[&dyn GrantedBridge],
    point: &str,
    args: Value,
    exchange: impl FnOnce(Value) -> T,
) -> Granted<T> {
    let grantee = piece_namespace(point, &args);
    for bridge in bridges {
        bridge.call_as(grantee.clone());
    }
    let reply = exchange(args);
    let refusals = bridges
        .iter()
        .filter_map(|bridge| {
            bridge.call_as(None);
            bridge.take_refusal()
        })
        .collect();
    Granted { reply, refusals }
}

#[cfg(test)]
mod tests {
    use super::{GrantedBridge, exchange_granted};
    use serde_json::json;
    use std::sync::Mutex;
    use telar_core::case::Refusal;

    struct Bridge {
        grantee: Mutex<Option<String>>,
        seen: Mutex<Option<String>>,
        refusal: Mutex<Option<Refusal>>,
    }

    impl Bridge {
        fn refusing(code: &'static str, message: &str) -> Self {
            let refusal = Refusal::new(code, message.to_owned(), String::new(), None);
            Self {
                grantee: Mutex::new(None),
                seen: Mutex::new(None),
                refusal: Mutex::new(Some(refusal)),
            }
        }
    }

    impl GrantedBridge for Bridge {
        fn call_as(&self, grantee: Option<String>) {
            if grantee.is_some() {
                *self.seen.lock().unwrap() = grantee.clone();
            }
            *self.grantee.lock().unwrap() = grantee;
        }

        fn take_refusal(&self) -> Option<Refusal> {
            self.refusal.lock().unwrap().take()
        }
    }

    #[test]
    fn every_bridge_runs_as_the_piece_and_is_cleared_after() {
        let (process, network) = (Bridge::refusing("A", "a"), Bridge::refusing("B", "b"));
        let args = json!({ "observer": "acme/observe/flag/1" });
        let granted = exchange_granted(&[&process, &network], "observer:observe", args, |_| {
            process.grantee.lock().unwrap().clone()
        });
        assert_eq!(granted.reply.as_deref(), Some("acme"));
        for bridge in [&process, &network] {
            assert_eq!(bridge.seen.lock().unwrap().as_deref(), Some("acme"));
            assert_eq!(*bridge.grantee.lock().unwrap(), None);
            assert!(bridge.take_refusal().is_none());
        }
    }

    #[test]
    fn an_error_takes_the_refusal_by_code_then_message_in_bridge_order() {
        let process = Bridge::refusing("GRANT_REFUSED", "process says no");
        let network = Bridge::refusing("GRANT_REFUSED", "network says no");
        let read = Bridge::refusing("READ_REFUSED", "read says no");
        let granted = exchange_granted(
            &[&process, &network, &read],
            "source:poll",
            json!({}),
            |_| (),
        );
        let by_message = granted
            .refusal_for("GRANT_REFUSED", "network says no")
            .unwrap();
        assert_eq!(by_message.message(), "network says no");
        let by_code = granted
            .refusal_for("GRANT_REFUSED", "rewritten by the piece")
            .unwrap();
        assert_eq!(by_code.message(), "process says no");
        assert!(granted.refusal_for("OBSERVER_ERROR", "unrelated").is_none());
    }
}
