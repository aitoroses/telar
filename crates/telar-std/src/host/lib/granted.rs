use serde_json::Value;
use telar_core::case::Refusal;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceId {
    id: String,
    grantee: String,
}

impl PieceId {
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        let (grantee, _) = id.split_once('/')?;
        Some(Self {
            id: id.to_owned(),
            grantee: grantee.to_owned(),
        })
    }

    fn of_call(point: &str, args: &Value) -> Option<Self> {
        let (seam, _) = point.split_once(':')?;
        Self::parse(args.get(seam)?.as_str()?)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn grantee(&self) -> &str {
        &self.grantee
    }
}

pub trait GrantedBridge {
    fn call_as(&self, piece: Option<PieceId>);
    fn take_refusal(&self) -> Option<Refusal>;
}

pub type NamedBridge<'a> = (&'static str, &'a dyn GrantedBridge);

#[derive(Debug)]
pub struct Granted<T> {
    pub reply: T,
    pub refusals: Vec<(&'static str, Refusal)>,
}

impl<T> Granted<T> {
    #[must_use]
    pub fn refusal_for(&self, code: &str, message: &str) -> Option<(&'static str, &Refusal)> {
        self.refusals
            .iter()
            .find(|(_, r)| r.code() == code && r.message() == message)
            .or_else(|| self.refusals.iter().find(|(_, r)| r.code() == code))
            .map(|(name, refusal)| (*name, refusal))
    }
}

pub fn exchange_granted<T>(
    bridges: &[NamedBridge<'_>],
    point: &str,
    args: Value,
    exchange: impl FnOnce(Value) -> T,
) -> Granted<T> {
    let piece = PieceId::of_call(point, &args);
    for (_, bridge) in bridges {
        bridge.call_as(piece.clone());
    }
    let reply = exchange(args);
    let refusals = bridges
        .iter()
        .filter_map(|(name, bridge)| {
            bridge.call_as(None);
            bridge.take_refusal().map(|refusal| (*name, refusal))
        })
        .collect();
    Granted { reply, refusals }
}

#[cfg(test)]
mod tests {
    use super::{GrantedBridge, NamedBridge, PieceId, exchange_granted};
    use serde_json::json;
    use std::sync::Mutex;
    use telar_core::case::Refusal;

    struct Bridge {
        grantee: Mutex<Option<PieceId>>,
        seen: Mutex<Option<PieceId>>,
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
        fn call_as(&self, piece: Option<PieceId>) {
            if piece.is_some() {
                *self.seen.lock().unwrap() = piece.clone();
            }
            *self.grantee.lock().unwrap() = piece;
        }

        fn take_refusal(&self) -> Option<Refusal> {
            self.refusal.lock().unwrap().take()
        }
    }

    #[test]
    fn every_bridge_runs_as_the_piece_and_is_cleared_after() {
        let (process, network) = (Bridge::refusing("A", "a"), Bridge::refusing("B", "b"));
        let args = json!({ "observer": "acme/observe/flag/1" });
        let bridges: [NamedBridge<'_>; 2] = [("process", &process), ("network", &network)];
        let granted = exchange_granted(&bridges, "observer:observe", args, |_| {
            process.grantee.lock().unwrap().clone()
        });
        let piece = granted.reply.unwrap();
        assert_eq!(
            (piece.as_str(), piece.grantee()),
            ("acme/observe/flag/1", "acme")
        );
        for bridge in [&process, &network] {
            assert_eq!(bridge.seen.lock().unwrap().as_ref(), Some(&piece));
            assert_eq!(*bridge.grantee.lock().unwrap(), None);
            assert!(bridge.take_refusal().is_none());
        }
    }

    #[test]
    fn an_error_takes_the_refusal_by_code_then_message_in_bridge_order() {
        let process = Bridge::refusing("GRANT_REFUSED", "process says no");
        let network = Bridge::refusing("GRANT_REFUSED", "network says no");
        let read = Bridge::refusing("READ_REFUSED", "read says no");
        let bridges: [NamedBridge<'_>; 3] = [
            ("process", &process),
            ("network", &network),
            ("read", &read),
        ];
        let granted = exchange_granted(&bridges, "source:poll", json!({}), |_| ());
        let (name, by_message) = granted
            .refusal_for("GRANT_REFUSED", "network says no")
            .unwrap();
        assert_eq!((name, by_message.message()), ("network", "network says no"));
        let (name, by_code) = granted
            .refusal_for("GRANT_REFUSED", "rewritten by the piece")
            .unwrap();
        assert_eq!((name, by_code.message()), ("process", "process says no"));
        assert!(granted.refusal_for("OBSERVER_ERROR", "unrelated").is_none());
    }
}
