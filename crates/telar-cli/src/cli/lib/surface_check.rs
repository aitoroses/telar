use super::super::config::{SeatingConfig, parse_surfaces};
use super::{JsTransport, Refusal, admit_js_call, cli_refusal, data_map_to_value, json, query_ids};
use telar_core::protocol::ExactJson;

pub(super) fn validate_surfaces(
    t: &mut JsTransport,
    exact: &ExactJson,
    seating: &SeatingConfig,
) -> Result<(), Refusal> {
    let surfaces = parse_surfaces(exact.get("surfaces")).map_err(|m| {
        let msg = m.strip_prefix("INVALID_SURFACE: ").unwrap_or(&m);
        cli_refusal("INVALID_SURFACE", msg, "Fix surfaces in telar.config.ts.")
    })?;
    let roles: Vec<(String, &str)> = seating
        .roles
        .iter()
        .filter_map(|(role, rc)| {
            Some((
                format!("seating.roles.{role}.surface"),
                rc.surface.as_deref()?,
            ))
        })
        .collect();
    if surfaces.is_empty() && roles.is_empty() {
        return Ok(());
    }
    let declared = query_ids(t, "install:surfaces");
    let ids = surfaces
        .keys()
        .map(|id| (format!("surfaces.{id}"), id.as_str()));
    for (path, id) in ids.chain(roles.iter().map(|(p, id)| (p.clone(), *id))) {
        if !declared.iter().any(|s| s == id) {
            let fix = format!("Declare {id:?} in defineInstallation({{ surfaces }}).");
            let msg = format!("{path}: unknown {id:?}");
            return Err(cli_refusal("UNKNOWN_SURFACE", msg, fix));
        }
    }
    for (id, cfg) in &surfaces {
        let args = json!({ "surface": id, "cfg": data_map_to_value(cfg) });
        let where_in = format!("surfaces.{id}");
        admit_js_call(t, "install:surface-admit", args, &where_in, id)
            .map_err(|r| cli_refusal("INVALID_SURFACE", r.message(), r.fix()))?;
    }
    Ok(())
}
