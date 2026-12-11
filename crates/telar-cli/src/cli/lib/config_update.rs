use super::Streams;
use super::case_moves::{
    AdoptAndMove, AdoptTarget, adopt_and_move_in_tx, check_adopt_preflight, trail_open_failure,
};
use super::config_modules::{
    CollectedModule, collect_modules, evaluate_for_check, lock_for, pinned_imports,
};
use super::config_types::write_editor_types;
use super::configuration::{
    ConfigFailure, admitted_config_with, check_refusal, config_name,
    configured_plugins_with_declaration,
};
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_with};
use super::home::{CliEnv, InstallationHome, PauseState, RegisteredEntry, files_for_dir, same_dir};
use super::installation::{CONFIG, LOCK, locked_hashes};
use super::refusal::cli_refusal;
use super::release::CachePolicy;
use super::sdk::TYPES_DIR;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::protocol::sha256_bytes_hex;
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::process::ExitCode;
use telar_scenario::plugin::PluginHost;

struct UpdateOutput {
    hashes: Vec<String>,
    delta: Vec<String>,
    moves: Vec<String>,
}

struct LockCandidate {
    lock: String,
    hashes: Vec<String>,
}

struct UpdateContext<'a> {
    dir: &'a Path,
    files: &'a FilesPower,
    collected: &'a BTreeMap<String, CollectedModule>,
}

