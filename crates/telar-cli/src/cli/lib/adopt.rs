use super::Streams;
use super::configuration::{admit_spec, installation_call};
use super::context::Context;
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_from};
use super::home::{CliEnv, InstallationHome};
use super::installation::{evaluate_locked_config_in, verified_installation_in};
use super::js_transport::JsTransport;
use super::plugins::InstallationSource;
use super::refusal::{cli_refusal, render_refusal};
use super::seam_ids::admit_seam_ids;
use super::seat_identity::{is_manual_holder, parse_seat_for_context};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::case::{AdoptionPlan, Refusal};
use telar_core::protocol::{
    CasesSpec, ExactJson, InstallationSpec, RoleName, RosterHash, StoredInstallationSpec,
};
use telar_core::seat::SeatId;
use telar_core::trail::Entry;
use telar_core::world::SendGate;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::plugin::StdioSendGate;
use telar_std::host::SeatAddress;

type OptionalSendGate = Option<Box<dyn SendGate>>;

pub(super) fn parse_adopt_args(rest: &[String]) -> Result<Option<String>, String> {
    match rest {
        [] => Ok(None),
        [flag, seat] if flag == "--seat" => Ok(Some(seat.clone())),
        _ => Err(String::from("usage: telar adopt [--seat <seat>]")),
    }
}

pub(super) fn cmd_adopt<O: Write, E: Write>(
    context: &Context,
    dir: &Path,
    explicit_seat: Option<&str>,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match run_adopt((context, dir), explicit_seat, cli_env, streams.err) {
        Ok(rendered) => {
            writeln!(streams.out, "{rendered}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

fn run_adopt(
    (context, dir): (&Context, &Path),
    explicit_seat: Option<&str>,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, Refusal> {
    let explicit = explicit_seat
        .map(|raw| {
            parse_seat_for_context(raw, context).map_err(|msg| {
                cli_refusal(
                    "INVALID_SEAT",
                    msg,
                    "Pass --seat <seat> or --seat <instance>/<seat>.",
                )
            })
        })
        .transpose()?;
    let evaluated = evaluate_locked_config_in(dir)?;
    let name = config_name(&evaluated.value)?;
    let spec = load_candidate_spec(dir, &evaluated.value)?;
    admit_seam_ids(&spec)?;
    let home = InstallationHome::resolve(&name, cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "check XDG directories and configuration"))?;
    let data = home
        .share_files()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "check installation home permissions"))?;
    if !data
        .exists("trail.sqlite")
        .map_err(|e| cli_refusal("TRAIL_ERROR", e.to_string(), "check trail.sqlite"))?
    {
        return Err(cli_refusal(
            "TRAIL_NOT_FOUND",
            format!("no trail found for installation {name:?}"),
            "run telar host to create the trail before adopting a new spec",
        ));
    }
    let trail = home
        .trail_path_str()
        .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "check installation home path"))?;
    let mut opened = open_trail_from(&trail, TrailMode::ReadWrite, InstallationSource::Dir(dir))
        .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "check trail.sqlite and telar.lock"))?;
    let named = explicit.as_ref().or_else(|| context.seat());
    let result = adopt_on_trail(&mut opened, spec, named);
    drop(close_plugins(&opened.plugins, err));
    result
}

fn adopt_on_trail(
    opened: &mut OpenedTrail,
    spec: InstallationSpec,
    named: Option<&SeatAddress>,
) -> Result<String, Refusal> {
    let seat = resolve_governing_seat(opened, &spec, named)?;
    let plan = opened
        .engine
        .plan_adoption(&spec, &seat)
        .map_err(|e| e.to_refusal())?;
    let gate = build_adopt_gate(opened, &spec)?;
    let entries = opened
        .engine
        .adopt_spec(spec, &seat, gate)
        .map_err(|e| e.to_refusal())?;
    opened
        .commit()
        .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "retry telar adopt"))?;
    Ok(render_adoption(&plan, &seat, entries.first()))
}

fn build_adopt_gate(
    opened: &OpenedTrail,
    spec: &InstallationSpec,
) -> Result<OptionalSendGate, Refusal> {
    if spec.cases().hooks().send == opened.engine.cases_spec().hooks().send {
        return Ok(None);
    }
    match spec.cases().hooks().send.clone() {
        None => Ok(None),
        Some(hook) => {
            let gate = StdioSendGate::from_host(hook, Rc::clone(&opened.plugins)).map_err(|e| {
                cli_refusal(
                    "PLUGIN_REQUIRED",
                    e.to_string(),
                    "provide a locked installation plugin that fills hooks.send",
                )
            })?;
            Ok(Some(Box::new(gate)))
        }
    }
}

fn governing_roles_label(cases: &CasesSpec) -> String {
    let class = cases.governed_by();
    let Some(decl) = cases.classes().get(class) else {
        return class.as_str().to_owned();
    };
    let roles: Vec<&str> = decl.authorized_roles.iter().map(RoleName::as_str).collect();
    if roles.is_empty() {
        class.as_str().to_owned()
    } else {
        roles.join(", ")
    }
}

