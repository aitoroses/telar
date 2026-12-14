use super::args::{Cli, CompletionShell};
use super::case_view::CaseEngine;
use super::context::Context;
use super::draft::{OpenedTrail, TrailMode, open_trail_from};
use super::home::{CliEnv, InstallationHome, RegisteredEntry};
use super::plugins::InstallationSource;
use super::query::{load_views_for_completion_in, open_readonly_store};
use super::read_model::{Now, select_with_read_model_for_home};
use super::release::CachePolicy;
use clap::CommandFactory;
use clap_complete::CompleteEnv;
use clap_complete::engine::{CompletionCandidate, ValueCompleter};
use clap_complete::env::{Bash, EnvCompleter, Zsh};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;
use telar_core::case::{CasePhase, CaseSnapshot, SeatFilter};
use telar_core::protocol::{CaseId, CasesSpec, NeedSpec, ProtocolSpec, TypeSchema, TypeSchemaKind};
use telar_core::seat::{Principal, SeatId, SeatPhase};
use telar_powers::process::ExitCode;
use telar_view::build::{InstanceVocab, case_title_with_spec};
use telar_view::doc::{ViewCompletes, ViewMeta};

const CASES_BASE_FIELDS: &[&str] = &[
    "case",
    "title",
    "state",
    "protocol",
    "phase",
    "parent",
    "depth",
    "openedAt",
    "stateSince",
    "age",
    "ageMs",
    "waitingOn",
    "cost",
    "instance",
];

const CASE_FIELDS: &[&str] = &[
    "case",
    "protocol",
    "state",
    "stateSince",
    "openedAt",
    "parent",
    "title",
    "titleSource",
    "status",
    "waitingOn",
    "nextSteps",
    "cost",
    "links",
    "time",
    "repeated",
    "children",
    "spec",
    "fields",
    "sections",
    "data",
];

const SHOW_FIELDS: &[&str] = &[
    "instance",
    "digest",
    "seat",
    "debts",
    "waiting",
    "optionalSteps",
    "unread",
    "replies",
    "cases",
    "guide",
];

const FISH_REGISTRATION: &str = "function __telar_complete\n    set -l tokens (commandline --current-process --tokenize --cut-at-cursor)\n    set -l current (commandline --current-token)\n    COMPLETE=fish telar -- $tokens $current\nend\ncomplete --erase --command telar\ncomplete --keep-order --exclusive --command telar --arguments \"(__telar_complete)\"\n";

const CANDIDATE_LIMIT: usize = 200;

type CandidateBatch = (Vec<CompletionCandidate>, CompletionStats);

pub fn try_complete() -> bool {
    let cwd = env::current_dir().ok();
    CompleteEnv::with_factory(Cli::command)
        .try_complete(env::args_os(), cwd.as_deref())
        .unwrap_or(false)
}

