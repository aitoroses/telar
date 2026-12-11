use super::args::{Cli, CompletionShell};
use super::context::Context;
use super::home::{CliEnv, InstallationHome, RegisteredEntry};
use super::query::{load_views_for_completion_in, open_readonly_store};
use super::read_model::{Now, select_with_read_model_for_home};
use super::release::CachePolicy;
use super::{default_evaluators, default_validators};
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
use telar_core::case::{
    CasePhase, ReadSnapshot, ReplayedWorld, SeatFilter, project_cases, replay_view_from_store_with,
};
use telar_core::protocol::{CaseId, NeedSpec, ProtocolSpec, TypeSchema, TypeSchemaKind};
use telar_core::seat::{Principal, SeatId};
use telar_core::trail::{Entry, TrailStore};
use telar_powers::process::ExitCode;
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{InstanceVocab, case_title, case_title_from_parts};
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
    "cases",
    "guide",
];

const FISH_REGISTRATION: &str = "function __telar_complete\n    set -l tokens (commandline --current-process --tokenize --cut-at-cursor)\n    set -l current (commandline --current-token)\n    COMPLETE=fish telar -- $tokens $current\nend\ncomplete --erase --command telar\ncomplete --keep-order --exclusive --command telar --arguments \"(__telar_complete)\"\n";

const CANDIDATE_LIMIT: usize = 200;

type TitleTemplates = BTreeMap<String, BTreeMap<String, String>>;
type TemplatesAndFields = (TitleTemplates, BTreeSet<String>);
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

