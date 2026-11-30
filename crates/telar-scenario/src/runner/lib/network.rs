use super::exec::ScenarioFailure;
use crate::loader::{LoadedScenario, NetworkStub};
use crate::plugin::PluginHost;
use std::cell::RefCell;
use std::collections::BTreeSet;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine};
use telar_core::protocol::CheckObserveDecl;
use telar_core::protocol::{CheckId, DataMap, canonicalize_json, data_map_to_value};
use telar_core::trail::Entry;
use telar_core::world::Clock;
use telar_core::world::{AllowedOrigin, GrantIssuer, ManualClock, PowerKind};
use telar_std::effects::{EffectExecError, HttpExecutor, StdHttpRequest, StdHttpResponse};
use telar_std::host::format_utc_iso;
use telar_std::observe::{
    ObserverAnswer, ObserverContext, is_std_observer, observe_in_installation, run_observer,
};
use telar_store::sqlite::SqliteTrailStore;

pub(super) type ObservedFailed = BTreeSet<(CheckId, String)>;

struct StubHttpExecutor<'a> {
    stubs: &'a [NetworkStub],
    issuer: GrantIssuer,
}

impl HttpExecutor for StubHttpExecutor<'_> {
    fn request(&self, req: &StdHttpRequest) -> Result<StdHttpResponse, EffectExecError> {
        let path_prefix = req
            .path
            .split_once('?')
            .map_or(req.path.as_str(), |(p, _)| p)
            .to_owned();
        let origin = AllowedOrigin::new(
            req.scheme,
            req.authority.clone(),
            vec![req.method],
            vec![path_prefix],
        )
        .map_err(|err| EffectExecError::Transport {
            detail: err.to_string(),
        })?;
        let kind = PowerKind::Network {
            allowed_origins: vec![origin],
        };
        if let Err(err) = self.issuer.issue(kind) {
            return Err(EffectExecError::NotGranted {
                detail: err.to_string(),
            });
        }
        let matched = self.stubs.iter().find(|stub| {
            stub.method == req.method
                && stub.path == req.path
                && stub.scheme.is_none_or(|s| s == req.scheme)
                && stub
                    .authority
                    .as_deref()
                    .is_none_or(|a| a.eq_ignore_ascii_case(&req.authority))
        });
        let Some(stub) = matched else {
            return Err(EffectExecError::Transport {
                detail: format!("world.network: no stub answers {} {}", req.method, req.path),
            });
        };
        Ok(StdHttpResponse {
            status: stub.status,
            body: stub.body.clone(),
        })
    }
}

pub(super) fn drain_world_network(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    if scenario.world.network.is_empty() {
        return Ok(Vec::new());
    }
    let http = StubHttpExecutor {
        stubs: &scenario.world.network,
        issuer: GrantIssuer::from_roster(scenario.spec.roster(), "telar.std"),
    };
    let ctx = ObserverContext {
        http: Some(&http),
        secrets: None,
    };
    let mut emitted = Vec::new();
    for item in engine.awaited_checks() {
        let entries = observe_one(idx, &item, engine, &ctx, observed_failed)?;
        emitted.extend(entries);
    }
    Ok(emitted)
}

fn observe_decl(
    item: &AwaitedCheck,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    runs: fn(&str) -> bool,
) -> Option<CheckObserveDecl> {
    engine
        .cases_spec()
        .checks()
        .get(item.check())
        .and_then(|decl| decl.observe.clone())
        .filter(|observe| runs(observe.observer.as_str()))
}

fn observe_one(
    idx: usize,
    item: &AwaitedCheck,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    ctx: &ObserverContext<'_>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let Some(observe) = observe_decl(item, engine, is_std_observer) else {
        return Ok(Vec::new());
    };
    let path = format!("world.network.{}", item.check());
    let key = (item.check().clone(), canonical_args_key(item.args()));
    if observed_failed.contains(&key) {
        return Ok(Vec::new());
    }
    let answer = run_observer(&observe, item.args(), ctx)
        .map_err(|err| ScenarioFailure::new(idx, path.clone(), format!("{}: {err}", err.code())))?;
    record_answer((idx, &path), item, &answer, engine, observed_failed)
}

pub(super) fn drain_world_observers(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &RefCell<PluginHost>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    if scenario.world.process.is_none() {
        return Ok(Vec::new());
    }
    plugins
        .borrow()
        .set_world_now(format_utc_iso(engine.clock_mut().now_utc_ms().as_i64()));
    let mut emitted = Vec::new();
    for item in engine.awaited_checks() {
        let Some(observe) = observe_decl(&item, engine, |id| !is_std_observer(id)) else {
            continue;
        };
        let key = (item.check().clone(), canonical_args_key(item.args()));
        if observed_failed.contains(&key) {
            continue;
        }
        let path = format!("world.process.{}", item.check());
        let answer = observe_in_installation(
            &observe,
            item.check().as_str(),
            item.args(),
            |point, args| plugins.borrow_mut().exchange_world(point, args),
        )
        .map_err(|f| {
            ScenarioFailure::new(idx, path.clone(), format!("{}: {}", f.code, f.message))
        })?;
        emitted.extend(record_answer(
            (idx, &path),
            &item,
            &answer,
            engine,
            observed_failed,
        )?);
    }
    Ok(emitted)
}

fn record_answer(
    (idx, path): (usize, &str),
    item: &AwaitedCheck,
    answer: &ObserverAnswer,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let Some(ok) = answer.ok else {
        return Ok(Vec::new());
    };
    if !ok {
        observed_failed.insert((item.check().clone(), canonical_args_key(item.args())));
    }
    let outcome = if ok {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed
    };
    engine
        .observe_check_with_evidence(item.check(), item.args(), outcome, answer.evidence.as_ref())
        .map_err(|err| ScenarioFailure::new(idx, path, err.to_string()))
}

fn canonical_args_key(args: &DataMap) -> String {
    let val = data_map_to_value(args);
    canonicalize_json(&val).unwrap_or_else(|_| val.to_string())
}