fn resolve_governing_seat(
    opened: &OpenedTrail,
    spec: &InstallationSpec,
    named: Option<&SeatAddress>,
) -> Result<SeatId, Refusal> {
    if let Some(address) = named {
        return SeatId::new(&address.seat).map_err(|e| {
            cli_refusal(
                "INVALID_SEAT",
                e.to_string(),
                "pass --seat <seat> or set TELAR_SEAT=<instance>/<seat>",
            )
        });
    }
    let eligible = opened.engine.adopting_seats(spec);
    let manual: Vec<SeatId> = eligible
        .iter()
        .filter(|sid| {
            opened
                .engine
                .seats()
                .get(*sid)
                .is_some_and(|seat| is_manual_holder(seat.holder()))
        })
        .cloned()
        .collect();
    let candidates = if manual.is_empty() { eligible } else { manual };
    match candidates.as_slice() {
        [one] => Ok(one.clone()),
        [] => {
            let class = opened.engine.cases_spec().governed_by();
            let roles = governing_roles_label(opened.engine.cases_spec());
            Err(cli_refusal(
                "ADOPTION_REFUSED",
                format!("no active governing-class seat (class {class}) found on the trail"),
                format!(
                    "run telar host --once on the currently adopted version so the host binds an active governing seat ({roles}, bound by \"all\"), then run telar adopt"
                ),
            ))
        }
        many => {
            let ids: Vec<&str> = many.iter().map(SeatId::as_str).collect();
            Err(cli_refusal(
                "ADOPTION_REFUSED",
                format!(
                    "multiple active governing-class seats exist on the trail: {}",
                    ids.join(", ")
                ),
                "pass --seat <seat> or set TELAR_SEAT=<instance>/<seat> to choose the adopting seat",
            ))
        }
    }
}

fn config_name(raw: &ExactJson) -> Result<String, Refusal> {
    raw.get("name")
        .and_then(ExactJson::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            cli_refusal(
                "INVALID_CONFIG",
                String::from("configuration must export a non-empty string name"),
                "fix telar.config.ts and run telar check",
            )
        })
}

fn load_candidate_spec(dir: &Path, raw: &ExactJson) -> Result<InstallationSpec, Refusal> {
    if let Some(spec_raw) = raw.get("spec").cloned() {
        return StoredInstallationSpec::from_exact(spec_raw)
            .admit()
            .map_err(|problems| {
                let detail = problems
                    .into_iter()
                    .map(|p| format!("{}: {}", p.path, p.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                cli_refusal("INVALID_SPEC", detail, "fix the spec and run telar check")
            });
    }
    let Some((_, module)) = verified_installation_in(dir)? else {
        return Err(cli_refusal(
            "INVALID_CONFIG",
            String::from("configuration exports neither spec nor an installation module"),
            "import an installation in telar.config.ts and run telar check",
        ));
    };
    let config: Value = serde_json::from_str(&raw.to_json_string())
        .map_err(|e| cli_refusal("INVALID_CONFIG", e.to_string(), "fix telar.config.ts"))?;
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| cli_refusal("INSTALLATION_ERROR", e.to_string(), "run telar check"))?;
    let raw_spec = installation_call(&mut transport, "install:spec", &config).map_err(|e| {
        cli_refusal(
            "INVALID_SPEC",
            e,
            "fix the installation and run telar check",
        )
    })?;
    admit_spec(&raw_spec).map_err(|e| {
        cli_refusal(
            "INVALID_SPEC",
            e,
            "fix the installation and run telar check",
        )
    })
}

fn render_adoption(plan: &AdoptionPlan, seat: &SeatId, entry: Option<&Entry>) -> String {
    let mut open = Map::new();
    for (hash, count) in &plan.open_by_version {
        open.insert(hash.as_str().to_owned(), json!(count));
    }
    let mut body = json!({
        "previousCasesHash": plan.previous.as_str(),
        "casesHash": plan.next.as_str(),
        "previousRosterHash": plan.previous_roster.as_ref().map(RosterHash::as_str),
        "rosterHash": plan.roster.as_str(),
        "previousRulesHash": plan.previous_rules.as_str(),
        "rulesHash": plan.rules.as_str(),
        "openCasesByVersion": Value::Object(open),
        "migration": Value::Null,
        "class": plan.class.as_str(),
        "seat": seat.as_str(),
        "adopted": entry.is_some(),
    });
    if let (Some(map), Some(recorded)) = (body.as_object_mut(), entry) {
        map.insert(String::from("factId"), json!(recorded.id().as_str()));
        if let Some(seq) = recorded.seq() {
            map.insert(String::from("seq"), json!(seq.as_u64()));
        }
    }
    body.to_string()
}
