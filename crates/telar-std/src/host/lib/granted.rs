use serde_json::Value;
use telar_core::case::Refusal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PieceKind {
    Observer,
    Action,
    Runner,
    Source,
    Hook,
    InstallWarn,
    Other,
}

impl PieceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Observer => "observer",
            Self::Action => "action",
            Self::Runner => "runner",
            Self::Source => "source",
            Self::Hook => "hook",
            Self::InstallWarn => "install-warn",
            Self::Other => "piece",
        }
    }

    fn from_seam(seam: &str) -> Self {
        match seam {
            "observer" => Self::Observer,
            "action" => Self::Action,
            "runner" => Self::Runner,
            "source" => Self::Source,
            "hook" => Self::Hook,
            _ => Self::Other,
        }
    }

    fn from_segment(segment: &str) -> Self {
        match segment {
            "observe" | "observer" => Self::Observer,
            "action" => Self::Action,
            "runner" => Self::Runner,
            "source" => Self::Source,
            "hook" => Self::Hook,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceId {
    id: String,
    grantee: String,
    kind: PieceKind,
}

impl PieceId {
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        let (grantee, rest) = id.split_once('/')?;
        let segment = rest.split('/').next().unwrap_or("");
        Some(Self {
            id: id.to_owned(),
            grantee: grantee.to_owned(),
            kind: PieceKind::from_segment(segment),
        })
    }

    #[must_use]
    pub fn install_warn(grantee: &str) -> Self {
        Self {
            id: format!("{grantee}/install/warn/1"),
            grantee: grantee.to_owned(),
            kind: PieceKind::InstallWarn,
        }
    }

    fn of_call(point: &str, args: &Value) -> Option<Self> {
        let (seam, _) = point.split_once(':')?;
        let mut piece = Self::parse(args.get(seam)?.as_str()?)?;
        piece.kind = PieceKind::from_seam(seam);
        Some(piece)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn grantee(&self) -> &str {
        &self.grantee
    }

    #[must_use]
    pub const fn kind(&self) -> PieceKind {
        self.kind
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
    use super::{GrantedBridge, NamedBridge, PieceId, PieceKind, exchange_granted};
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
            (piece.as_str(), piece.grantee(), piece.kind()),
            ("acme/observe/flag/1", "acme", PieceKind::Observer)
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

    #[test]
    fn piece_kind_comes_from_call_seam_and_falls_back_to_segment_in_parse() {
        for (id, expected) in [
            ("acme/observe/flag/1", PieceKind::Observer),
            ("acme/action/deploy/1", PieceKind::Action),
            ("acme/runner/net/1", PieceKind::Runner),
            ("acme/source/inbox/1", PieceKind::Source),
            ("acme/hook/send/1", PieceKind::Hook),
            ("acme/custom/thing/1", PieceKind::Other),
        ] {
            assert_eq!(PieceId::parse(id).unwrap().kind(), expected, "{id}");
        }
        let bridge = Bridge::refusing("X", "x");
        let bridges: [NamedBridge<'_>; 1] = [("network", &bridge)];
        for (point, args, expected) in [
            (
                "observer:observe",
                json!({ "observer": "acme/custom/flag/1" }),
                PieceKind::Observer,
            ),
            (
                "action:run",
                json!({ "action": "acme/action/deploy/1" }),
                PieceKind::Action,
            ),
            (
                "runner:wake",
                json!({ "runner": "acme/runner/net/1" }),
                PieceKind::Runner,
            ),
            (
                "source:poll",
                json!({ "source": "acme/source/inbox/1" }),
                PieceKind::Source,
            ),
            (
                "hook:send",
                json!({ "hook": "acme/hook/send/1" }),
                PieceKind::Hook,
            ),
        ] {
            let got = exchange_granted(&bridges, point, args, |_| {
                bridge.grantee.lock().unwrap().clone()
            })
            .reply
            .unwrap();
            assert_eq!(got.kind(), expected, "{point}");
        }
    }

    #[test]
    fn install_warn_piece_has_dedicated_kind_distinct_from_parse() {
        let piece = PieceId::install_warn("acme");
        assert_eq!(
            (piece.as_str(), piece.grantee(), piece.kind()),
            ("acme/install/warn/1", "acme", PieceKind::InstallWarn)
        );
        assert_eq!(
            PieceId::parse("acme/install/warn/1").unwrap().kind(),
            PieceKind::Other
        );
    }
}
