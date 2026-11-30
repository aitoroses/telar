use super::Streams;
use super::configuration::{admit_spec, installation_call};
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_from};
use super::home::{CliEnv, InstallationHome};
use super::installation::{evaluate_locked_config, verified_installation};
use super::js_transport::JsTransport;
use super::plugins::InstallationSource;
use super::refusal::{cli_refusal, render_refusal};
use super::seam_ids::admit_seam_ids;
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::rc::Rc;
use telar_core::case::{AdoptionPlan, Refusal};
use telar_core::protocol::{ExactJson, InstallationSpec, RosterHash, StoredInstallationSpec};
use telar_core::seat::SeatId;
use telar_core::trail::Entry;
use telar_core::world::SendGate;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::plugin::StdioSendGate;

type OptionalSendGate = Option<Box<dyn SendGate>>;

pub(super) fn parse_adopt_args(rest: &[String]) -> Result<(), String> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(String::from("usage: telar adopt"))
    }
}

pub(super) fn cmd_adopt<O: Write, E: Write>(
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match run_adopt(cli_env, streams.err) {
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

fn run_adopt(cli_env: &CliEnv, err: &mut impl Write) -> Result<String, Refusal> {
    let evaluated = evaluate_locked_config()?;
    let name = config_name(&evaluated.value)?;
    let spec = load_candidate_spec(&evaluated.value)?;
    admit_seam_ids(&spec)?;
    let home = InstallationHome::resolve(&name, cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "check XDG directories and configuration"))?;
    let data = home
        .data_files()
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
    let mut opened = open_trail_from(&trail, TrailMode::ReadWrite, InstallationSource::Cwd)
        .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "check trail.sqlite and telar.lock"))?;
    let result = adopt_on_trail(&mut opened, &name, spec, cli_env);
    drop(close_plugins(&opened.plugins, err));
    result
}

fn adopt_on_trail(
    opened: &mut OpenedTrail,
    name: &str,
    spec: InstallationSpec,
    cli_env: &CliEnv,
) -> Result<String, Refusal> {
    let seat = resolve_governing_seat(opened, name, &spec, cli_env)?;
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

fn resolve_governing_seat(
    opened: &OpenedTrail,
    name: &str,
    spec: &InstallationSpec,
    cli_env: &CliEnv,
) -> Result<SeatId, Refusal> {
    if let Some(addr) = cli_env
        .seat_address()
        .map_err(|msg| cli_refusal("INVALID_SEAT", msg, "set TELAR_SEAT=<name>/<seat>"))?
    {
        if addr.installation != name {
            return Err(cli_refusal(
                "INVALID_SEAT",
                format!(
                    "TELAR_SEAT targets installation {:?}, expected {name:?}",
                    addr.installation
                ),
                "set TELAR_SEAT=<name>/<seat> for this installation",
            ));
        }
        return SeatId::new(&addr.seat)
            .map_err(|e| cli_refusal("INVALID_SEAT", e.to_string(), "set a valid seat id"));
    }
    let mut eligible = opened.engine.adopting_seats(spec);
    match eligible.len() {
        1 => eligible.pop().ok_or_else(|| {
            cli_refusal(
                "ADOPTION_REFUSED",
                String::from("no active governing-class seat found on the trail"),
                "bind a governing-class seat or set TELAR_SEAT=<name>/<seat>",
            )
        }),
        0 => Err(cli_refusal(
            "ADOPTION_REFUSED",
            String::from("no active governing-class seat found on the trail"),
            "bind a governing-class seat or set TELAR_SEAT=<name>/<seat>",
        )),
        _ => Err(cli_refusal(
            "ADOPTION_REFUSED",
            String::from("multiple active governing-class seats exist on the trail"),
            "set TELAR_SEAT=<name>/<seat> to choose the adopting seat",
        )),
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

fn load_candidate_spec(raw: &ExactJson) -> Result<InstallationSpec, Refusal> {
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
    let Some((_, module)) = verified_installation()? else {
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