pub type CompletionEntry = (String, Option<String>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompletionStats {
    pub used_fast_path: bool,
    pub candidate_ids: usize,
    pub entries_read: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CaseCompletionReport {
    pub entries: Vec<CompletionEntry>,
    pub stats: CompletionStats,
}

#[must_use]
pub fn complete_cases_in(
    cwd: &Path,
    xdg_config: &Path,
    xdg_data: &Path,
    xdg_state: &Path,
    prefix: &str,
) -> Vec<CompletionEntry> {
    complete_cases_with_stats_in(cwd, xdg_config, xdg_data, xdg_state, prefix).entries
}

#[must_use]
pub fn complete_cases_with_stats_in(
    cwd: &Path,
    xdg_config: &Path,
    xdg_data: &Path,
    xdg_state: &Path,
    prefix: &str,
) -> CaseCompletionReport {
    let cli_env = CliEnv {
        xdg_config_home: Some(xdg_config.to_string_lossy().into_owned()),
        xdg_data_home: Some(xdg_data.to_string_lossy().into_owned()),
        xdg_state_home: Some(xdg_state.to_string_lossy().into_owned()),
        cwd: Some(cwd.to_path_buf()),
        ..CliEnv::default()
    };
    let (candidates, stats) = cases_with_prefix_env_stats(&cli_env, prefix);
    let entries = candidates
        .into_iter()
        .map(|cand| {
            let id = cand.get_value().to_string_lossy().into_owned();
            let help = cand.get_help().map(ToString::to_string);
            (id, help)
        })
        .collect();
    CaseCompletionReport { entries, stats }
}

pub(super) fn cmd_completion(shell: CompletionShell, out: &mut impl Write) -> io::Result<ExitCode> {
    let mut buf = Vec::new();
    match shell {
        CompletionShell::Zsh => {
            Zsh.write_registration("COMPLETE", "telar", "telar", "telar", &mut buf)?;
        }
        CompletionShell::Bash => {
            Bash.write_registration("COMPLETE", "telar", "telar", "telar", &mut buf)?;
        }
        CompletionShell::Fish => {
            buf.extend_from_slice(FISH_REGISTRATION.as_bytes());
        }
    }
    out.write_all(&buf)?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Clone, Copy)]
pub(super) struct CaseCompleter;

impl ValueCompleter for CaseCompleter {
    fn complete(&self, current: &OsStr) -> Vec<CompletionCandidate> {
        let prefix = current.to_str().unwrap_or_default();
        cases_with_prefix_env(&completion_env(), prefix)
    }
}

#[derive(Clone, Copy)]
pub(super) struct QueryArgCompleter;

impl ValueCompleter for QueryArgCompleter {
    fn complete(&self, current: &OsStr) -> Vec<CompletionCandidate> {
        self.complete_at(0, current)
    }

    fn complete_at(&self, arg_index: usize, current: &OsStr) -> Vec<CompletionCandidate> {
        let prefix = current.to_str().unwrap_or_default();
        let Some(view_name) = query_view_name(&completion_words()) else {
            return Vec::new();
        };
        let Some(meta) = load_view_meta(&view_name) else {
            return Vec::new();
        };
        let Some(arg) = meta.args.get(arg_index) else {
            return Vec::new();
        };
        let Some(completes) = &arg.completes else {
            return Vec::new();
        };
        match completes {
            ViewCompletes::Kind(kind) => complete_kind(kind, prefix),
            ViewCompletes::Values(values) => filter_prefix(
                values.iter().map(CompletionCandidate::new).collect(),
                prefix,
            ),
        }
    }
}

fn complete_kind(kind: &str, prefix: &str) -> Vec<CompletionCandidate> {
    match kind {
        "case" => cases_with_prefix_env(&completion_env(), prefix),
        "seat" => filter_prefix(seats(), prefix),
        "role" => filter_prefix(roles(), prefix),
        "fact" => filter_prefix(facts(), prefix),
        "instance" => filter_prefix(instances(), prefix),
        _ => Vec::new(),
    }
}

fn filter_prefix(items: Vec<CompletionCandidate>, prefix: &str) -> Vec<CompletionCandidate> {
    if prefix.is_empty() {
        return items;
    }
    items
        .into_iter()
        .filter(|c| {
            c.get_value()
                .to_str()
                .is_some_and(|v| v.starts_with(prefix))
        })
        .collect()
}

pub(super) fn instances() -> Vec<CompletionCandidate> {
    let Ok(entries) = InstallationHome::list_registered(&CliEnv::from_process()) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            RegisteredEntry::Valid(reg) => Some(CompletionCandidate::new(reg.home.name)),
            RegisteredEntry::Invalid { .. } => None,
        })
        .collect()
}

fn cases_with_prefix_env(cli_env: &CliEnv, prefix: &str) -> Vec<CompletionCandidate> {
    cases_with_prefix_env_stats(cli_env, prefix).0
}

pub(super) fn cases_with_prefix_env_stats(cli_env: &CliEnv, prefix: &str) -> CandidateBatch {
    let Some((home, principal)) = resolve_principal(cli_env) else {
        return (Vec::new(), CompletionStats::default());
    };
    let Some(opened) = open_completion_engine(&home) else {
        return (Vec::new(), CompletionStats::default());
    };
    let Some(mut snaps) = visible_case_snapshots(&opened.engine, &principal, prefix) else {
        return (Vec::new(), CompletionStats::default());
    };
    snaps.sort_by(|a, b| {
        (b.phase() == CasePhase::Open)
            .cmp(&(a.phase() == CasePhase::Open))
            .then_with(|| b.id().cmp(a.id()))
    });
    snaps.truncate(CANDIDATE_LIMIT);
    let candidates: Vec<CompletionCandidate> = snaps
        .into_iter()
        .map(|snap| {
            let (title, _) = case_title_with_spec(opened.engine.spec_for_case(snap.id()), snap);
            let help = collapse_line(&title);
            CompletionCandidate::new(snap.id().as_str().to_owned()).help(Some(help.into()))
        })
        .collect();
    #[cfg(test)]
    super::case_view_test::note_completion_sql(opened.engine.store().handle().query_count());
    let stats = CompletionStats {
        used_fast_path: opened.persisted_checkpoint_seq.get().is_some(),
        candidate_ids: candidates.len(),
        entries_read: usize::try_from(opened.facts_replayed).unwrap_or(usize::MAX),
    };
    (candidates, stats)
}

