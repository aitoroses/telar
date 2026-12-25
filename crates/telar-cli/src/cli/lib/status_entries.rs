use super::context::{Context, SeatSpecs, authorize_cross_instance};
use super::home::{
    CliEnv, InstallationHome, PauseState, RegisteredEntry, RegisteredInstance, same_dir,
};
use super::refusal::cli_refusal;
use super::status_surface::status_needs_host;
use super::status_view::StatusScope;
use std::path::Path;
use telar_core::case::Refusal;

type Entries = Vec<RegisteredEntry>;

pub(super) fn resolve_entries(scope: StatusScope, cli_env: &CliEnv) -> Result<Entries, Refusal> {
    resolve_entries_carrying(scope, cli_env).map(|(entries, _)| entries)
}

pub(super) type EntriesCarrying = (Entries, Option<SeatSpecs>);

pub(super) fn resolve_entries_carrying(
    scope: StatusScope,
    cli_env: &CliEnv,
) -> Result<EntriesCarrying, Refusal> {
    if scope == StatusScope::All {
        let carried = authorize_cross_instance(cli_env)?;
        #[cfg(test)]
        super::case_view_test::boundary::run();
        return InstallationHome::list_registered(cli_env)
            .map(|entries| (entries, carried))
            .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."));
    }
    resolve_single_entries(cli_env).map(|entries| (entries, None))
}

fn resolve_single_entries(cli_env: &CliEnv) -> Result<Entries, Refusal> {
    let context = Context::resolve(cli_env)?;
    if context.seat().is_some() {
        return Err(status_needs_host());
    }
    if let Context::Config(dir) = &context {
        return resolve_status_config_dir(dir, cli_env);
    }
    let home = context.home(cli_env)?;
    let config_dir = context.require_config_dir(cli_env)?;
    let meta = home
        .read_host_meta()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check host.json for this instance."))?;
    let (paused, disk_budget_bytes) = meta.map_or((PauseState::Active, None), |m| {
        (m.paused, m.disk_budget_bytes)
    });
    Ok(vec![RegisteredEntry::Valid(RegisteredInstance {
        home,
        config_dir,
        paused,
        disk_budget_bytes,
    })])
}

fn resolve_status_config_dir(
    dir: &Path,
    cli_env: &CliEnv,
) -> Result<Vec<RegisteredEntry>, Refusal> {
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    let (mut matched, mut names, mut invalid_err) = (Vec::new(), Vec::new(), None);
    for entry in entries {
        match entry {
            RegisteredEntry::Valid(reg) => {
                names.push(reg.home.name.clone());
                if reg.config_dir == dir || same_dir(&reg.config_dir, dir) {
                    matched.push(reg);
                }
            }
            RegisteredEntry::Invalid { home, error } => {
                names.push(home.name);
                invalid_err.get_or_insert(error);
            }
        }
    }
    if matched.len() == 1 {
        return Ok(matched.into_iter().map(RegisteredEntry::Valid).collect());
    }
    if matched.is_empty() {
        return Err(invalid_err.map_or_else(
            || unregistered_dir_refusal(dir, &names),
            |e| cli_refusal("HOME_ERROR", e, "Check host.json for this instance."),
        ));
    }
    let live: Vec<_> = matched
        .iter()
        .filter(|r| r.home.has_trail())
        .cloned()
        .collect();
    if live.len() == 1 {
        return Ok(live.into_iter().map(RegisteredEntry::Valid).collect());
    }
    let list: Vec<_> = matched.iter().map(|r| r.home.name.as_str()).collect();
    Err(cli_refusal(
        "NO_INSTANCE",
        format!(
            "multiple registered instances match configuration directory {}: {}",
            dir.display(),
            list.join(", ")
        ),
        "Pass -i <instance> or run telar status --all.",
    ))
}

fn unregistered_dir_refusal(dir: &Path, names: &[String]) -> Refusal {
    let suffix = if names.is_empty() {
        String::new()
    } else {
        format!("; registered: {}", names.join(", "))
    };
    cli_refusal(
        "NO_INSTANCE",
        format!(
            "no registered instance matches configuration directory {}{suffix}",
            dir.display()
        ),
        "Run telar check or telar host --once here to register it, or pass -i <instance> or --all.",
    )
}