fn cases_with_prefix_env_stats(cli_env: &CliEnv, prefix: &str) -> CandidateBatch {
    let Some((home, principal)) = resolve_principal(cli_env) else {
        return (Vec::new(), CompletionStats::default());
    };
    let Ok(store) = open_readonly_store(&home) else {
        return (Vec::new(), CompletionStats::default());
    };
    match principal {
        Principal::Seat(_) | Principal::Case(_) => {
            scoped_cases(&store, &principal, prefix).unwrap_or_default()
        }
        Principal::Installation => installation_cases(&store, prefix).unwrap_or_default(),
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

pub(super) fn seats() -> Vec<CompletionCandidate> {
    let Some((home, principal)) = resolve_principal(&completion_env()) else {
        return Vec::new();
    };
    let Ok(store) = open_readonly_store(&home) else {
        return Vec::new();
    };
    match principal {
        Principal::Seat(_) | Principal::Case(_) => {
            scoped_seats(&store, &principal).unwrap_or_default()
        }
        Principal::Installation => installation_seats(&store).unwrap_or_default(),
    }
}

pub(super) fn waiting_on() -> Vec<CompletionCandidate> {
    let mut out = vec![CompletionCandidate::new("me").help(Some("current seat".into()))];
    out.extend(roles());
    out.extend(seats());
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
    let (home, principal) = resolve_principal(&completion_env())?;
    let store = open_readonly_store(&home).ok()?;
    match principal {
        Principal::Seat(_) | Principal::Case(_) => {
            let (world, snap) = replay_principal(&store, &principal)?;
            Some(scoped_vocab(&world, &snap))
        }
        Principal::Installation => Some(installation_vocab(&store)),
    }
}

fn replay_principal(
    store: &SqliteTrailStore,
    principal: &Principal,
) -> Option<(ReplayedWorld, ReadSnapshot)> {
    let (world, snap) = replay_view_from_store_with(
        store,
        &default_validators(),
        &mut default_evaluators(),
        principal,
    )
    .ok()?;
    if let Principal::Seat(seat) = principal
        && !world.seats().contains_key(seat)
    {
        return None;
    }
    Some((world, snap))
}

fn scoped_cases(
    store: &SqliteTrailStore,
    principal: &Principal,
    prefix: &str,
) -> Option<CandidateBatch> {
    let (world, snapshot) = replay_principal(store, principal)?;
    let entries_read = world.entries().len();
    let mut items: Vec<(bool, String, String)> = snapshot
        .scope()
        .visible()
        .iter()
        .filter(|id| prefix.is_empty() || id.as_str().starts_with(prefix))
        .filter_map(|id| world.cases().get(id))
        .map(|snap| {
            let open = snap.phase() == CasePhase::Open;
            let (title, _) = case_title(&world, snap);
            (open, snap.id().as_str().to_owned(), collapse_line(&title))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let candidate_ids = items.len();
    let candidates = items
        .into_iter()
        .map(|(_, id, title)| CompletionCandidate::new(id).help(Some(title.into())))
        .collect();
    let stats = CompletionStats {
        used_fast_path: false,
        candidate_ids,
        entries_read,
    };
    Some((candidates, stats))
}

fn scoped_seats(
    store: &SqliteTrailStore,
    principal: &Principal,
) -> Option<Vec<CompletionCandidate>> {
    let (_, snapshot) = replay_principal(store, principal)?;
    let mut items: Vec<(String, String)> = snapshot
        .scope()
        .seats(&SeatFilter::default())
        .into_iter()
        .map(|seat| (seat.id.as_str().to_owned(), seat.role.as_str().to_owned()))
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    Some(
        items
            .into_iter()
            .map(|(id, role)| CompletionCandidate::new(id).help(Some(role.into())))
            .collect(),
    )
}

fn scoped_vocab(world: &ReplayedWorld, snapshot: &ReadSnapshot) -> InstanceVocab {
    let mut vocab = InstanceVocab::default();
    for seat in snapshot.scope().seats(&SeatFilter::default()) {
        vocab.roles.insert(seat.role.as_str().to_owned());
    }
    for id in snapshot.scope().visible() {
        let Some(snap) = world.cases().get(id) else {
            continue;
        };
        vocab.protocols.insert(snap.protocol().as_str().to_owned());
        vocab.fields.extend(snap.data().keys().cloned());
        let Some(spec) = world.spec(snap.spec_version()) else {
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

fn installation_vocab(store: &SqliteTrailStore) -> InstanceVocab {
    let mut vocab = InstanceVocab::default();
    let Ok(artifacts) = store.read_spec_artifacts() else {
        return vocab;
    };
    for raw in artifacts {
        let Ok(doc) = serde_json::from_str::<Value>(&raw.canonical_json) else {
            continue;
        };
        collect_spec_vocab(&doc, &mut vocab);
    }
    vocab
}

fn collect_spec_vocab(doc: &Value, vocab: &mut InstanceVocab) {
    let schemas = doc.get("schemas").and_then(Value::as_object);
    if let Some(protocols) = doc.get("protocols").and_then(Value::as_object) {
        for (name, proto) in protocols {
            vocab.protocols.insert(name.clone());
            if let Some(states) = proto.get("states").and_then(Value::as_array) {
                vocab.states.extend(
                    states
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned),
                );
            }
            if let Some(data_name) = proto.get("data").and_then(Value::as_str)
                && let Some(fields) = schemas
                    .and_then(|s| s.get(data_name))
                    .and_then(|s| s.get("fields"))
                    .and_then(Value::as_object)
            {
                vocab.fields.extend(fields.keys().cloned());
            }
        }
    }
    if let Some(roles) = doc.get("roles").and_then(Value::as_object) {
        vocab.roles.extend(roles.keys().cloned());
    }
}

fn query_rows(
    store: &SqliteTrailStore,
    sql: &str,
    params: &Map<String, Value>,
) -> Vec<Map<String, Value>> {
    store
        .select_rows(sql, params, &[], &mut |_| Ok(Vec::new()))
        .unwrap_or_default()
}

fn row_str(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn installation_cases(store: &SqliteTrailStore, prefix: &str) -> Option<CandidateBatch> {
    let ids = select_candidate_case_ids(store, prefix)?;
    let candidate_ids = ids.len();
    if ids.is_empty() {
        let stats = CompletionStats {
            used_fast_path: true,
            candidate_ids: 0,
            entries_read: 0,
        };
        return Some((Vec::new(), stats));
    }
    let svs = read_candidate_spec_versions(store, &ids);
    let (templates, title_fields) = load_title_templates_for(store, &svs);
    let fields: Vec<String> = title_fields.into_iter().collect();
    let stored = store.read_case_data_entries(&ids, &fields).ok()?;
    let entries_read = stored.len();
    let entries: Vec<Entry> = stored
        .into_iter()
        .filter_map(|raw| raw.check().ok())
        .collect();
    let mut rows: Vec<(bool, String, String)> = project_cases(&entries)
        .into_iter()
        .map(|(id, item)| {
            let open = item.phase() == CasePhase::Open;
            let tpl = templates
                .get(item.spec_version().as_str())
                .and_then(|protos| protos.get(item.protocol().as_str()))
                .map(String::as_str);
            let (title, _) = case_title_from_parts(
                tpl,
                item.protocol().as_str(),
                item.parent().map(CaseId::as_str),
                item.data(),
            );
            (open, id.as_str().to_owned(), collapse_line(&title))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let candidates = rows
        .into_iter()
        .map(|(_, id, title)| CompletionCandidate::new(id).help(Some(title.into())))
        .collect();
    let stats = CompletionStats {
        used_fast_path: true,
        candidate_ids,
        entries_read,
    };
    Some((candidates, stats))
}

fn select_candidate_case_ids(store: &SqliteTrailStore, prefix: &str) -> Option<Vec<String>> {
    let open_ids = read_open_case_ids(store, prefix);
    let mut ids = Vec::with_capacity(CANDIDATE_LIMIT);
    let mut seen = BTreeSet::new();
    for id in open_ids {
        if ids.len() >= CANDIDATE_LIMIT {
            break;
        }
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    if ids.len() < CANDIDATE_LIMIT {
        for id in read_recent_opened_ids(store, prefix)? {
            if ids.len() >= CANDIDATE_LIMIT {
                break;
            }
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Some(ids)
}

fn read_open_case_ids(store: &SqliteTrailStore, prefix: &str) -> Vec<String> {
    let sql = "SELECT case_id FROM facts WHERE kind = 'case-opened' EXCEPT SELECT case_id FROM facts WHERE kind IN ('case-closed', 'case-cancelled')";
    let mut out: Vec<String> = query_rows(store, sql, &Map::new())
        .into_iter()
        .filter_map(|row| row_str(&row, "case_id"))
        .filter(|id| prefix.is_empty() || id.starts_with(prefix))
        .collect();
    out.sort_by(|a, b| b.cmp(a));
    out
}

fn read_recent_opened_ids(store: &SqliteTrailStore, prefix: &str) -> Option<Vec<String>> {
    let mut params = Map::new();
    let sql = if !prefix.is_empty()
        && let Some(hi) = prefix_upper_bound(prefix)
    {
        params.insert("lo".to_owned(), Value::String(prefix.to_owned()));
        params.insert("hi".to_owned(), Value::String(hi));
        "SELECT case_id FROM facts WHERE case_id >= :lo AND case_id < :hi AND +kind = 'case-opened' ORDER BY case_id DESC LIMIT 200"
    } else {
        "SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY seq DESC LIMIT 200"
    };
    let rows = store
        .select_rows(sql, &params, &[], &mut |_| Ok(Vec::new()))
        .ok()?;
    Some(
        rows.into_iter()
            .filter_map(|row| row_str(&row, "case_id"))
            .collect(),
    )
}

fn read_candidate_spec_versions(store: &SqliteTrailStore, ids: &[String]) -> BTreeSet<String> {
    let mut params = Map::new();
    let ph = bind_list("id", ids, &mut params);
    let sql = format!(
        "SELECT DISTINCT CASE WHEN kind = 'case-moved' THEN json_extract(payload, '$.to') ELSE spec_version END AS sv FROM facts WHERE case_id IN ({ph}) AND +kind IN ('case-opened', 'case-moved')"
    );
    query_rows(store, &sql, &params)
        .into_iter()
        .filter_map(|row| row_str(&row, "sv"))
        .filter(|sv| !sv.is_empty())
        .collect()
}

fn bind_list(prefix: &str, items: &[String], params: &mut Map<String, Value>) -> String {
    let mut placeholders = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let key = format!("{prefix}{idx}");
        placeholders.push(format!(":{key}"));
        params.insert(key, Value::String(item.clone()));
    }
    placeholders.join(", ")
}

fn prefix_upper_bound(prefix: &str) -> Option<String> {
    let mut bytes = prefix.as_bytes().to_vec();
    while let Some(last) = bytes.pop() {
        if last < 0x7f {
            bytes.push(last.saturating_add(1));
            return String::from_utf8(bytes).ok();
        }
    }
    None
}

fn load_title_templates_for(
    store: &SqliteTrailStore,
    svs: &BTreeSet<String>,
) -> TemplatesAndFields {
    let mut templates = TitleTemplates::new();
    let mut fields = BTreeSet::new();
    if svs.is_empty() {
        return (templates, fields);
    }
    let sv_list: Vec<String> = svs.iter().cloned().collect();
    let mut params = Map::new();
    let ph = bind_list("sv", &sv_list, &mut params);
    let sql = format!(
        "SELECT sa.cases_hash AS h, j.key AS proto, json_extract(j.value, '$.display.title') AS title FROM spec_artifacts sa, json_each(sa.canonical_json, '$.protocols') j WHERE sa.cases_hash IN ({ph}) AND json_extract(j.value, '$.display.title') IS NOT NULL"
    );
    for row in query_rows(store, &sql, &params) {
        let Some(hash) = row_str(&row, "h") else {
            continue;
        };
        let Some(proto) = row_str(&row, "proto") else {
            continue;
        };
        let Some(tpl) = row_str(&row, "title") else {
            continue;
        };
        collect_placeholder_keys(&tpl, &mut fields);
        templates.entry(hash).or_default().insert(proto, tpl);
    }
    (templates, fields)
}

fn collect_placeholder_keys(raw: &str, out: &mut BTreeSet<String>) {
    let mut rest = raw;
    while let Some((_, after)) = rest.split_once("{{") {
        let Some((inside, tail)) = after.split_once("}}") else {
            break;
        };
        if !inside.is_empty() {
            out.insert(inside.to_owned());
        }
        rest = tail;
    }
}

fn installation_seats(store: &SqliteTrailStore) -> Option<Vec<CompletionCandidate>> {
    let bound_sql = "SELECT json_extract(payload, '$.seat_id') AS sid, json_extract(payload, '$.role') AS role FROM facts WHERE kind = 'seat-bound' ORDER BY seq ASC";
    let bound = store
        .select_rows(bound_sql, &Map::new(), &[], &mut |_| Ok(Vec::new()))
        .ok()?;
    let closed_sql =
        "SELECT json_extract(payload, '$.seat_id') AS sid FROM facts WHERE kind = 'seat-closed'";
    let closed: BTreeSet<String> = query_rows(store, closed_sql, &Map::new())
        .into_iter()
        .filter_map(|row| row_str(&row, "sid"))
        .collect();
    let mut rows: Vec<(bool, String, String)> = bound
        .into_iter()
        .filter_map(|row| {
            let sid = row_str(&row, "sid")?;
            let role = row_str(&row, "role").unwrap_or_default();
            Some((!closed.contains(&sid), sid, role))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Some(
        rows.into_iter()
            .map(|(_, sid, role)| CompletionCandidate::new(sid).help(Some(role.into())))
            .collect(),
    )
}

fn collapse_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