fn open_completion_engine(home: &InstallationHome) -> Option<OpenedTrail> {
    if !home.probe_trail().ok()? {
        return None;
    }
    open_trail_from(home, TrailMode::Inspect, InstallationSource::None).ok()
}

fn visible_case_snapshots<'a>(
    engine: &'a CaseEngine,
    principal: &Principal,
    prefix: &str,
) -> Option<Vec<&'a CaseSnapshot>> {
    let matches = |id: &CaseId| prefix.is_empty() || id.as_str().starts_with(prefix);
    match principal {
        Principal::Installation => Some(
            engine
                .case_snapshots()
                .filter(|snap| matches(snap.id()))
                .collect(),
        ),
        Principal::Seat(seat) => {
            let view = engine.seat_view(seat)?;
            Some(
                view.visible_cases()
                    .iter()
                    .filter(|id| matches(id))
                    .filter_map(|id| engine.snapshot(id))
                    .collect(),
            )
        }
        Principal::Case(_) => {
            let scope = engine.read_scope(principal);
            Some(
                scope
                    .visible()
                    .iter()
                    .filter(|id| matches(id))
                    .filter_map(|id| engine.snapshot(id))
                    .collect(),
            )
        }
    }
}

pub(super) fn views() -> Vec<CompletionCandidate> {
    load_views_for_completion()
        .into_iter()
        .map(|v| CompletionCandidate::new(v.name).help(Some(v.summary.into())))
        .collect()
}

pub(super) fn query_fields() -> Vec<CompletionCandidate> {
    let Some(view_name) = query_view_name(&completion_words()) else {
        return Vec::new();
    };
    let Some(meta) = load_view_meta(&view_name) else {
        return Vec::new();
    };
    meta.columns
        .into_iter()
        .map(|(name, role)| CompletionCandidate::new(name).help(Some(role.label().into())))
        .collect()
}

pub(super) fn cases_fields() -> Vec<CompletionCandidate> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for field in CASES_BASE_FIELDS {
        if seen.insert((*field).to_owned()) {
            out.push(CompletionCandidate::new(*field));
        }
    }
    if let Some(vocab) = completion_vocab() {
        for field in vocab.fields {
            if seen.insert(field.clone()) {
                out.push(CompletionCandidate::new(field));
            }
        }
    }
    out
}

pub(super) fn case_fields() -> Vec<CompletionCandidate> {
    CASE_FIELDS.iter().map(CompletionCandidate::new).collect()
}

pub(super) fn show_fields() -> Vec<CompletionCandidate> {
    SHOW_FIELDS.iter().map(CompletionCandidate::new).collect()
}

