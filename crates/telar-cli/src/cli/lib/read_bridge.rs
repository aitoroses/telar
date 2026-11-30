use super::refusal::cli_refusal;
use super::show::{case_doc_value, seat_doc_value};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use telar_core::case::{ReadSnapshot, Refusal, SeatDoc, SeatFilter};
use telar_core::protocol::{CaseId, RoleName, RosterSpec};
use telar_js::JsReadBridge;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum ReadRequest {
    Case {
        id: String,
    },
    Lineage {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Seats {
        #[serde(default)]
        role: Option<String>,
        #[serde(default)]
        eligible_for: Option<String>,
    },
}

pub(super) struct GrantedReadBridge {
    roster: RosterSpec,
    grantee: Mutex<Option<String>>,
    snapshot: Mutex<Option<ReadSnapshot>>,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedReadBridge {
    pub(super) const fn new(roster: RosterSpec) -> Self {
        Self {
            roster,
            grantee: Mutex::new(None),
            snapshot: Mutex::new(None),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) fn call_as(&self, grantee: Option<String>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = grantee;
        }
    }

    pub(super) fn set_view(&self, snapshot: Option<ReadSnapshot>) {
        if let Ok(mut guard) = self.snapshot.lock() {
            *guard = snapshot;
        }
    }

    pub(super) fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }

    fn granted(&self) -> Result<(), String> {
        let Some(grantee) = self.grantee.lock().ok().and_then(|g| g.clone()) else {
            return Err(self.record(cli_refusal(
                "GRANT_REFUSED",
                "a read outside a runner, source or observer call is not granted",
                "Call powers.read only from a piece's operation.",
            )));
        };
        if self
            .roster
            .grants_for(&grantee)
            .is_some_and(|g| g.read.is_some())
        {
            return Ok(());
        }
        Err(self.record(cli_refusal(
            "GRANT_REFUSED",
            format!("grantee {grantee:?} is not granted read"),
            format!("Set roster.grants[{grantee:?}].read to true."),
        )))
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = refusal_reply(refusal.code(), refusal.message());
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }
}

impl JsReadBridge for GrantedReadBridge {
    fn read(&self, request_json: &str) -> String {
        if let Err(reply) = self.granted() {
            return reply;
        }
        let req = match serde_json::from_str::<ReadRequest>(request_json) {
            Ok(r) => r,
            Err(e) => return refusal_reply("READ_ERROR", &format!("invalid read request: {e}")),
        };
        let Ok(guard) = self.snapshot.lock() else {
            return refusal_reply("READ_ERROR", "read view is unavailable");
        };
        let Some(snapshot) = guard.as_ref() else {
            return refusal_reply("READ_NO_VIEW", "this call has no read view");
        };
        json!({ "ok": true, "value": answer(snapshot, req) }).to_string()
    }
}

fn answer(snapshot: &ReadSnapshot, req: ReadRequest) -> Value {
    let scope = snapshot.scope();
    match req {
        ReadRequest::Case { id } => case_id(&id)
            .and_then(|id| scope.case(&id))
            .map_or(Value::Null, |doc| case_doc_value(&doc)),
        ReadRequest::Lineage { id } => {
            let chain = case_id(&id).map_or_default(|id| scope.lineage(&id));
            Value::Array(chain.iter().map(case_doc_value).collect())
        }
        ReadRequest::Seats { role, eligible_for } => {
            let filter = SeatFilter {
                role: role.and_then(|r| RoleName::new(&r).ok()),
                eligible_for: eligible_for.and_then(|c| case_id(&c)),
            };
            Value::Array(scope.seats(&filter).iter().map(read_seat_value).collect())
        }
    }
}

fn case_id(raw: &str) -> Option<CaseId> {
    CaseId::new(raw).ok()
}

fn read_seat_value(seat: &SeatDoc) -> Value {
    let mut value = seat_doc_value(seat);
    let holder: Map<String, Value> = seat
        .holder
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), json!(v.as_str())))
        .collect();
    if let Value::Object(obj) = &mut value {
        obj.insert(String::from("holder"), Value::Object(holder));
    }
    value
}

fn refusal_reply(code: &str, message: &str) -> String {
    json!({ "ok": false, "code": code, "message": message }).to_string()
}
