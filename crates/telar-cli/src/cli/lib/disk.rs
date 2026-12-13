use super::home::InstallationHome;
use std::collections::BTreeSet;
use std::fmt::Display;
use telar_view::build::DiskUsageInput;

pub(super) fn measure_disk_usage(
    home: &InstallationHome,
    budget_bytes: u64,
) -> Result<DiskUsageInput, String> {
    let share_bytes = verified_bytes("share directory", home.share_files()?.dir_size_bytes("."))?;
    let state_bytes = verified_bytes("state directory", home.state_files()?.dir_size_bytes("."))?;
    let total_bytes = share_bytes
        .checked_add(state_bytes)
        .ok_or_else(|| String::from("disk usage total overflows a 64-bit byte count"))?;
    Ok(DiskUsageInput {
        total_bytes,
        share_bytes,
        state_bytes,
        budget_bytes,
        over_budget: total_bytes > budget_bytes,
    })
}

fn verified_bytes(label: &str, scanned: Result<u64, impl Display>) -> Result<u64, String> {
    match scanned {
        Ok(u64::MAX) => Err(format!(
            "{label}: size overflows a 64-bit byte count and cannot be verified"
        )),
        Ok(bytes) => Ok(bytes),
        Err(err) => Err(format!("{label}: {err}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReclaimClass {
    EndedSeat,
    IdleShared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimCandidate {
    pub class: ReclaimClass,
    pub key: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimPlan {
    pub selected: Vec<ReclaimCandidate>,
    pub required_bytes: u64,
    pub protected_bytes: u64,
    pub headroom_bytes: u64,
    pub proposed_bytes: u64,
    pub residual_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReclaimRefusal {
    InconsistentUsage,
    DuplicateKey(String),
    Overflow,
    InconsistentInventory {
        disposable_bytes: u64,
        state_bytes: u64,
    },
}

pub fn plan_reclaim(
    usage: &DiskUsageInput,
    mut candidates: Vec<ReclaimCandidate>,
) -> Result<ReclaimPlan, ReclaimRefusal> {
    let disposable_bytes = inventory_bytes(usage, &candidates)?;
    let protected_bytes = usage.total_bytes.saturating_sub(disposable_bytes);
    let required_bytes = usage.total_bytes.saturating_sub(usage.budget_bytes);
    candidates.retain(|c| c.bytes > 0);
    candidates.sort_by(|a, b| {
        a.class
            .cmp(&b.class)
            .then(b.bytes.cmp(&a.bytes))
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut selected = Vec::new();
    let mut proposed_bytes: u64 = 0;
    for candidate in candidates {
        if proposed_bytes >= required_bytes {
            break;
        }
        proposed_bytes = proposed_bytes.saturating_add(candidate.bytes);
        selected.push(candidate);
    }
    Ok(ReclaimPlan {
        selected,
        required_bytes,
        protected_bytes,
        headroom_bytes: usage.budget_bytes.saturating_sub(protected_bytes),
        proposed_bytes,
        residual_bytes: required_bytes.saturating_sub(proposed_bytes),
    })
}

fn inventory_bytes(
    usage: &DiskUsageInput,
    candidates: &[ReclaimCandidate],
) -> Result<u64, ReclaimRefusal> {
    if usage.share_bytes.checked_add(usage.state_bytes) != Some(usage.total_bytes) {
        return Err(ReclaimRefusal::InconsistentUsage);
    }
    let mut keys = BTreeSet::new();
    let mut disposable_bytes: u64 = 0;
    for candidate in candidates {
        if !keys.insert(candidate.key.as_str()) {
            return Err(ReclaimRefusal::DuplicateKey(candidate.key.clone()));
        }
        disposable_bytes = disposable_bytes
            .checked_add(candidate.bytes)
            .ok_or(ReclaimRefusal::Overflow)?;
    }
    if disposable_bytes > usage.state_bytes {
        return Err(ReclaimRefusal::InconsistentInventory {
            disposable_bytes,
            state_bytes: usage.state_bytes,
        });
    }
    Ok(disposable_bytes)
}
