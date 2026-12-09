use super::case_moves::pinned_rows;
use super::draft::{TrailMode, close_plugins, open_trail_from};
use super::home::{
    CasePins, InstallationHome, RegisteredEntry, RegisteredInstance, UnobservableMap,
};
use super::host::mint_clock_power;
use super::installation::locked_hashes;
use super::plugins::InstallationSource;
use super::read_model::{Now, select_with_read_model};
use super::seat_identity::is_manual_holder;
use super::show::{stuck_cases, unseated};
use super::status_all::{HostState, host_state, invalid_state, probe_error};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use telar_core::case::{CaseSnapshot, Engine, OpenDebt};
use telar_core::protocol::CaseId;
use telar_core::seat::Principal;
use telar_core::world::{Clock, ManualClock};
use telar_std::host::{StuckReason, TurnRecord, holder_rotations};
use telar_store::sqlite::{SelectError, SqliteTrailStore};
use telar_view::render::{aligned_rows, format_age};

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;
type Row = Vec<String>;

const ENTERED_SQL: &str = "SELECT o.case_id AS \"case\", \
     CAST((SELECT x.at_ms FROM facts x \
      WHERE x.case_id = o.case_id AND x.kind IN ('case-opened', 'step-taken') \
      ORDER BY x.seq DESC LIMIT 1) AS TEXT) AS enteredAt \
     FROM facts o WHERE o.kind = 'case-opened'";

pub(super) struct InstanceText {
    instance: String,
    host: HostState,
    imports: Vec<String>,
    body: Option<Body>,
}

#[derive(Default)]
struct Body {
    stuck: Vec<Row>,
    stuck_cases: Vec<Row>,
    pinned: Vec<Row>,
    waiting: Vec<Row>,
    standing: usize,
    working: Vec<Row>,
    rotated: Vec<Row>,
}

struct Cases {
    snapshots: BTreeMap<CaseId, CaseSnapshot>,
    entered: BTreeMap<String, i64>,
    now_ms: i64,
}

pub(super) fn render_registered(entries: &[RegisteredEntry], err: &mut impl Write) -> String {
    let now_ms = now_ms();
    let items: Vec<InstanceText> = entries
        .iter()
        .map(|entry| match entry {
            RegisteredEntry::Valid(reg) => instance_text(reg, now_ms, err),
            RegisteredEntry::Invalid { home, error } => InstanceText {
                instance: home.name.clone(),
                host: invalid_state(home, error),
                imports: Vec::new(),
                body: None,
            },
        })
        .collect();
    render_status_text(&items)
}

pub(super) fn render_instance(reg: &RegisteredInstance, err: &mut impl Write) -> String {
    render_status_text(&[instance_text(reg, now_ms(), err)])
}

fn now_ms() -> i64 {
    mint_clock_power().map_or(0, |clock| clock.now_utc_ms().as_i64())
}

fn instance_text(reg: &RegisteredInstance, now_ms: i64, err: &mut impl Write) -> InstanceText {
    let imports = locked_hashes(&reg.config_dir)
        .into_keys()
        .map(|source| source.strip_prefix("github:").unwrap_or(&source).to_owned())
        .collect();
    let body = read_body(reg, now_ms, err);
    let trail_error = body
        .as_ref()
        .err()
        .map(|message| probe_error("TRAIL_ERROR", message.clone()));
    InstanceText {
        instance: reg.home.name.clone(),
        host: host_state(reg, trail_error),
        imports,
        body: body.ok(),
    }
}

fn read_body(reg: &RegisteredInstance, now_ms: i64, err: &mut impl Write) -> Result<Body, String> {
    if !reg.home.probe_trail()? {
        return Ok(Body::default());
    }
    let opened = open_trail_from(
        &reg.home.trail_path_str()?,
        TrailMode::Inspect,
        InstallationSource::None,
    )?;
    let unobservable = reg.home.read_unobservable(err);
    let pins = reg.home.read_case_pins(err);
    let body = body(&opened.engine, (&reg.home, &unobservable, &pins), now_ms);
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    body
}