pub(super) fn cmd_update(
    dir: &Path,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, impl Write, impl Write>,
) -> io::Result<ExitCode> {
    match update(dir, cli_env, streams.err) {
        Ok(output) => {
            for line in output.hashes {
                writeln!(streams.out, "{line}")?;
            }
            writeln!(streams.out, "UPDATED {LOCK}")?;
            for line in output.delta {
                writeln!(streams.out, "{line}")?;
            }
            for line in output.moves {
                writeln!(streams.out, "{line}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(failure) => streams.refused(&check_refusal(failure)),
    }
}

fn update(
    dir: &Path,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<UpdateOutput, ConfigFailure> {
    let files = files_for_dir(dir)?;
    let text = read_config(&files)?;
    let collected = collect_modules(dir, &text)?;
    let candidate = build_lock_and_hashes(dir, &collected)?;
    let declared = declared_config_name(&text, &collected);
    let home = resolve_update_home(dir, declared.as_deref(), cli_env)?;
    check_declared_name(home.as_ref(), declared.as_deref())?;
    let has_trail = probe_and_check_owner(dir, home.as_ref())?;
    let ctx = UpdateContext {
        dir,
        files: &files,
        collected: &collected,
    };
    if let Some(home) = home.filter(|_| has_trail) {
        return update_with_trail(&ctx, candidate, &home, err);
    }
    write_lock_and_types(&ctx, &candidate.lock)?;
    Ok(UpdateOutput {
        hashes: candidate.hashes,
        delta: Vec::new(),
        moves: Vec::new(),
    })
}

fn read_config(files: &FilesPower) -> Result<String, ConfigFailure> {
    match files.read_to_string(CONFIG) {
        Ok(text) => Ok(text),
        Err(FilesError::NotFound { .. }) => Err(ConfigFailure::Refused(cli_refusal(
            "CONFIG_NOT_FOUND",
            format!("{CONFIG} is missing"),
            "run telar init <installation>",
        ))),
        Err(err) => Err(format!("{CONFIG}: {err}").into()),
    }
}

fn build_lock_and_hashes(
    dir: &Path,
    collected: &BTreeMap<String, CollectedModule>,
) -> Result<LockCandidate, String> {
    let runtime: Vec<String> = collected
        .iter()
        .filter(|(_, module)| module.runtime)
        .map(|(source, _)| source.clone())
        .collect();
    let pinned = pinned_imports(collected, &runtime);
    let lock = lock_for(&pinned)?;
    let previous = locked_hashes(dir);
    let hashes = pinned
        .iter()
        .map(|item| {
            let now = sha256_bytes_hex(&item.bytes);
            match previous.get(&item.source) {
                Some(was) if *was == now => format!("{} {now}", item.source),
                Some(was) => format!("{} {was} -> {now}", item.source),
                None => format!("{} new {now}", item.source),
            }
        })
        .collect();
    Ok(LockCandidate { lock, hashes })
}

fn declared_config_name(
    text: &str,
    collected: &BTreeMap<String, CollectedModule>,
) -> Option<String> {
    evaluate_for_check(text, collected, CachePolicy::ReadWrite)
        .ok()
        .and_then(|ev| config_name(&ev.config).ok())
        .map(|name| name.as_str().to_owned())
}

fn registered_home_for_dir(
    dir: &Path,
    declared: Option<&str>,
    cli_env: &CliEnv,
) -> Result<Option<InstallationHome>, ConfigFailure> {
    let Ok(registered) = InstallationHome::list_registered(cli_env) else {
        return Ok(None);
    };
    let mut live = Vec::new();
    let mut stubs = Vec::new();
    for entry in registered {
        let RegisteredEntry::Valid(reg) = entry else {
            continue;
        };
        if !same_dir(&reg.config_dir, dir) {
            continue;
        }
        if reg.paused == PauseState::Active || reg.home.probe_trail()? {
            live.push(reg.home);
        } else {
            stubs.push(reg.home);
        }
    }
    let pool = if live.is_empty() { &stubs } else { &live };
    if let Some(name) = declared
        && let Some(exact) = pool.iter().find(|home| home.name == name)
    {
        return Ok(Some(exact.clone()));
    }
    Ok(pool.first().cloned())
}

fn resolve_update_home(
    dir: &Path,
    declared: Option<&str>,
    cli_env: &CliEnv,
) -> Result<Option<InstallationHome>, ConfigFailure> {
    if let Some(name) = cli_env.explicit_instance.as_deref() {
        return InstallationHome::resolve(name, cli_env)
            .map(Some)
            .map_err(ConfigFailure::Failed);
    }
    if let Some(home) = registered_home_for_dir(dir, declared, cli_env)? {
        return Ok(Some(home));
    }
    Ok(declared.and_then(|name| InstallationHome::resolve(name, cli_env).ok()))
}

fn check_declared_name(
    home: Option<&InstallationHome>,
    declared: Option<&str>,
) -> Result<(), ConfigFailure> {
    if let (Some(home), Some(name)) = (home, declared)
        && name != home.name
    {
        return Err(config_name_changed_refusal(&home.name, name));
    }
    Ok(())
}

fn config_name_changed_refusal(expected: &str, actual: &str) -> ConfigFailure {
    ConfigFailure::Refused(cli_refusal(
        "CONFIG_NAME_CHANGED",
        format!("host.json names {expected} but telar.config.ts names {actual}"),
        "Run telar check in the configuration directory to re-register it.",
    ))
}

fn probe_and_check_owner(
    dir: &Path,
    home: Option<&InstallationHome>,
) -> Result<bool, ConfigFailure> {
    let Some(home) = home else {
        return Ok(false);
    };
    let has_trail = home.probe_trail()?;
    if let Some(meta) = home.read_host_meta()?
        && !same_dir(&meta.config_dir, dir)
        && (has_trail || meta.paused == PauseState::Active)
    {
        return Err(ConfigFailure::Refused(cli_refusal(
            "INSTANCE_ELSEWHERE",
            format!(
                "instance {} is registered at {}, not at {}",
                home.name,
                meta.config_dir.display(),
                dir.display()
            ),
            format!(
                "Run telar update in {}, or give this installation another name.",
                meta.config_dir.display()
            ),
        )));
    }
    Ok(has_trail)
}

fn write_lock_and_types(ctx: &UpdateContext<'_>, lock: &str) -> Result<(), ConfigFailure> {
    ctx.files
        .replace_string(LOCK, lock)
        .map_err(|err| err.to_string())?;
    if ctx.files.exists(TYPES_DIR).map_err(|err| err.to_string())? {
        write_editor_types(ctx.files, ctx.collected.keys().map(String::as_str))?;
    }
    Ok(())
}

fn update_with_trail(
    ctx: &UpdateContext<'_>,
    candidate: LockCandidate,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<UpdateOutput, ConfigFailure> {
    let admitted = admitted_config_with(ctx.dir, CachePolicy::ReadWrite)?;
    if admitted.name.as_str() != home.name {
        return Err(config_name_changed_refusal(
            &home.name,
            admitted.name.as_str(),
        ));
    }
    let plugins = configured_plugins_with_declaration(
        &admitted.source,
        admitted.module.clone(),
        &admitted.declaration,
        admitted.transport,
    )?;
    let host = Rc::new(RefCell::new(PluginHost::new(Some(&plugins))));
    let mut opened = open_trail_with(home, TrailMode::ReadWrite, host, Some(&admitted.spec))
        .map_err(trail_open_failure)?;
    let outcome = apply_update_on_trail(
        &mut opened,
        (&admitted.spec, &admitted.module, home),
        ctx,
        &candidate.lock,
    );
    drop(close_plugins(&opened.plugins, err));
    let applied = outcome?;
    Ok(UpdateOutput {
        hashes: candidate.hashes,
        delta: applied.delta_lines,
        moves: applied.move_lines,
    })
}

fn apply_update_on_trail(
    opened: &mut OpenedTrail,
    target: AdoptTarget<'_>,
    ctx: &UpdateContext<'_>,
    lock: &str,
) -> Result<AdoptAndMove, ConfigFailure> {
    let preflight = check_adopt_preflight(opened, target)?;
    let applied = adopt_and_move_in_tx(opened, target, preflight)?;
    write_lock_and_types(ctx, lock)?;
    if applied.changed {
        opened.commit()?;
    }
    Ok(applied)
}
