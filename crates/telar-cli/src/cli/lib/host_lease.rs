use super::config::{ProfileConfig, parse_seating};
use super::configuration::{HostAdmitted, admit_config_for_host, installation_call_with};
use super::draft::{OpenedTrail, TrailMode, engine_err, open_home_trail};
use super::home::{CliEnv, InstallationHome};
use super::installation::verify_locked_imports;
use super::js_transport::HostBridges;
use super::refusal::render_refusal;
use super::turn_completion::completion_conflict;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::case::{CasePhase, CaseSnapshot, DebtSubject};
use telar_core::protocol::{CaseId, DataMap, ExactJson, ProtocolName, RoleName, data_map_to_value};
use telar_core::trail::{Fact, TrailStore};
use telar_powers::process::CallDeadline;
use telar_std::host::{ActiveLease, SeatRunnerState};

pub(super) struct Request<'a> {
    pub home: &'a InstallationHome,
    pub machine: &'a str,
    pub seat: &'a str,
    pub now: i64,
    pub profiles: Vec<(usize, &'a ProfileConfig)>,
}

pub(super) enum Admission {
    Granted(usize),
    Wait {
        reason: String,
        retry_at: Option<i64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decision {
    #[serde(default)]
    accounts: Vec<AccountDecision>,
    preferred: Option<String>,
    reason: Option<String>,
    retry_at: Option<i64>,
    heartbeat_ms: i64,
    expires_after_ms: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountDecision {
    account: String,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_at: Option<i64>,
}

fn policy(home: &InstallationHome) -> Result<HostAdmitted, String> {
    let dir = home
        .read_config_dir()?
        .ok_or_else(|| format!("CAPACITY_UNAVAILABLE: run telar check in {}", home.name))?;
    let admitted = admit_config_for_host(&dir).map_err(|e| render_refusal(&e))?;
    verify_locked_imports(&dir, &admitted.loaded_imports).map_err(|e| render_refusal(&e))?;
    if admitted.config.get("name").and_then(Value::as_str) != Some(&home.name) {
        return Err(String::from(
            "CAPACITY_UNAVAILABLE: registered installation name changed",
        ));
    }
    Ok(admitted)
}

pub(super) fn check_links(env: &CliEnv, name: &str, config: &Value) -> Result<(), String> {
    let raw = ExactJson::from_value(config).map_err(|e| e.to_string())?;
    for (role, row) in parse_seating(raw.get("seating"))?.roles {
        let Some(machine) = row.machine else { continue };
        let path = format!("seating.roles.{role}.machine");
        if machine == name {
            return Err(format!(
                "{path}: choose another installation to allocate capacity"
            ));
        }
        let home = InstallationHome::resolve(&machine, env)?;
        let shared = policy(&home).map_err(|e| format!("{path}: {e}"))?;
        let accounts = shared
            .config
            .get("installations")
            .and_then(|v| v.get(name))
            .and_then(|v| v.get("accounts"))
            .and_then(Value::as_array);
        if row.profiles.iter().any(|p| {
            !accounts.is_some_and(|list| {
                list.iter()
                    .any(|id| id.as_str() == Some(p.account.as_str()))
            })
        }) {
            return Err(format!(
                "{path}: select only accounts granted to this installation"
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct History {
    observations: BTreeMap<String, Value>,
    active: Vec<Value>,
    returned: Vec<Value>,
    overrides: Vec<Value>,
}

fn history(trail: &OpenedTrail) -> Result<History, String> {
    let mut hist = History::default();
    let mut actions = BTreeMap::new();
    for stored in trail.engine.store().read_all().map_err(|e| e.to_string())? {
        let entry = stored.check().map_err(|e| e.to_string())?;
        let at = entry.at().as_i64();
        if let Fact::CaseOpened { protocol, data, .. } = entry.fact()
            && protocol.as_str() == "observation"
        {
            let account = field(data, "account")?;
            hist.observations.insert(
                account.to_owned(),
                json!({"account":account,"reading":field(data,"reading")?,"at":at}),
            );
        } else if let Fact::AnswerRecorded {
            case_id,
            shape,
            payload,
            ..
        } = entry.fact()
        {
            let data = data_map_to_value(payload);
            match trail
                .engine
                .snapshot(case_id)
                .map(|s| s.protocol().as_str())
            {
                Some("lease") => {
                    actions.insert(case_id.clone(), (at, data));
                }
                Some("capacity") => {
                    let kind = data
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| shape.as_str());
                    let observation = data
                        .pointer("/expires/account")
                        .and_then(Value::as_str)
                        .and_then(|account| hist.observations.get(account));
                    hist.overrides
                        .push(json!({"at":at,"kind":kind,"data":data,"observation":observation}));
                }
                _ => {}
            }
        }
    }
    collect_leases(trail, &mut hist, &actions)?;
    Ok(hist)
}

fn collect_leases(
    trail: &OpenedTrail,
    hist: &mut History,
    actions: &BTreeMap<CaseId, (i64, Value)>,
) -> Result<(), String> {
    for case in trail
        .engine
        .case_snapshots()
        .filter(|s| s.protocol().as_str() == "lease")
    {
        let account = field(case.data(), "account")?;
        if let Some((at, data)) = actions.get(case.id())
            && case.phase() == CasePhase::Closed
            && data.get("kind").and_then(Value::as_str) == Some("return")
        {
            hist.returned
                .push(json!({"account":account,"at":at,"limitedUntil":data.get("limitedUntil")}));
        } else {
            let original = data_map_to_value(case.data());
            let expires = actions
                .get(case.id())
                .and_then(|(_, v)| v.get("expiresAt"))
                .or_else(|| original.get("expiresAt"));
            hist.active
                .push(json!({"account":account,"expiresAt":expires}));
        }
    }
    Ok(())
}

fn field<'a>(data: &'a DataMap, name: &str) -> Result<&'a str, String> {
    data.get(name)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| format!("CAPACITY_INVALID: missing {name}"))
}

fn groups<'a>(req: &'a Request<'_>, state: &SeatRunnerState) -> Vec<Vec<&'a str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut previous = None;
    for (index, profile) in &req.profiles {
        if profile.group.is_none() || profile.group.as_ref() != previous {
            out.push(Vec::new());
        }
        if let Some(group) = out.last_mut() {
            if *index == state.active_profile_index
                && state.profile_sessions.contains_key(&profile.key())
            {
                group.insert(0, &profile.account);
            } else {
                group.push(&profile.account);
            }
        }
        previous = profile.group.as_ref();
    }
    out
}

fn decide(
    shared: &HostAdmitted,
    req: &Request<'_>,
    turn: &str,
    state: &SeatRunnerState,
    hist: History,
) -> Result<Decision, String> {
    let args = json!({
        "config": shared.config,
        "installation": req.home.name,
        "seat": req.seat,
        "turn": turn,
        "groups": groups(req, state),
        "nowMs": req.now,
        "observations": hist.observations.into_values().collect::<Vec<_>>(),
        "active": hist.active,
        "returned": hist.returned,
        "overrides": hist.overrides
    });
    let mut transport = shared
        .js_pool
        .acquire_powers(HostBridges::default(), CallDeadline::default_call())
        .map_err(|e| e.to_string())?;
    let result = installation_call_with(&mut transport, "hook:machine.allocate", args);
    shared.js_pool.release(transport);
    let decision: Decision =
        serde_json::from_value(result?).map_err(|e| format!("CAPACITY_INVALID: {e}"))?;
    if decision.heartbeat_ms <= 0 || decision.expires_after_ms <= decision.heartbeat_ms {
        return Err(String::from("CAPACITY_INVALID: invalid lease timing"));
    }
    Ok(decision)
}

fn payload(value: &Value) -> Result<DataMap, String> {
    ExactJson::from_value(value)
        .map_err(|e| e.to_string())?
        .as_object()
        .cloned()
        .ok_or_else(|| String::from("CAPACITY_INVALID: expected object"))
}

fn open_grant(
    trail: &mut OpenedTrail,
    req: &Request<'_>,
    turn: &str,
    account: &str,
    decision: &Decision,
) -> Result<CaseId, String> {
    let details: Vec<_> = decision
        .accounts
        .iter()
        .filter(|d| req.profiles.iter().any(|(_, p)| p.account == d.account))
        .collect();
    let data = payload(&json!({
        "installation": req.home.name,
        "seat":req.seat,
        "turn":turn,
        "account":account,
        "expiresAt":req.now.saturating_add(decision.expires_after_ms),
        "explanation": serde_json::to_string(&details).map_err(|e|e.to_string())?,
    }))?;
    let protocol = ProtocolName::new("lease").map_err(|e| e.to_string())?;
    let role = RoleName::new("allocator").map_err(|e| e.to_string())?;
    let case = trail
        .engine
        .open_case(&protocol, data)
        .map_err(|e| engine_err(&e))?
        .case_id;
    let key = trail
        .engine
        .seat_key_for(&role, &case)
        .map_err(|e| engine_err(&e))?;
    let _bound = trail
        .engine
        .bind_seat(role, key)
        .map_err(|e| engine_err(&e))?;
    if !trail
        .engine
        .snapshot(&case)
        .is_some_and(|s| s.state().as_str() == "granted" && s.phase() == CasePhase::Open)
    {
        return Err(String::from("CAPACITY_INVALID: expected granted lease"));
    }
    Ok(case)
}

fn owned(data: &DataMap, home: &InstallationHome, seat: &str, turn: &str) -> bool {
    [
        ("installation", home.name.as_str()),
        ("seat", seat),
        ("turn", turn),
    ]
    .into_iter()
    .all(|(k, v)| data.get(k).and_then(ExactJson::as_str) == Some(v))
}

pub(super) fn acquire(req: &Request<'_>, state: &mut SeatRunnerState) -> Result<Admission, String> {
    if req.home.name == req.machine || state.lease.is_some() {
        return Err(String::from(
            "CAPACITY_INVALID: cannot acquire a second lease",
        ));
    }
    let home = req.home.sibling(req.machine)?;
    let shared = policy(&home)?;
    let mut trail = open_home_trail(&home, TrailMode::ReadWrite)?;
    let attempt = state
        .lease_attempt
        .checked_add(1)
        .ok_or_else(|| String::from("CAPACITY_INVALID: attempt exhausted"))?;
    let turn = format!("turn:{}:{attempt}", state.completed_turns);
    if trail
        .engine
        .case_snapshots()
        .any(|s| s.protocol().as_str() == "lease" && owned(s.data(), req.home, req.seat, &turn))
    {
        return Err(String::from("CAPACITY_DUPLICATE: turn already claimed"));
    }
    let decision = decide(&shared, req, &turn, state, history(&trail)?)?;
    let Some(account) = &decision.preferred else {
        trail.rollback();
        return Ok(Admission::Wait {
            reason: decision
                .reason
                .unwrap_or_else(|| String::from("waiting for capacity")),
            retry_at: decision.retry_at,
        });
    };
    finish_grant(
        req,
        state,
        &mut trail,
        (&turn, attempt),
        (account, &decision),
    )
}

fn finish_grant(
    req: &Request<'_>,
    state: &mut SeatRunnerState,
    trail: &mut OpenedTrail,
    (turn, attempt): (&str, usize),
    (account, decision): (&str, &Decision),
) -> Result<Admission, String> {
    let (idx, _) = req
        .profiles
        .iter()
        .find(|(_, p)| p.account == account)
        .ok_or_else(|| {
            String::from("CAPACITY_INVALID: selected account is outside the profile list")
        })?;
    let case = open_grant(trail, req, turn, account, decision)?;
    state.lease_attempt = attempt;
    state.lease = Some(ActiveLease {
        machine: req.machine.to_owned(),
        case: case.to_string(),
        turn: turn.to_owned(),
        renew_at: req.now.saturating_add(decision.heartbeat_ms),
        heartbeat_ms: decision.heartbeat_ms,
        expires_after_ms: decision.expires_after_ms,
        limited_until: None,
    });
    super::seat_state::write_seat_state(req.home, req.seat, state)?;
    trail.commit()?;
    Ok(Admission::Granted(*idx))
}

pub(super) fn owned_phase(
    home: &InstallationHome,
    seat: &str,
    lease: &ActiveLease,
) -> Result<Option<CasePhase>, String> {
    let trail = open_home_trail(&home.sibling(&lease.machine)?, TrailMode::ReadOnly)?;
    let id = CaseId::new(lease.case.as_str()).map_err(|e| e.to_string())?;
    let case = trail.engine.snapshot(&id);
    let case = case
        .filter(|s| s.protocol().as_str() == "lease" && owned(s.data(), home, seat, &lease.turn));
    Ok(case.map(CaseSnapshot::phase))
}

fn lease_gone(seat: &str, lease: &ActiveLease, renew: Option<i64>) -> String {
    if renew.is_some() {
        return String::from("CAPACITY_INVALID: lease identity changed");
    }
    let gone = format!("its lease {} is missing or owned by another", lease.case);
    completion_conflict(seat, &gone)
}

fn answer(
    home: &InstallationHome,
    seat: &str,
    lease: &ActiveLease,
    renew: Option<i64>,
) -> Result<(), String> {
    let mut trail = open_home_trail(&home.sibling(&lease.machine)?, TrailMode::ReadWrite)?;
    let id = CaseId::new(lease.case.as_str()).map_err(|e| e.to_string())?;
    let case = trail
        .engine
        .snapshot(&id)
        .filter(|s| s.protocol().as_str() == "lease" && owned(s.data(), home, seat, &lease.turn));
    let Some(case) = case else {
        trail.rollback();
        return Err(lease_gone(seat, lease, renew));
    };
    if renew.is_none() && case.phase() == CasePhase::Closed {
        trail.rollback();
        return Ok(());
    }
    let actor = trail
        .engine
        .case_seat_answerable(&id)
        .into_iter()
        .find(|(_, d)| d.role().as_str() == "allocator")
        .ok_or_else(|| String::from("CAPACITY_INVALID: lease is not answerable"))?
        .0;
    let data = renew.map_or_else(
        || {
            lease.limited_until.map_or_else(
                || json!({"kind":"return"}),
                |until| json!({"kind":"return","limitedUntil":until}),
            )
        },
        |expires| json!({"kind":"renew","expiresAt":expires}),
    );
    let admitted = trail
        .engine
        .admit_answer(&id, &actor, DebtSubject::State, &payload(&data)?)
        .map_err(|e| engine_err(&e))?;
    let _entries = trail
        .engine
        .submit_answer(&actor, admitted)
        .map_err(|e| engine_err(&e))?;
    let expected = renew.map_or(CasePhase::Closed, |_| CasePhase::Open);
    if !trail
        .engine
        .snapshot(&id)
        .is_some_and(|s| s.phase() == expected)
    {
        return Err(String::from("CAPACITY_INVALID: lease did not advance"));
    }
    trail.commit()
}

pub(super) fn heartbeat(
    home: &InstallationHome,
    seat: &str,
    lease: &mut ActiveLease,
    now: i64,
) -> Result<(), String> {
    if now >= lease.renew_at {
        answer(
            home,
            seat,
            lease,
            Some(now.saturating_add(lease.expires_after_ms)),
        )?;
        lease.renew_at = now.saturating_add(lease.heartbeat_ms);
    }
    Ok(())
}

pub(super) fn release(
    home: &InstallationHome,
    seat: &str,
    state: &mut SeatRunnerState,
) -> Result<(), String> {
    if let Some(lease) = state.lease.as_ref()
        && state.active_pgid.is_none()
        && !state.launch_unresolved
    {
        answer(home, seat, lease, None)?;
        state.lease = None;
        super::seat_state::write_seat_state(home, seat, state)?;
    }
    Ok(())
}
