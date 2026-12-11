use super::home::InstallationHome;
use super::query::open_readonly_store;
use super::read_model::{Now, Viewed, select_in_view};
use super::refusal::cli_refusal;
use super::seat_identity::merged_seat_holder;
use super::show::seat_doc_value;
use super::{default_evaluators, default_validators};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Mutex;
use telar_core::case::{CasePhase, OpenDebt, Refusal, SeatDoc, SeatFilter, replay_from_store_with};
use telar_core::protocol::{
    CaseId, RoleName, RosterSpec, data_map_to_value, is_valid_instance_name,
};
use telar_core::seat::Principal;
use telar_core::trail::{Fact, TrailStore};
use telar_js::JsReadBridge;
use telar_scenario::plugin::CallReadView;
use telar_scenario::runner::{case_doc_value, select_on_view_store};
use telar_std::host::{GrantedBridge, PieceId};
use telar_store::sqlite::{SelectError, SqliteTrailStore};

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
    #[serde(rename_all = "camelCase")]
    InstanceCase {
        instance: String,
        case_id: String,
    },
}

pub(super) struct View {
    pub(super) viewed: Viewed,
    pub(super) principal: Principal,
}

enum ReadBacking {
    Home(InstallationHome),
    Scenario,
}

enum ViewSource {
    Home,
    Scenario {
        store: SqliteTrailStore,
        now_ms: i64,
    },
}

struct ActiveView {
    viewed: Viewed,
    principal: Principal,
    source: ViewSource,
}

