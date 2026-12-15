use super::coverage::ResolvedTarget;
use super::{DenyReason, PolicyOutcome};
use std::ffi::OsStr;
use std::path::{Component, Path};
use telar_powers::files::{FilesError, FilesPower};

pub(super) fn verify_target_physical_path(
    out_power: &FilesPower,
    relative: &str,
) -> Result<(), PolicyOutcome> {
    if !out_power.probe_exists("").unwrap_or(false) {
        return Ok(());
    }
    verify_physical_prefix(out_power, relative, true)
}

pub(super) fn is_physically_contained(
    candidate: &Path,
    target: &ResolvedTarget,
) -> Result<bool, PolicyOutcome> {
    let Some(suffix) = exact_relative_under(candidate, target) else {
        return Ok(false);
    };
    let combined = if suffix.is_empty() {
        target.relative.clone()
    } else {
        format!("{}/{suffix}", target.relative)
    };
    verify_physical_prefix(&target.out_power, &combined, false)?;
    Ok(true)
}

fn exact_relative_under(candidate: &Path, target: &ResolvedTarget) -> Option<String> {
    let cand_parts = exact_absolute_components(candidate)?;
    let full_parts = exact_absolute_components(&target.full_path)?;
    if let Some(suffix) = strip_exact_prefix(&cand_parts, &full_parts) {
        return suffix;
    }
    let real_root = target.out_power.real_path("").ok()?;
    let real_target = real_root.join(&target.relative);
    let real_parts = exact_absolute_components(&real_target)?;
    strip_exact_prefix(&cand_parts, &real_parts)?
}

fn exact_absolute_components(path: &Path) -> Option<Vec<&OsStr>> {
    if !path.is_absolute() {
        return None;
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => parts.push(OsStr::new("/")),
            Component::Prefix(p) => parts.push(p.as_os_str()),
            Component::Normal(s) => parts.push(s),
            Component::CurDir => {}
            Component::ParentDir => return None,
        }
    }
    Some(parts)
}

fn strip_exact_prefix(cand: &[&OsStr], base: &[&OsStr]) -> Option<Option<String>> {
    if cand.len() < base.len() || cand.get(..base.len()) != Some(base) {
        return None;
    }
    let rest = cand.get(base.len()..)?;
    let mut out = Vec::with_capacity(rest.len());
    for part in rest {
        let Some(text) = part.to_str() else {
            return Some(None);
        };
        if text.is_empty() {
            return Some(None);
        }
        out.push(text);
    }
    Some(Some(out.join("/")))
}

fn verify_physical_prefix(
    out_power: &FilesPower,
    combined: &str,
    dir_only: bool,
) -> Result<(), PolicyOutcome> {
    let deny = |msg: String| PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(msg));
    let real_root = out_power
        .real_path("")
        .map_err(|e| deny(format!("cannot verify existing parent root: {e}")))?;
    out_power
        .check_contained_prefix("")
        .map_err(|e| deny(format!("root containment failed: {e}")))?;
    match out_power.check_contained_prefix(combined) {
        Ok(()) => {}
        Err(FilesError::SymlinkRejected { path }) => {
            return Err(deny(format!("symlink escape rejected at {path}")));
        }
        Err(FilesError::Io { .. }) if !dir_only => {
            verify_leaf_parent_dir(out_power, combined)?;
        }
        Err(e) => {
            return Err(deny(format!(
                "containment check failed for {combined}: {e}"
            )));
        }
    }
    verify_existing_prefixes_exact(out_power, &real_root, combined)
}

fn verify_leaf_parent_dir(out_power: &FilesPower, combined: &str) -> Result<(), PolicyOutcome> {
    let deny = |msg: String| PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(msg));
    let parent = combined.rsplit_once('/').map_or("", |(head, _)| head);
    out_power
        .check_contained_prefix(parent)
        .map_err(|e| deny(format!("parent containment failed for {combined}: {e}")))
}

fn verify_existing_prefixes_exact(
    out_power: &FilesPower,
    real_root: &Path,
    combined: &str,
) -> Result<(), PolicyOutcome> {
    let deny = |msg: String| PolicyOutcome::Denied(DenyReason::UncoveredWorkerOutput(msg));
    let mut prefix = String::new();
    for segment in combined.split('/').filter(|s| !s.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(segment);
        match out_power.real_path(&prefix) {
            Ok(real) => {
                let expected = real_root.join(&prefix);
                if real != expected {
                    return Err(deny(format!(
                        "path {prefix} resolved to {} instead of {}",
                        real.display(),
                        expected.display()
                    )));
                }
            }
            Err(FilesError::NotFound { .. }) => break,
            Err(e) => {
                return Err(deny(format!(
                    "failed to verify physical path {prefix}: {e}"
                )));
            }
        }
    }
    Ok(())
}