fn body(
    engine: &TrailEngine,
    (home, unobservable, pins): (&InstallationHome, &UnobservableMap, &CasePins),
    now_ms: i64,
) -> Result<Body, String> {
    let cases = Cases {
        snapshots: engine.snapshots(),
        entered: entered_at(engine.store())?,
        now_ms,
    };
    let active: BTreeMap<String, String> = engine
        .seats()
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some())
        .map(|(id, rec)| (id.as_str().to_owned(), rec.role().as_str().to_owned()))
        .collect();
    let ids: BTreeSet<String> = active.keys().cloned().collect();
    let stuck_records = home.read_stuck_seats(&ids)?;
    let stuck_ids: BTreeSet<String> = stuck_records.iter().map(|rec| rec.seat.clone()).collect();
    let stuck = stuck_seat_rows(stuck_records, &active);
    let stuck_cases = stuck_cases(engine, unobservable)
        .into_iter()
        .map(|stuck| {
            let why = if stuck.waits.is_empty() {
                String::from("deadlock")
            } else {
                stuck.waits.join("; ")
            };
            let id = stuck.case.as_str().to_owned();
            [vec![id], cases.where_now(&stuck.case), vec![why]].concat()
        })
        .collect();
    let pinned = (pinned_rows(engine, pins).into_iter())
        .map(|row| {
            let short = row.version.as_str().chars().take(12).collect();
            let place = cases.where_now(&row.case).into_iter().take(2);
            [
                vec![row.case.as_str().to_owned()],
                place.collect(),
                vec![short, row.why],
            ]
            .concat()
        })
        .collect();
    Ok(Body {
        stuck,
        stuck_cases,
        pinned,
        ..owed(engine, &cases, &stuck_ids)
    })
}

fn stuck_seat_rows(records: Vec<TurnRecord>, active: &BTreeMap<String, String>) -> Vec<Row> {
    records
        .into_iter()
        .map(|rec| {
            let role = active.get(&rec.seat).cloned().unwrap_or_default();
            let thread = if rec.thread.is_empty() {
                String::from("-")
            } else {
                rec.thread
            };
            let error = match rec.reason {
                Some(StuckReason::WakeFailed(err)) => err,
                Some(StuckReason::EndedIdleWithoutActing) | None => String::new(),
            };
            vec![rec.seat, role, thread, error]
        })
        .collect()
}

fn rotated(engine: &TrailEngine) -> Vec<Row> {
    let seats = engine.seats().iter();
    seats
        .filter(|(_, rec)| rec.as_active().is_some())
        .filter_map(|(id, rec)| {
            let n = holder_rotations(rec.holder())?;
            let role = rec.role().as_str().to_owned();
            Some(vec![role, id.as_str().to_owned(), format!("{n} rotations")])
        })
        .collect()
}

fn entered_at(store: &SqliteTrailStore) -> Result<BTreeMap<String, i64>, String> {
    let rows = select_with_read_model(
        store,
        ENTERED_SQL,
        &Map::new(),
        Now::Live,
        &Principal::Installation,
    )
    .map_err(|err| match err {
        SelectError::Params(message) | SelectError::ReadModel(message) => message,
        SelectError::Store(err) => err.to_string(),
    })?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let case = row.get("case").and_then(Value::as_str)?.to_owned();
            let at = row.get("enteredAt").and_then(Value::as_str)?;
            Some((case, at.parse().ok()?))
        })
        .collect())
}

fn owed(engine: &TrailEngine, cases: &Cases, stuck_ids: &BTreeSet<String>) -> Body {
    let mut body = Body {
        rotated: rotated(engine),
        ..Body::default()
    };
    let mut standing = BTreeSet::new();
    let active = engine
        .seats()
        .iter()
        .filter(|(_, r)| r.as_active().is_some());
    for (seat, rec) in active {
        let manual = is_manual_holder(rec.holder());
        let stuck = stuck_ids.contains(seat.as_str());
        for debt in engine.seat_debts(seat).iter().filter(|d| d.is_waiting()) {
            match (manual, debt.is_standing()) {
                (true, true) => {
                    standing.insert(debt_key(debt));
                }
                (true, false) => push_new(&mut body.waiting, cases.waiting_row(debt)),
                (false, false) if !stuck => {
                    push_new(&mut body.working, cases.working_row(debt, seat.as_str()));
                }
                (false, false | true) => {}
            }
        }
    }
    for debt in unseated(engine)
        .iter()
        .filter(|d| d.is_waiting() && !d.is_standing())
    {
        push_new(&mut body.working, cases.working_row(debt, "-"));
    }
    body.standing = standing.len();
    body
}