pub(super) struct GrantedReadBridge {
    roster: RosterSpec,
    backing: ReadBacking,
    grantee: Mutex<Option<String>>,
    view: Mutex<Option<ActiveView>>,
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
        Self::with_backing(roster, ReadBacking::Home(home))
    }

    pub(super) const fn new_scenario(roster: RosterSpec) -> Self {
        Self::with_backing(roster, ReadBacking::Scenario)
    }

    const fn with_backing(roster: RosterSpec, backing: ReadBacking) -> Self {
        Self {
            roster,
            backing,
            grantee: Mutex::new(None),
            view: Mutex::new(None),
            rules: Mutex::new(None),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) fn set_view(&self, view: Option<View>) {
        let active = view.map(|v| ActiveView {
            viewed: v.viewed,
            principal: v.principal,
            source: ViewSource::Home,
        });
        self.set_active_view(active);
    }

    pub(super) fn set_call_view(&self, view: Option<CallReadView>) {
        match view {
            Some(call) => {
                self.set_rules(Some(call.rules));
                self.set_active_view(Some(ActiveView {
                    viewed: Viewed {
                        snapshot: call.snapshot,
                        last_at: Some(call.now_ms),
                    },
                    principal: call.principal,
                    source: ViewSource::Scenario {
                        store: call.store,
                        now_ms: call.now_ms,
                    },
                }));
            }
            None => self.clear_call(),
        }
    }

    fn set_active_view(&self, view: Option<ActiveView>) {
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
        self.set_active_view(None);
        self.set_rules(None);
    }

    fn answer_rules(&self) -> Result<Value, ReadFailure> {
        if let Ok(guard) = self.rules.lock()
            && let Some(cached) = guard.as_ref()
        {
            return Ok(cached.clone());
        }
        match &self.backing {
            ReadBacking::Home(home) => {
                let loaded = rules_from_store(home)?;
                self.set_rules(Some(loaded.clone()));
                Ok(loaded)
            }
            ReadBacking::Scenario => {
                Err(("READ_NO_VIEW", String::from("this call has no read view")))
            }
        }
    }

    fn with_view(
        &self,
        f: impl FnOnce(&ActiveView) -> Result<Value, ReadFailure>,
    ) -> Result<Value, ReadFailure> {
        let Ok(guard) = self.view.lock() else {
            return Err(("READ_ERROR", String::from("read view is unavailable")));
        };
        let Some(view) = guard.as_ref() else {
            return Err(("READ_NO_VIEW", String::from("this call has no read view")));
        };
        f(view)
    }

    fn require_grantee(&self) -> Result<String, String> {
        self.grantee
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| {
                self.record(cli_refusal(
                    "GRANT_REFUSED",
                    "a read outside a runner, source, observer or action call is not granted",
                    "Call powers.read only from a piece's operation.",
                ))
            })
    }

    fn check_read_grant(&self, grantee: &str) -> Result<(), String> {
        if self
            .roster
            .grants_for(grantee)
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

    fn check_instance_grant(&self, grantee: &str, instance: &str) -> Result<(), String> {
        if !is_valid_instance_name(instance) {
            return Err(self.record(cli_refusal(
                "INVALID_INSTANCE",
                format!("invalid instance name {instance:?}"),
                "Pass a canonical installation identifier matching ^[a-z][a-z0-9-]*$.",
            )));
        }
        if self
            .roster
            .grants_for(grantee)
            .is_some_and(|g| g.allows_instance(instance))
        {
            return Ok(());
        }
        Err(self.record(cli_refusal(
            "GRANT_REFUSED",
            format!("grantee {grantee:?} is not granted read access to instance {instance:?}"),
            format!("Add \"*\" or {instance:?} to roster.grants[{grantee:?}].instances."),
        )))
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = refusal_reply(refusal.code(), refusal.message());
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }

    fn query_rows(
        &self,
        view: &ActiveView,
        sql: &str,
        params: &Map<String, Value>,
    ) -> Result<Value, ReadFailure> {
        let rows = match (&self.backing, &view.source) {
            (ReadBacking::Home(home), ViewSource::Home) => {
                let store = open_readonly_store(home)?;
                let held = (&view.principal, &view.viewed);
                select_in_view(&store, (sql, params), Now::Live, held).map_err(map_select_error)?
            }
            (
                ReadBacking::Home(_) | ReadBacking::Scenario,
                ViewSource::Scenario { store, now_ms },
            ) => select_on_view_store(store, sql, params, &view.viewed.snapshot, *now_ms)
                .map_err(map_select_error)?,
            (ReadBacking::Scenario, ViewSource::Home) => {
                return Err(("READ_NO_VIEW", String::from("this call has no read view")));
            }
        };
        Ok(Value::Array(rows.into_iter().map(Value::Object).collect()))
    }

    fn dispatch_local_read(&self, req: ReadRequest) -> Result<Value, ReadFailure> {
        match req {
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
                let home = match (&self.backing, &view.source) {
                    (ReadBacking::Home(home), ViewSource::Home) => Some(home),
                    (ReadBacking::Home(_), ViewSource::Scenario { .. })
                    | (ReadBacking::Scenario, ViewSource::Home | ViewSource::Scenario { .. }) => {
                        None
                    }
                };
                Ok(Value::Array(
                    scope
                        .seats(&filter)
                        .iter()
                        .map(|seat| read_seat_value(seat, home))
                        .collect(),
                ))
            }),
            ReadRequest::Query { sql, params } => {
                self.with_view(|view| self.query_rows(view, &sql, &params))
            }
            ReadRequest::InstanceCase { .. } => Ok(json!({ "exists": false })),
        }
    }
}

impl JsReadBridge for GrantedReadBridge {
    fn read(&self, request_json: &str) -> String {
        let grantee = match self.require_grantee() {
            Ok(grantee) => grantee,
            Err(reply) => return reply,
        };
        let req = match serde_json::from_str::<ReadRequest>(request_json) {
            Ok(r) => r,
            Err(e) => return refusal_reply("READ_ERROR", &format!("invalid read request: {e}")),
        };
        if let ReadRequest::InstanceCase { instance, case_id } = req {
            if let Err(reply) = self.check_instance_grant(&grantee, &instance) {
                return reply;
            }
            let looked_up = match &self.backing {
                ReadBacking::Home(home) => lookup_instance_case(home, &instance, &case_id),
                ReadBacking::Scenario => Ok(json!({ "exists": false })),
            };
            return match looked_up {
                Ok(value) => json!({ "ok": true, "value": value }).to_string(),
                Err((code, message)) => self.record(cli_refusal(
                    code,
                    message,
                    "Check the target instance registration and trail permissions.",
                )),
            };
        }
        if let Err(reply) = self.check_read_grant(&grantee) {
            return reply;
        }
        match self.dispatch_local_read(req) {
            Ok(value) => json!({ "ok": true, "value": value }).to_string(),
            Err((code, message)) => refusal_reply(code, &message),
        }
    }
}

