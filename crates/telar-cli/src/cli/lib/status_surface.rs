use super::Streams;
use super::args::Format;
use super::case_view::now;
use super::config::parse_surfaces;
use super::configuration::installation_call_with;
use super::home::{CliEnv, RegisteredEntry, RegisteredInstance, Terminal};
use super::installation::{evaluate_locked_installation_in, installation_error};
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::release::CachePolicy;
use super::status_entries::resolve_entries;
use super::status_view::{CheckMode, InspectOpts, SinceCounts, StatusScope, inspect_instance};
use super::watch::{
    StateWatch, WatchEnv, WatchFlow, WatchFrame, WatchMode, WatchSource, WatchTarget, open_watcher,
    run_loop_with,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::io::{self, Write};
use telar_core::case::Refusal;
use telar_core::protocol::data_map_to_value;
use telar_core::seat::SeatId;
use telar_core::world::TimestampMs;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_view::build::{StatusInputs, iso, status};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum InboxItem {
    YourTurn(CaseRow),
    Stuck(CaseRow),
    Held(CaseRow),
    Ask(AskRow),
}

#[derive(Debug, Deserialize, Serialize)]
struct CaseRow {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    case: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    instance: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    state: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    title: Option<String>,
    roles: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    question: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    surface: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct AskRow {
    instance: String,
    id: String,
    seat: String,
    roles: Vec<String>,
    question: String,
    asked_at_ms: i64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    cases: Option<Vec<String>>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

const ONE_INSTANCE_FIX: &str = "Pass -i <instance>, run telar use <instance>, or register this directory's instance with telar check.";

pub(super) struct SurfaceCmd {
    pub surface: String,
    pub watch: WatchMode,
}

pub(super) fn status_needs_host() -> Refusal {
    cli_refusal(
        "STATUS_NEEDS_HOST",
        "the host view shows every case, and a seat sees only its own view",
        "Run telar show for this seat's view, or telar status without TELAR_SEAT.",
    )
}

pub(super) fn cmd_status_surface<O: Write, E: Write>(
    cmd: &SurfaceCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let surface = cmd.surface.as_str();
    let reg = match resolve_one(cli_env) {
        Ok(reg) => reg,
        Err(refusal) => return streams.refused(&escaped(&refusal)),
    };
    if cmd.watch == WatchMode::Once {
        return match inbox_frame(&reg, surface, streams.err) {
            Ok(frame) => {
                streams.out.write_all(&frame.output)?;
                Ok(ExitCode::SUCCESS)
            }
            Err(refusal) => streams.refused(&refusal),
        };
    }
    let target = WatchTarget {
        home: &reg.home,
        state: StateWatch::FullTrees,
    };
    let watcher = match open_watcher(&[target]) {
        Ok(watcher) => watcher,
        Err(refusal) => {
            let missing = matches!(reg.home.probe_trail(), Ok(false));
            let refusal = if missing {
                no_trail(&reg.home.name)
            } else {
                refusal
            };
            return streams.refused(&escaped(&refusal));
        }
    };
    watch_loop(watcher, (&reg, surface), &cli_env.terminal, streams)
}

pub fn watch_status_surface_with_source<S: WatchSource, O: Write, E: Write>(
    (env, surface): (WatchEnv, &str),
    source: S,
    out: &mut O,
    err: &mut E,
) -> io::Result<ExitCode> {
    let cli_env = env.into_cli_env();
    let mut streams = Streams::new(out, err, Format::Text);
    let reg = match resolve_one(&cli_env) {
        Ok(reg) => reg,
        Err(refusal) => return streams.refused(&escaped(&refusal)),
    };
    watch_loop(
        Some(source),
        (&reg, surface),
        &cli_env.terminal,
        &mut streams,
    )
}

fn watch_loop<S: WatchSource, O: Write, E: Write>(
    source: Option<S>,
    (reg, surface): (&RegisteredInstance, &str),
    terminal: &Terminal,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    run_loop_with(
        source.map(EscapedSource),
        Format::Text,
        terminal,
        streams,
        |err| Ok(inbox_frame(reg, surface, err)),
    )
}

struct EscapedSource<S>(S);

impl<S: WatchSource> WatchSource for EscapedSource<S> {
    fn wait_change(&mut self) -> Result<bool, Refusal> {
        self.0.wait_change().map_err(|refusal| escaped(&refusal))
    }

    fn trail_seq(&mut self) -> Vec<Option<u64>> {
        self.0.trail_seq()
    }
}

fn no_trail(name: &str) -> Refusal {
    cli_refusal(
        "NO_TRAIL",
        format!("instance {name} has no trail on this machine"),
        "Run telar host first to create the installation trail.",
    )
}

fn resolve_one(cli_env: &CliEnv) -> Result<RegisteredInstance, Refusal> {
    let no_instance = |message: String| cli_refusal("NO_INSTANCE", message, ONE_INSTANCE_FIX);
    let mut entries = resolve_entries(StatusScope::Single, cli_env).map_err(|refusal| {
        if refusal.code() == "NO_INSTANCE" && refusal.fix().contains("--all") {
            no_instance(refusal.message().to_owned())
        } else {
            refusal
        }
    })?;
    match (entries.pop(), entries.is_empty()) {
        (Some(RegisteredEntry::Valid(reg)), true) => Ok(reg),
        (Some(RegisteredEntry::Invalid { home, error }), true) => Err(cli_refusal(
            "INVALID_REGISTRATION",
            format!("{}: {error}", home.name),
            "Fix host.json for this instance, or run telar check in its configuration directory.",
        )),
        (Some(_) | None, _) => Err(no_instance(String::from(
            "status --surface needs exactly one instance",
        ))),
    }
}

fn inbox_frame(
    reg: &RegisteredInstance,
    surface: &str,
    err: &mut impl Write,
) -> Result<WatchFrame, Refusal> {
    let items = read_inbox(reg, surface, err).map_err(|r| escaped(&r))?;
    let key = serde_json::to_string(&items).map_err(|e| invalid_surface(&e.to_string()))?;
    let output = render(&reg.home.name, surface, &items).into_bytes();
    Ok(WatchFrame {
        key,
        output,
        flow: WatchFlow::Continue,
    })
}

fn read_inbox(
    reg: &RegisteredInstance,
    surface: &str,
    err: &mut impl Write,
) -> Result<Vec<InboxItem>, Refusal> {
    let name = reg.home.name.as_str();
    let opts = InspectOpts {
        carried: None,
        cutoff: None,
        check_mode: CheckMode::Normal,
        now: now(),
        require_trail: true,
    };
    let instance = inspect_instance(reg, opts, &mut SinceCounts::default(), err);
    let doc = status(&StatusInputs {
        multi_instance: false,
        instances: vec![instance],
        since: None,
        now: opts.now,
    });
    if let Some(error) = doc.instances.iter().find_map(|i| i.error.as_ref()) {
        if error.code == "NO_TRAIL" {
            return Err(no_trail(name));
        }
        return Err(cli_refusal(
            "INSTANCE_ERROR",
            format!("{name}: {}: {}", error.code, error.message),
            "Run telar status for this instance and fix the error it shows.",
        ));
    }
    let status = serde_json::to_value(&doc).map_err(|e| invalid_surface(&e.to_string()))?;
    let raw = call_inbox(reg, surface, &status)?;
    decode_items(raw, name)
}

fn call_inbox(reg: &RegisteredInstance, surface: &str, status: &Value) -> Result<Value, Refusal> {
    let (evaluated, (_, module)) =
        evaluate_locked_installation_in(&reg.config_dir, CachePolicy::ReadOnly)?;
    let config_name = evaluated.value.get("name").and_then(|n| n.as_str());
    if config_name != Some(reg.home.name.as_str()) {
        return Err(installation_error(format!(
            "telar.config.ts names {}, not instance {}",
            config_name.unwrap_or_default(),
            reg.home.name
        )));
    }
    let surfaces = parse_surfaces(evaluated.value.get("surfaces"))
        .map_err(|m| invalid_surface(m.strip_prefix("INVALID_SURFACE: ").unwrap_or(&m)))?;
    let cfg = surfaces
        .get(surface)
        .map_or_else(|| json!({}), data_map_to_value);
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| installation_error(e.to_string()))?;
    admit_surface(&mut transport, surface, &cfg)?;
    let args = json!({ "surface": surface, "cfg": cfg, "status": status });
    plugin_call(&mut transport, "surface:inbox", args)
}

fn plugin_call(transport: &mut JsTransport, point: &str, args: Value) -> Result<Value, Refusal> {
    installation_call_with(transport, point, args).map_err(installation_error)
}

fn admit_surface(transport: &mut JsTransport, surface: &str, cfg: &Value) -> Result<(), Refusal> {
    let declared = plugin_call(transport, "install:surfaces", json!({}))?;
    let ids: Vec<String> = serde_json::from_value(declared)
        .map_err(|e| installation_error(format!("install:surfaces: {e}")))?;
    if !ids.iter().any(|id| id == surface) {
        return Err(cli_refusal(
            "UNKNOWN_SURFACE",
            format!("the installation declares no surface {surface:?}"),
            format!("Pass one of: {}.", ids.join(", ")),
        ));
    }
    let admit_args = json!({ "surface": surface, "cfg": cfg });
    let admitted = plugin_call(transport, "install:surface-admit", admit_args)?;
    if admitted.get("ok") == Some(&Value::Bool(true))
        && admitted.get("surface").and_then(Value::as_str) == Some(surface)
    {
        return Ok(());
    }
    let issues = admitted.get("issues").unwrap_or(&admitted);
    Err(invalid_surface(&format!("surfaces.{surface}: {issues}")))
}

fn decode_items(raw: Value, instance: &str) -> Result<Vec<InboxItem>, Refusal> {
    let items: Vec<InboxItem> =
        serde_json::from_value(raw).map_err(|e| invalid_surface(&format!("surface:inbox: {e}")))?;
    for (idx, item) in items.iter().enumerate() {
        check_item(item, instance)
            .map_err(|problem| invalid_surface(&format!("surface:inbox[{idx}]: {problem}")))?;
    }
    Ok(items)
}

fn check_item(item: &InboxItem, instance: &str) -> Result<(), String> {
    let named = |field: &str, value: &str| {
        if value.trim().is_empty() {
            Err(format!("{field} must not be empty"))
        } else {
            Ok(())
        }
    };
    let foreign = |other: &str| format!("names instance {other:?}, not {instance:?}");
    match item {
        InboxItem::YourTurn(row) | InboxItem::Stuck(row) | InboxItem::Held(row) => {
            if let Some(other) = row.instance.as_deref().filter(|o| *o != instance) {
                return Err(foreign(other));
            }
            row.roles.iter().try_for_each(|r| named("roles[]", r))
        }
        InboxItem::Ask(ask) => {
            if ask.instance != instance {
                return Err(foreign(&ask.instance));
            }
            let digits = ask.id.strip_prefix("f-").unwrap_or_default();
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("id {:?} is not a question id", ask.id));
            }
            SeatId::new(&ask.seat).map_err(|e| format!("seat: {e}"))?;
            named("question", &ask.question)?;
            if ask.roles.is_empty() {
                return Err(String::from("roles must name the asking role"));
            }
            ask.roles.iter().try_for_each(|r| named("roles[]", r))?;
            ask.cases
                .iter()
                .flatten()
                .try_for_each(|c| named("cases[]", c))
        }
    }
}