pub(super) fn protocols() -> Vec<CompletionCandidate> {
    completion_vocab().map_or_else(Vec::new, |vocab| {
        vocab
            .protocols
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn states() -> Vec<CompletionCandidate> {
    completion_vocab().map_or_else(Vec::new, |vocab| {
        vocab
            .states
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn roles() -> Vec<CompletionCandidate> {
    completion_vocab().map_or_else(Vec::new, |vocab| {
        vocab
            .roles
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn attach_targets() -> Vec<CompletionCandidate> {
    let Some((home, Principal::Installation)) = resolve_principal(&completion_env()) else {
        return Vec::new();
    };
    let Some(opened) = open_completion_engine(&home) else {
        return Vec::new();
    };
    let mut roles = BTreeMap::new();
    let mut seats = Vec::new();
    for (id, seat) in opened.engine.seats() {
        if seat.phase() != SeatPhase::Active {
            continue;
        }
        let role = seat.role().as_str();
        roles
            .entry(role)
            .and_modify(|id| *id = None)
            .or_insert(Some(id));
        let hint = super::attach::describe_target(role, seat.binding());
        seats.push(CompletionCandidate::new(id.as_str()).help(Some(hint.into())));
    }
    seats.extend(roles.into_iter().filter_map(|(role, id)| {
        Some(CompletionCandidate::new(role).help(Some(id?.as_str().to_owned().into())))
    }));
    seats
}

pub(super) fn seats() -> Vec<CompletionCandidate> {
    seats_in(&completion_env())
}

pub(super) fn seats_in(cli_env: &CliEnv) -> Vec<CompletionCandidate> {
    let Some((home, principal)) = resolve_principal(cli_env) else {
        return Vec::new();
    };
    let Some(opened) = open_completion_engine(&home) else {
        return Vec::new();
    };
    let out = seats_from_engine(&opened.engine, &principal);
    #[cfg(test)]
    super::case_view_test::note_completion_sql(opened.engine.store().handle().query_count());
    out
}

pub(super) fn waiting_on() -> Vec<CompletionCandidate> {
    waiting_on_in(&completion_env())
}

pub(super) fn waiting_on_in(cli_env: &CliEnv) -> Vec<CompletionCandidate> {
    let mut out = vec![CompletionCandidate::new("me").help(Some("current seat".into()))];
    let Some((home, principal)) = resolve_principal(cli_env) else {
        return out;
    };
    let Some(opened) = open_completion_engine(&home) else {
        return out;
    };
    let engine = &opened.engine;
    if let Some(vocab) = vocab_from_engine(engine, &principal) {
        out.extend(vocab.roles.into_iter().map(CompletionCandidate::new));
    }
    out.extend(seats_from_engine(engine, &principal));
    #[cfg(test)]
    super::case_view_test::note_completion_sql(engine.store().handle().query_count());
    out
}

fn facts() -> Vec<CompletionCandidate> {
    let Some((home, principal)) = resolve_principal(&completion_env()) else {
        return Vec::new();
    };
    let Ok(store) = open_readonly_store(&home) else {
        return Vec::new();
    };
    let sql = "SELECT id, kind FROM facts ORDER BY seq DESC LIMIT 200";
    let Ok(rows) = select_with_read_model_for_home(
        &home,
        &store,
        (sql, &Map::new()),
        Now::LastFact,
        &principal,
    ) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            let id = row_str(&row, "id")?;
            let kind = row_str(&row, "kind").unwrap_or_default();
            Some(CompletionCandidate::new(id).help(Some(kind.into())))
        })
        .collect()
}

fn resolve_principal(cli_env: &CliEnv) -> Option<(InstallationHome, Principal)> {
    let ctx = Context::resolve(cli_env).ok()?;
    let home = ctx.home(cli_env).ok()?;
    let seat_opt = cli_env.seat_address().ok()?;
    let Some(addr) = seat_opt else {
        return Some((home, Principal::Installation));
    };
    if addr.installation != home.name {
        return None;
    }
    let seat = SeatId::new(&addr.seat).ok()?;
    Some((home, Principal::Seat(seat)))
}

fn completion_vocab() -> Option<InstanceVocab> {
    completion_vocab_in(&completion_env())
}

pub(super) fn completion_vocab_in(cli_env: &CliEnv) -> Option<InstanceVocab> {
    let (home, principal) = resolve_principal(cli_env)?;
    let opened = open_completion_engine(&home)?;
    let vocab = vocab_from_engine(&opened.engine, &principal);
    #[cfg(test)]
    super::case_view_test::note_completion_sql(opened.engine.store().handle().query_count());
    vocab
}

fn seats_from_engine(engine: &CaseEngine, principal: &Principal) -> Vec<CompletionCandidate> {
    match principal {
        Principal::Installation => {
            let mut rows: Vec<(bool, String, String)> = engine
                .seats()
                .iter()
                .map(|(id, rec)| {
                    (
                        rec.phase() == SeatPhase::Active,
                        id.as_str().to_owned(),
                        rec.role().as_str().to_owned(),
                    )
                })
                .collect();
            rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            rows.into_iter()
                .map(|(_, id, role)| CompletionCandidate::new(id).help(Some(role.into())))
                .collect()
        }
        Principal::Seat(seat) => {
            if !engine.seats().contains_key(seat) {
                return Vec::new();
            }
            scoped_seats(engine, principal)
        }
        Principal::Case(_) => scoped_seats(engine, principal),
    }
}

fn vocab_from_engine(engine: &CaseEngine, principal: &Principal) -> Option<InstanceVocab> {
    match principal {
        Principal::Installation => Some(installation_vocab_from_specs(
            engine.loaded_specs().values(),
        )),
        Principal::Seat(seat) => {
            let view = engine.seat_view(seat)?;
            Some(scoped_vocab_from_engine(
                engine,
                principal,
                view.visible_cases(),
            ))
        }
        Principal::Case(_) => {
            let scope = engine.read_scope(principal);
            Some(scoped_vocab_from_engine(engine, principal, scope.visible()))
        }
    }
}

fn scoped_seats(engine: &CaseEngine, principal: &Principal) -> Vec<CompletionCandidate> {
    let mut items: Vec<(String, String)> = engine
        .read_scope(principal)
        .seats(&SeatFilter::default())
        .into_iter()
        .map(|seat| (seat.id.as_str().to_owned(), seat.role.as_str().to_owned()))
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items
        .into_iter()
        .map(|(id, role)| CompletionCandidate::new(id).help(Some(role.into())))
        .collect()
}

fn installation_vocab_from_specs<'a>(specs: impl Iterator<Item = &'a CasesSpec>) -> InstanceVocab {
    let mut vocab = InstanceVocab::default();
    for spec in specs {
        vocab
            .roles
            .extend(spec.roles().keys().map(|r| r.as_str().to_owned()));
        for (name, proto) in spec.protocols() {
            vocab.protocols.insert(name.as_str().to_owned());
            vocab
                .states
                .extend(proto.states.iter().map(|s| s.as_str().to_owned()));
            if let Some(TypeSchema {
                kind: TypeSchemaKind::Struct { fields, .. },
                ..
            }) = spec.schemas().get(&proto.data_schema)
            {
                vocab.fields.extend(fields.keys().cloned());
            }
        }
    }
    vocab
}

fn scoped_vocab_from_engine(
    engine: &CaseEngine,
    principal: &Principal,
    visible: &BTreeSet<CaseId>,
) -> InstanceVocab {
    let mut vocab = InstanceVocab::default();
    for seat in engine.read_scope(principal).seats(&SeatFilter::default()) {
        vocab.roles.insert(seat.role.as_str().to_owned());
    }
    for id in visible {
        let Some(snap) = engine.snapshot(id) else {
            continue;
        };
        vocab.protocols.insert(snap.protocol().as_str().to_owned());
        vocab.fields.extend(snap.data().keys().cloned());
        let Some(spec) = engine.spec_for_case(id) else {
            continue;
        };
        let Some(proto) = spec.protocols().get(snap.protocol()) else {
            continue;
        };
        vocab
            .states
            .extend(proto.states.iter().map(|s| s.as_str().to_owned()));
        if let Some(TypeSchema {
            kind: TypeSchemaKind::Struct { fields, .. },
            ..
        }) = spec.schemas().get(&proto.data_schema)
        {
            vocab.fields.extend(fields.keys().cloned());
        }
        collect_protocol_roles(proto, &mut vocab.roles);
    }
    vocab
}

fn collect_protocol_roles(proto: &ProtocolSpec, roles: &mut BTreeSet<String>) {
    for step in &proto.steps {
        for need in &step.needs {
            if let NeedSpec::Answer {
                roles: step_roles, ..
            } = need
            {
                roles.extend(step_roles.iter().map(|r| r.as_str().to_owned()));
            }
        }
    }
}

fn completion_words() -> Vec<String> {
    let raw: Vec<String> = env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let Some(pos) = raw.iter().position(|w| w == "--") else {
        return Vec::new();
    };
    raw.into_iter().skip(pos.saturating_add(1)).collect()
}

fn completion_env() -> CliEnv {
    let mut cli_env = CliEnv::from_process();
    let words = completion_words();
    let mut iter = words.iter().skip(1);
    while let Some(word) = iter.next() {
        if word == "-i" || word == "--instance" {
            if let Some(inst) = iter.next()
                && !inst.is_empty()
            {
                cli_env.explicit_instance = Some(inst.clone());
            }
        } else if let Some(inst) = word.strip_prefix("--instance=")
            && !inst.is_empty()
        {
            cli_env.explicit_instance = Some(inst.to_owned());
        }
    }
    cli_env
}

fn query_view_name(words: &[String]) -> Option<String> {
    let query_pos = words.iter().skip(1).position(|w| w == "query")?;
    let mut iter = words.iter().skip(query_pos.saturating_add(2));
    while let Some(word) = iter.next() {
        if matches!(
            word.as_str(),
            "--fields" | "--match" | "--limit" | "--since" | "-i" | "--instance" | "--color"
        ) {
            let _ = iter.next();
            continue;
        }
        if word.starts_with('-') {
            continue;
        }
        return (!word.is_empty()).then(|| word.clone());
    }
    None
}

fn load_views_for_completion() -> Vec<ViewMeta> {
    let cli_env = completion_env();
    let Ok(ctx) = Context::resolve(&cli_env) else {
        return Vec::new();
    };
    let Ok(Some(dir)) = ctx.config_dir(&cli_env) else {
        return Vec::new();
    };
    load_views_for_completion_in(&dir, CachePolicy::ReadOnly).unwrap_or_default()
}

fn load_view_meta(name: &str) -> Option<ViewMeta> {
    load_views_for_completion()
        .into_iter()
        .find(|v| v.name == name)
}

fn row_str(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn collapse_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