type ReadFailure = (&'static str, String);

fn map_select_error(err: SelectError) -> ReadFailure {
    match err {
        SelectError::Params(message) => ("INVALID_QUERY", message),
        SelectError::ReadModel(message) => ("QUERY_FAILED", message),
        SelectError::Store(err) => ("QUERY_FAILED", err.to_string()),
    }
}

fn resolve_registered_sibling(
    home: &InstallationHome,
    instance: &str,
) -> Result<Option<InstallationHome>, ReadFailure> {
    let sibling = home.sibling(instance).map_err(|msg| ("HOME_ERROR", msg))?;
    let meta = match sibling.read_host_meta() {
        Ok(Some(meta)) => meta,
        Ok(None) => return Ok(None),
        Err(msg) => return Err(("INVALID_REGISTRATION", msg)),
    };
    if meta.name.as_deref() != Some(instance) {
        return Err((
            "INVALID_REGISTRATION",
            format!(
                "host.json for {instance:?} names {:?} instead of {instance:?}",
                meta.name
            ),
        ));
    }
    match sibling.probe_trail() {
        Ok(true) => Ok(Some(sibling)),
        Ok(false) => Ok(None),
        Err(msg) => Err(("TRAIL_ERROR", msg)),
    }
}

fn lookup_instance_case(
    home: &InstallationHome,
    instance: &str,
    raw_case_id: &str,
) -> Result<Value, ReadFailure> {
    let Some(sibling) = resolve_registered_sibling(home, instance)? else {
        return Ok(json!({ "exists": false }));
    };
    let Some(cid) = case_id(raw_case_id) else {
        return Ok(json!({ "exists": false }));
    };
    let store = match open_readonly_store(&sibling) {
        Ok(store) => store,
        Err(("NO_TRAIL", _)) => return Ok(json!({ "exists": false })),
        Err(err) => return Err(err),
    };
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|err| ("REPLAY_ERROR", err.to_string()))?;
    let Some(snapshot) = world.cases().get(&cid) else {
        return Ok(json!({ "exists": false }));
    };
    let phase = match snapshot.phase() {
        CasePhase::Open | CasePhase::FinalPendingEffects => "open",
        CasePhase::Closed => "closed",
        CasePhase::Cancelled => "cancelled",
    };
    let waiting_on: Vec<String> = world
        .debts(&cid)
        .iter()
        .filter(|debt| OpenDebt::is_waiting(debt))
        .map(|debt| debt.role().as_str().to_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(json!({
        "exists": true,
        "phase": phase,
        "state": snapshot.state().as_str(),
        "waitingOn": waiting_on,
    }))
}

fn rules_from_store(home: &InstallationHome) -> Result<Value, ReadFailure> {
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

fn case_id(raw: &str) -> Option<CaseId> {
    CaseId::new(raw).ok()
}

fn read_seat_value(seat: &SeatDoc, home: Option<&InstallationHome>) -> Value {
    let mut value = seat_doc_value(seat);
    let holder: Map<String, Value> = merged_seat_holder(home, seat.id.as_str(), &seat.holder)
        .into_iter()
        .map(|(k, v)| (k, json!(v)))
        .collect();
    if let Value::Object(obj) = &mut value {
        obj.insert(String::from("holder"), Value::Object(holder));
    }
    value
}

fn refusal_reply(code: &str, message: &str) -> String {
    json!({ "ok": false, "code": code, "message": message }).to_string()
}