fn render(instance: &str, surface: &str, items: &[InboxItem]) -> String {
    let mut out = format!("{} inbox · {}\n", visible(instance), visible(surface));
    if items.is_empty() {
        out.push_str("  Inbox empty\n");
    }
    for item in items {
        let fields = match item {
            InboxItem::Ask(ask) => ask_fields(ask),
            InboxItem::YourTurn(row) => case_fields("yourTurn", row),
            InboxItem::Stuck(row) => case_fields("stuck", row),
            InboxItem::Held(row) => case_fields("held", row),
        };
        let line: Vec<String> = fields.iter().map(|f| visible(f)).collect();
        out.push_str("  ");
        out.push_str(&line.join("  "));
        out.push('\n');
    }
    out
}

fn ask_fields(ask: &AskRow) -> Vec<String> {
    let mut fields = vec![
        ask.id.clone(),
        String::from("ask"),
        ask.roles.join(","),
        format!("{}/{}", ask.instance, ask.seat),
        ask.question.clone(),
        format!("asked {}", iso(TimestampMs::new(ask.asked_at_ms))),
    ];
    if let Some(cases) = ask.cases.as_ref().filter(|c| !c.is_empty()) {
        fields.push(format!("cases {}", cases.join(",")));
    }
    fields
}

fn case_fields(kind: &str, row: &CaseRow) -> Vec<String> {
    let roles = if row.roles.is_empty() {
        String::from("-")
    } else {
        row.roles.join(",")
    };
    let held_on = row.surface.as_ref().map(|s| format!("on {s}"));
    [Some(kind.to_owned()), Some(roles), row.case.clone()]
        .into_iter()
        .chain([row.state.clone(), row.title.clone(), row.question.clone()])
        .chain([held_on])
        .flatten()
        .collect()
}

fn visible(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

fn escaped(refusal: &Refusal) -> Refusal {
    Refusal::new(
        refusal.code(),
        visible(refusal.message()),
        visible(refusal.fix()),
        refusal.guide().map(visible),
    )
}

fn invalid_surface(message: &str) -> Refusal {
    cli_refusal(
        "INVALID_SURFACE",
        message,
        "Fix the surface in the installation or its cfg in telar.config.ts, then run telar check.",
    )
}
