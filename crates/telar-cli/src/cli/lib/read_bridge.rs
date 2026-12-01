use super::home::InstallationHome;
use super::query::open_readonly_store;
use super::read_model::{Now, Viewed, select_in_view};
use super::refusal::cli_refusal;
use super::show::{case_doc_value, seat_doc_value};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::Mutex;
use telar_core::case::{Refusal, SeatDoc, SeatFilter};
use telar_core::protocol::{CaseId, RoleName, RosterSpec, data_map_to_value};
use telar_core::seat::Principal;
use telar_core::trail::{Fact, TrailStore};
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
    Rules,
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
    rules: Mutex<Option<Value>>,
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
            rules: Mutex::new(None),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) fn set_view(&self, view: Option<View>) {
        if let Ok(mut guard) = self.view.lock() {
            *guard = view;
        }
    }

    pub(super) fn set_rules(&self, rules: Option<Value>) {
        if let Ok(mut guard) = self.rules.lock() {
            *guard = rules;
        }
    }

    pub(super) fn clear_call(&self) {
        self.set_view(None);
        self.set_rules(None);
    }

    fn answer_rules(&self) -> Result<Value, (&'static str, String)> {
        if let Ok(guard) = self.rules.lock()
            && let Some(cached) = guard.as_ref()
        {
            return Ok(cached.clone());
        }
        let loaded = rules_from_store(&self.home)?;
        self.set_rules(Some(loaded.clone()));
        Ok(loaded)
    }

    fn with_view(
        &self,
        f: impl FnOnce(&View) -> Result<Value, (&'static str, String)>,
    ) -> Result<Value, (&'static str, String)> {
        let Ok(guard) = self.view.lock() else {
            return Err(("READ_ERROR", String::from("read view is unavailable")));
        };
        let Some(view) = guard.as_ref() else {
            return Err(("READ_NO_VIEW", String::from("this call has no read view")));
        };
        f(view)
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
        let result = match req {
            ReadRequest::Rules => self.answer_rules(),
            ReadRequest::Case { id } => self.with_view(|view| {
                let scope = view.viewed.snapshot.scope();
                Ok(case_id(&id)
                    .and_then(|id| scope.case(&id))
                    .map_or(Value::Null, |doc| case_doc_value(&doc)))
            }),
            ReadRequest::Lineage { id } => self.with_view(|view| {
                let scope = view.viewed.snapshot.scope();
                let chain = case_id(&id).map_or_default(|id| scope.lineage(&id));
                Ok(Value::Array(chain.iter().map(case_doc_value).collect()))
            }),
            ReadRequest::Seats { role, eligible_for } => self.with_view(|view| {
                let scope = view.viewed.snapshot.scope();
                let filter = SeatFilter {
                    role: role.and_then(|r| RoleName::new(&r).ok()),
                    eligible_for: eligible_for.and_then(|c| case_id(&c)),
                };
                Ok(Value::Array(
                    scope.seats(&filter).iter().map(read_seat_value).collect(),
                ))
            }),
            ReadRequest::Query { sql, params } => {
                self.with_view(|view| query_rows(&self.home, view, &sql, &params))
            }
        };
        match result {
            Ok(value) => json!({ "ok": true, "value": value }).to_string(),
            Err((code, message)) => refusal_reply(code, &message),
        }
    }
}

fn rules_from_store(home: &InstallationHome) -> Result<Value, (&'static str, String)> {
    let store = open_readonly_store(home)?;
    let entries = store
        .read_all()
        .map_err(|err| ("READ_ERROR", err.to_string()))?;
    let Some(last) = entries
        .into_iter()
        .rev()
        .find(|e| e.kind == "rules-adopted")
    else {
        return Ok(json!({}));
    };
    let checked = last
        .check()
        .map_err(|err| ("READ_ERROR", err.to_string()))?;
    let Fact::RulesAdopted { rules: hash, .. } = checked.fact() else {
        return Err(("READ_ERROR", String::from("expected rules-adopted fact")));
    };
    let artifacts = store
        .read_rules_artifacts()
        .map_err(|err| ("READ_ERROR", err.to_string()))?;
    let Some(artifact) = artifacts
        .into_iter()
        .find(|a| a.rules_hash == hash.as_str())
    else {
        return Err(("READ_ERROR", format!("missing rules artifact {hash}")));
    };
    let spec = artifact
        .check()
        .map_err(|err| ("READ_ERROR", err.to_string()))?;
    Ok(data_map_to_value(spec.data()))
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
