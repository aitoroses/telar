use super::args::{Cli, CompletionShell};
use super::case_view::load_context;
use super::context::Context;
use super::home::{CliEnv, InstallationHome, RegisteredEntry};
use super::query::{load_views_for_completion_in, open_readonly_store};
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
use telar_core::case::CasePhase;
use telar_core::trail::TrailStore;
use telar_powers::process::ExitCode;
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{InstanceVocab, case_title};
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

type TitleTemplates = BTreeMap<String, BTreeMap<String, String>>;
type TemplatesAndFields = (TitleTemplates, BTreeSet<String>);

pub fn try_complete() -> bool {
    let cwd = env::current_dir().ok();
    CompleteEnv::with_factory(Cli::command)
        .try_complete(env::args_os(), cwd.as_deref())
        .unwrap_or(false)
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
        let raw = match arg.completes.as_ref() {
            Some(ViewCompletes::Kind(kind)) => complete_kind(kind),
            Some(ViewCompletes::Values(values)) => {
                values.iter().map(CompletionCandidate::new).collect()
            }
            None => Vec::new(),
        };
        filter_prefix(raw, prefix)
    }
}

fn complete_kind(kind: &str) -> Vec<CompletionCandidate> {
    match kind {
        "case" => cases(),
        "seat" => seats(),
        "role" => roles(),
        "fact" => facts(),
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

pub(super) fn cases() -> Vec<CompletionCandidate> {
    let prefix = current_token_prefix();
    cases_with_prefix(&prefix)
}

fn cases_with_prefix(prefix: &str) -> Vec<CompletionCandidate> {
    let cli_env = completion_env();
    let Ok(ctx) = Context::resolve(&cli_env) else {
        return Vec::new();
    };
    if cli_env.telar_seat.is_some() {
        return scoped_cases(&ctx, &cli_env);
    }
    let Ok(home) = ctx.home(&cli_env) else {
        return Vec::new();
    };
    fast_cases(&home, prefix).unwrap_or_default()
}

fn current_token_prefix() -> String {
    let words = completion_words();
    let Some(last) = words.last() else {
        return String::new();
    };
    if let Some((_, val)) = last.split_once('=')
        && last.starts_with('-')
    {
        return val.to_owned();
    }
    if last.starts_with('-') {
        return String::new();
    }
    last.clone()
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
    if let Some(store) = open_completion_store() {
        for field in fast_vocab(&store).fields {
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
    open_completion_store().map_or_else(Vec::new, |store| {
        fast_vocab(&store)
            .protocols
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn states() -> Vec<CompletionCandidate> {
    open_completion_store().map_or_else(Vec::new, |store| {
        fast_vocab(&store)
            .states
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn roles() -> Vec<CompletionCandidate> {
    open_completion_store().map_or_else(Vec::new, |store| {
        fast_vocab(&store)
            .roles
            .into_iter()
            .map(CompletionCandidate::new)
            .collect()
    })
}

pub(super) fn seats() -> Vec<CompletionCandidate> {
    let Some(store) = open_completion_store() else {
        return Vec::new();
    };
    fast_seats(&store).unwrap_or_default()
}

pub(super) fn waiting_on() -> Vec<CompletionCandidate> {
    let mut out = vec![CompletionCandidate::new("me").help(Some("current seat".into()))];
    out.extend(roles());
    out.extend(seats());
    out
}

fn facts() -> Vec<CompletionCandidate> {
    let Some(store) = open_completion_store() else {
        return Vec::new();
    };
    let sql = "SELECT id, kind FROM facts ORDER BY seq DESC LIMIT 200";
    let Ok(rows) = store.select_rows(sql, &Map::new(), &[], &mut || Ok(Vec::new())) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?.to_owned();
            let kind = row.get("kind").and_then(Value::as_str).unwrap_or_default();
            Some(CompletionCandidate::new(id).help(Some(kind.to_owned().into())))
        })
        .collect()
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

fn open_completion_store() -> Option<SqliteTrailStore> {
    let cli_env = completion_env();
    let ctx = Context::resolve(&cli_env).ok()?;
    let home = ctx.home(&cli_env).ok()?;
    open_readonly_store(&home).ok()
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

fn scoped_cases(ctx: &Context, cli_env: &CliEnv) -> Vec<CompletionCandidate> {
    let Ok(loaded) = load_context(ctx, cli_env) else {
        return Vec::new();
    };
    let mut items: Vec<(bool, String, String)> = loaded
        .world
        .cases()
        .values()
        .filter(|snap| {
            loaded
                .visible
                .as_ref()
                .is_none_or(|vis| vis.contains(snap.id()))
        })
        .map(|snap| {
            let open = snap.phase() == CasePhase::Open;
            let (title, _) = case_title(&loaded.world, snap);
            (open, snap.id().as_str().to_owned(), collapse_line(&title))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    items
        .into_iter()
        .map(|(_, id, title)| CompletionCandidate::new(id).help(Some(title.into())))
        .collect()
}

fn fast_vocab(store: &SqliteTrailStore) -> InstanceVocab {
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

struct FastCase {
    protocol: String,
    parent: Option<String>,
    spec_version: String,
    title: Option<String>,
    raw_data: Option<String>,
    overrides: BTreeMap<String, String>,
}

fn query_rows(
    store: &SqliteTrailStore,
    sql: &str,
    params: &Map<String, Value>,
) -> Vec<Map<String, Value>> {
    store
        .select_rows(sql, params, &[], &mut || Ok(Vec::new()))
        .unwrap_or_default()
}

fn fast_cases(home: &InstallationHome, prefix: &str) -> Option<Vec<CompletionCandidate>> {
    let store = open_readonly_store(home).ok()?;
    let (mut map, ids, mut svs) = read_opened_cases(&store, prefix)?;
    if ids.is_empty() {
        return Some(Vec::new());
    }
    apply_case_moves(&store, &ids, &mut svs, &mut map);
    let (templates, title_fields) = load_title_templates_for(&store, &svs);
    let closed = read_closed_cases_for(&store, &ids);
    let data_ids: Vec<String> = if ids.len() <= 50 {
        ids
    } else {
        ids.into_iter().filter(|id| !closed.contains(id)).collect()
    };
    apply_title_data_for(&store, &data_ids, &title_fields, &mut map);
    let mut rows: Vec<(bool, String, String)> = map
        .into_iter()
        .map(|(id, item)| {
            let open = !closed.contains(&id);
            let title = render_fast_title(&templates, &item);
            (open, id, collapse_line(&title))
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Some(
        rows.into_iter()
            .map(|(_, id, title)| CompletionCandidate::new(id).help(Some(title.into())))
            .collect(),
    )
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

type OpenedCases = (BTreeMap<String, FastCase>, Vec<String>, BTreeSet<String>);

fn row_str(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn read_opened_cases(store: &SqliteTrailStore, prefix: &str) -> Option<OpenedCases> {
    let mut params = Map::new();
    let sql = if !prefix.is_empty()
        && let Some(hi) = prefix_upper_bound(prefix)
    {
        params.insert("lo".to_owned(), Value::String(prefix.to_owned()));
        params.insert("hi".to_owned(), Value::String(hi));
        "SELECT case_id, spec_version, json_extract(payload, '$.protocol') AS protocol, json_extract(payload, '$.parent') AS parent, json_extract(payload, '$.data.\"title\"') AS title, json_extract(payload, '$.data') AS data FROM facts WHERE case_id >= :lo AND case_id < :hi AND +kind = 'case-opened' LIMIT 200"
    } else {
        "SELECT case_id, spec_version, json_extract(payload, '$.protocol') AS protocol, json_extract(payload, '$.parent') AS parent, json_extract(payload, '$.data.\"title\"') AS title, json_extract(payload, '$.data') AS data FROM facts WHERE kind = 'case-opened' ORDER BY seq DESC LIMIT 200"
    };
    let rows = store
        .select_rows(sql, &params, &[], &mut || Ok(Vec::new()))
        .ok()?;
    let (mut map, mut ids, mut svs) = (
        BTreeMap::new(),
        Vec::with_capacity(rows.len()),
        BTreeSet::new(),
    );
    for row in rows {
        let Some(id) = row_str(&row, "case_id") else {
            continue;
        };
        let sv = row_str(&row, "spec_version").unwrap_or_default();
        if !sv.is_empty() {
            svs.insert(sv.clone());
        }
        ids.push(id.clone());
        map.insert(
            id,
            FastCase {
                protocol: row_str(&row, "protocol").unwrap_or_default(),
                parent: row_str(&row, "parent"),
                spec_version: sv,
                title: row.get("title").and_then(scalar_to_text),
                raw_data: row_str(&row, "data"),
                overrides: BTreeMap::new(),
            },
        );
    }
    Some((map, ids, svs))
}

fn apply_case_moves(
    store: &SqliteTrailStore,
    ids: &[String],
    svs: &mut BTreeSet<String>,
    map: &mut BTreeMap<String, FastCase>,
) {
    let mut params = Map::new();
    let ph = bind_list("id", ids, &mut params);
    let sql = format!(
        "SELECT case_id, json_extract(payload, '$.to') AS to_sv, json_extract(payload, '$.upcast.data') AS udata FROM facts WHERE case_id IN ({ph}) AND +kind = 'case-moved' ORDER BY case_id ASC, seq ASC"
    );
    for row in query_rows(store, &sql, &params) {
        let Some(id) = row.get("case_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(entry) = map.get_mut(id) else {
            continue;
        };
        if let Some(to_sv) = row.get("to_sv").and_then(Value::as_str) {
            svs.insert(to_sv.to_owned());
            to_sv.clone_into(&mut entry.spec_version);
        }
        if let Some(raw) = row.get("udata").and_then(Value::as_str) {
            merge_json_scalars(raw, &mut entry.overrides);
        }
    }
}

fn load_title_templates_for(
    store: &SqliteTrailStore,
    svs: &BTreeSet<String>,
) -> TemplatesAndFields {
    let mut templates = TitleTemplates::new();
    let mut fields = BTreeSet::from(["title".to_owned()]);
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
        let Some(hash) = row.get("h").and_then(Value::as_str) else {
            continue;
        };
        let Some(proto) = row.get("proto").and_then(Value::as_str) else {
            continue;
        };
        let Some(tpl) = row.get("title").and_then(Value::as_str) else {
            continue;
        };
        let mut rest = tpl;
        while let Some((_, after)) = rest.split_once("{{") {
            let Some((inside, tail)) = after.split_once("}}") else {
                break;
            };
            let root = inside.split('.').next().unwrap_or_default().trim();
            if !root.is_empty() {
                fields.insert(root.to_owned());
            }
            rest = tail;
        }
        templates
            .entry(hash.to_owned())
            .or_default()
            .insert(proto.to_owned(), tpl.to_owned());
    }
    (templates, fields)
}

fn apply_title_data_for(
    store: &SqliteTrailStore,
    ids: &[String],
    title_fields: &BTreeSet<String>,
    map: &mut BTreeMap<String, FastCase>,
) {
    if ids.is_empty() || title_fields.is_empty() {
        return;
    }
    let fields: Vec<String> = title_fields.iter().cloned().collect();
    let mut params = Map::new();
    let id_ph = bind_list("id", ids, &mut params);
    let field_ph = bind_list("f", &fields, &mut params);
    let sql = format!(
        "SELECT case_id, json_extract(payload, '$.field') AS field, json_extract(payload, '$.mode') AS mode, json_extract(payload, '$.value') AS val FROM facts WHERE case_id IN ({id_ph}) AND +kind = 'case-data-recorded' AND json_extract(payload, '$.field') IN ({field_ph}) ORDER BY case_id ASC, seq ASC"
    );
    for row in query_rows(store, &sql, &params) {
        let Some(id) = row.get("case_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(field) = row.get("field").and_then(Value::as_str) else {
            continue;
        };
        if row.get("mode").and_then(Value::as_str) == Some("append") {
            continue;
        }
        if let Some(entry) = map.get_mut(id)
            && let Some(text) = row.get("val").and_then(scalar_to_text)
        {
            entry.overrides.insert(field.to_owned(), text);
        }
    }
}

fn read_closed_cases_for(store: &SqliteTrailStore, ids: &[String]) -> BTreeSet<String> {
    let mut params = Map::new();
    let ph = bind_list("id", ids, &mut params);
    let sql = format!(
        "SELECT DISTINCT case_id FROM facts WHERE case_id IN ({ph}) AND +kind IN ('case-closed', 'case-cancelled')"
    );
    query_rows(store, &sql, &params)
        .into_iter()
        .filter_map(|row| row.get("case_id")?.as_str().map(ToOwned::to_owned))
        .collect()
}

fn scalar_to_text(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn render_fast_title(templates: &TitleTemplates, item: &FastCase) -> String {
    let title = item.overrides.get("title").or(item.title.as_ref());
    if let Some(tpl) = templates
        .get(&item.spec_version)
        .and_then(|protos| protos.get(&item.protocol))
    {
        if tpl == "{{title}}"
            && let Some(t) = title
            && !t.trim().is_empty()
        {
            return t.clone();
        }
        let data = resolve_case_data(item);
        let rendered = render_template_lenient(tpl, &data);
        if !rendered.trim().is_empty() {
            return rendered;
        }
    }
    if let Some(t) = title
        && !t.trim().is_empty()
    {
        return t.clone();
    }
    item.parent.as_ref().map_or_else(
        || item.protocol.clone(),
        |parent| format!("{} of {parent}", item.protocol),
    )
}

fn merge_json_scalars(raw: &str, out: &mut BTreeMap<String, String>) {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    for (k, v) in obj {
        if let Some(text) = scalar_to_text(&v) {
            out.insert(k, text);
        }
    }
}

fn resolve_case_data(item: &FastCase) -> BTreeMap<String, String> {
    let mut data = BTreeMap::new();
    if let Some(raw) = &item.raw_data {
        merge_json_scalars(raw, &mut data);
    }
    if let Some(title) = &item.title {
        data.insert("title".to_owned(), title.clone());
    }
    for (k, v) in &item.overrides {
        data.insert(k.clone(), v.clone());
    }
    data
}

fn render_template_lenient(tpl: &str, data: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some((before, after_open)) = rest.split_once("{{") {
        out.push_str(before);
        let Some((key, after_close)) = after_open.split_once("}}") else {
            out.push_str("{{");
            out.push_str(after_open);
            return out;
        };
        if let Some(val) = data.get(key.trim()) {
            out.push_str(val);
        } else {
            out.push_str("{{");
            out.push_str(key);
            out.push_str("}}");
        }
        rest = after_close;
    }
    out.push_str(rest);
    out
}

fn fast_seats(store: &SqliteTrailStore) -> Option<Vec<CompletionCandidate>> {
    let bound_sql = "SELECT json_extract(payload, '$.seat_id') AS sid, json_extract(payload, '$.role') AS role FROM facts WHERE kind = 'seat-bound' ORDER BY seq ASC";
    let bound = store
        .select_rows(bound_sql, &Map::new(), &[], &mut || Ok(Vec::new()))
        .ok()?;
    let closed_sql =
        "SELECT json_extract(payload, '$.seat_id') AS sid FROM facts WHERE kind = 'seat-closed'";
    let closed: BTreeSet<String> = store
        .select_rows(closed_sql, &Map::new(), &[], &mut || Ok(Vec::new()))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("sid")?.as_str().map(ToOwned::to_owned))
        .collect();
    let mut rows: Vec<(bool, String, String)> = bound
        .into_iter()
        .filter_map(|row| {
            let sid = row.get("sid")?.as_str()?.to_owned();
            let role = row
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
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
