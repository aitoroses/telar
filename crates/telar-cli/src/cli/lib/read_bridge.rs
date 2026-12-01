use super::home::InstallationHome;
use super::query::open_readonly_store;
use super::read_model::{Now, Viewed, select_in_view};
use super::refusal::cli_refusal;
use super::show::{case_doc_value, seat_doc_value};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use telar_core::case::{Refusal, SeatDoc, SeatFilter};
use telar_core::protocol::{CaseId, RoleName, RosterSpec};
use telar_core::seat::Principal;
use telar_js::JsReadBridge;
use telar_std::host::{GrantedBridge, PieceId};
use telar_store::sqlite::SelectError;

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
    Query {
        sql: String,
        #[serde(default)]
        params: Map<String, Value>,
    },
}

pub(super) struct View {
    pub(super) viewed: Viewed,
    pub(super) principal: Principal,
}

pub(super) struct GrantedReadBridge {
    roster: RosterSpec,
    home: InstallationHome,
    grantee: Mutex<Option<String>>,
    view: Mutex<Option<View>>,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedBridge for GrantedReadBridge {
    fn call_as(&self, piece: Option<PieceId>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = piece.map(|p| p.grantee().to_owned());
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }
}

impl GrantedReadBridge {
    pub(super) const fn new(roster: RosterSpec, home: InstallationHome) -> Self {
        Self {
            roster,
            home,
            grantee: Mutex::new(None),
            view: Mutex::new(None),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) fn set_view(&self, view: Option<View>) {
        if let Ok(mut guard) = self.view.lock() {
            *guard = view;
        }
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
        let Ok(guard) = self.view.lock() else {
            return refusal_reply("READ_ERROR", "read view is unavailable");
        };
        let Some(view) = guard.as_ref() else {
            return refusal_reply("READ_NO_VIEW", "this call has no read view");
        };
        match answer(&self.home, view, req) {
            Ok(value) => json!({ "ok": true, "value": value }).to_string(),
            Err((code, message)) => refusal_reply(code, &message),
        }
    }
}

fn query_rows(
    home: &InstallationHome,
    view: &View,
    sql: &str,
    params: &Map<String, Value>,
) -> Result<Value, (&'static str, String)> {
    let store = open_readonly_store(home)?;
    let held = (&view.principal, &view.viewed);
    let rows = select_in_view(&store, (sql, params), Now::Live, held).map_err(|err| match err {
        SelectError::Params(message) => ("INVALID_QUERY", message),
        SelectError::ReadModel(message) => ("QUERY_FAILED", message),
        SelectError::Store(err) => ("QUERY_FAILED", err.to_string()),
    })?;
    Ok(Value::Array(rows.into_iter().map(Value::Object).collect()))
}

fn answer(
    home: &InstallationHome,
    view: &View,
    req: ReadRequest,
) -> Result<Value, (&'static str, String)> {
    let scope = view.viewed.snapshot.scope();
    Ok(match req {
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
        ReadRequest::Query { sql, params } => query_rows(home, view, &sql, &params)?,
    })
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