fn debt_key(debt: &OpenDebt) -> Row {
    vec![
        debt.case_id().as_str().to_owned(),
        debt.role().as_str().to_owned(),
        debt.shape().as_str().to_owned(),
    ]
}

fn push_new(rows: &mut Vec<Row>, row: Row) {
    if !rows.contains(&row) {
        rows.push(row);
    }
}

impl Cases {
    fn where_now(&self, id: &CaseId) -> Row {
        let snapshot = self.snapshots.get(id);
        let age = self
            .entered
            .get(id.as_str())
            .map_or_else(|| String::from("-"), |at| format_age(self.now_ms, *at));
        vec![
            snapshot.map_or_else(String::new, |s| s.protocol().as_str().to_owned()),
            snapshot.map_or_else(String::new, |s| s.state().as_str().to_owned()),
            age,
        ]
    }

    fn waiting_row(&self, debt: &OpenDebt) -> Row {
        let mut row = debt_key(debt);
        row.extend(self.where_now(debt.case_id()).into_iter().skip(1));
        row
    }

    fn working_row(&self, debt: &OpenDebt, seat: &str) -> Row {
        let case = debt.case_id();
        let head = [debt.role().as_str(), seat, case.as_str()].map(str::to_owned);
        [head.to_vec(), self.where_now(case)].concat()
    }
}

pub(super) fn render_status_text(items: &[InstanceText]) -> String {
    if items.is_empty() {
        return String::from("No registered instances.");
    }
    let blocks: Vec<String> = items.iter().map(render_block).collect();
    blocks.join("\n\n")
}

fn render_block(item: &InstanceText) -> String {
    let mut lines = vec![header(item)];
    let error =
        (item.host.last_error.as_ref()).map(|e| format!("error  {}: {}", e.code, e.message));
    let Some(body) = &item.body else {
        lines.extend(error);
        return lines.join("\n");
    };
    let imports = if item.imports.is_empty() {
        String::from("-")
    } else {
        item.imports.join(", ")
    };
    lines.push(format!("imports  {imports}"));
    lines.extend(error);
    if !body.stuck.is_empty() {
        section(&mut lines, "stuck seats", &body.stuck);
    }
    if !body.stuck_cases.is_empty() {
        section(&mut lines, "stuck cases", &body.stuck_cases);
    }
    if !body.pinned.is_empty() {
        section(&mut lines, "pinned cases", &body.pinned);
    }
    section(&mut lines, "waiting on you", &body.waiting);
    if body.standing > 0 {
        lines.push(format!("  + {} standing", body.standing));
    }
    if body.waiting.is_empty() && body.standing == 0 {
        lines.push(String::from("  nothing"));
    }
    section(&mut lines, "working now", &body.working);
    if body.working.is_empty() {
        lines.push(String::from("  nothing"));
    }
    if !body.rotated.is_empty() {
        section(&mut lines, "rotated seats", &body.rotated);
    }
    lines.join("\n")
}

fn header(item: &InstanceText) -> String {
    let cli = env!("CARGO_PKG_VERSION");
    let version = (item.host.last_pass.as_ref()).and_then(|pass| pass.version.as_deref());
    let note = if version == Some(cli) {
        String::new()
    } else {
        format!("  (cli {cli})")
    };
    format!(
        "{}  host {}  telar {}{note}",
        item.instance,
        item.host.status,
        version.unwrap_or("-")
    )
}

fn section(lines: &mut Vec<String>, title: &str, rows: &[Row]) {
    lines.push(title.to_owned());
    lines.extend(aligned_rows(rows).into_iter().map(|row| format!("  {row}")));
}

#[cfg(test)]
mod tests {
    use super::{InstanceText, body, entered_at, render_status_text};
    use crate::cli::lib::draft::{TrailMode, open_trail_from};
    use crate::cli::lib::home::{CliEnv, InstallationHome, LastPassRecord};
    use crate::cli::lib::plugins::InstallationSource;
    use crate::cli::lib::status_all::HostState;
    use std::path::Path;
    use telar_scenario::fixture::write_trail;
    use telar_scratch::scratch;
    use telar_std::host::{StuckReason, TurnPhase, TurnRecord};

    const SCENARIO: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/status/status.scenario.json"
    );

    fn rendered_with(after_ms: i64, worker_turn: Option<TurnRecord>) -> String {
        let root = scratch("status-text").unwrap();
        let trail = root.join("trail.sqlite");
        write_trail(Path::new(SCENARIO), &trail, &[]).unwrap();
        let env = CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            ..CliEnv::default()
        };
        let home = InstallationHome::resolve("acme", &env).unwrap();
        home.ensure_created(&root.join("team")).unwrap();
        home.write_turn(&TurnRecord {
            seat: String::from("s-000001"),
            thread: String::from("t-1"),
            digest: String::from("d"),
            told_turn: String::from("1"),
            phase: TurnPhase::Clear,
            cases: Vec::new(),
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: None,
            notified_episode: None,
        })
        .unwrap();
        if let Some(rec) = worker_turn {
            home.write_turn(&rec).unwrap();
        }
        let path = trail.to_str().unwrap();
        let opened = open_trail_from(path, TrailMode::Inspect, InstallationSource::None).unwrap();
        let opened_at = entered_at(opened.engine.store()).unwrap()["c-000002"];
        let now_ms = opened_at.checked_add(after_ms).unwrap();
        let none = super::UnobservableMap::new();
        let no_pins = super::CasePins::new();
        let item = InstanceText {
            instance: String::from("acme"),
            host: HostState {
                status: "running",
                last_pass: Some(LastPassRecord {
                    last_pass_at: 0,
                    version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                }),
                last_error: None,
            },
            imports: vec![String::from("acme/team-kit@v0.24.0")],
            body: Some(body(&opened.engine, (&home, &none, &no_pins), now_ms).unwrap()),
        };
        render_status_text(&[item])
    }

    fn worker_record(thread: &str, phase: TurnPhase, error: Option<&str>) -> TurnRecord {
        TurnRecord {
            seat: String::from("s-000002"),
            thread: thread.to_owned(),
            digest: String::from("d"),
            told_turn: String::from("1"),
            phase,
            cases: vec![String::from("c-000003")],
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: error.map(|e| StuckReason::WakeFailed(e.to_owned())),
            notified_episode: None,
        }
    }

    #[test]
    fn text_view_puts_stuck_seats_and_cases_first_and_excludes_stuck_from_working() {
        let cli = env!("CARGO_PKG_VERSION");
        let stuck = rendered_with(180_000, Some(worker_record("t-1", TurnPhase::Stuck, None)));
        assert_eq!(
            stuck,
            format!(
                "acme  host running  telar {cli}
imports  acme/team-kit@v0.24.0
stuck seats
  s-000002  worker  t-1
stuck cases
  c-000004  job  waiting-parts  3m ago  deadlock
waiting on you
  c-000002  owner  empty  open  3m ago
  + 1 standing
working now
  nothing"
            )
        );

        let working = rendered_with(180_000, None);
        assert!(
            working.contains("\nworking now\n  worker  s-000002  c-000003  task  open  3m ago")
        );
    }

    #[test]
    fn stuck_seat_with_wake_error_and_empty_thread_renders_dash_and_error() {
        let out = rendered_with(
            180_000,
            Some(worker_record(
                "",
                TurnPhase::Stuck,
                Some("RUNNER_ERROR: auth expired"),
            )),
        );
        assert!(
            out.contains("\nstuck seats\n  s-000002  worker  -  RUNNER_ERROR: auth expired\n"),
            "{out}"
        );
        assert!(out.contains("\nworking now\n  nothing"), "{out}");
    }
}
