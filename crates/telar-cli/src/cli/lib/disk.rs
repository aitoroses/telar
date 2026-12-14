use super::home::InstallationHome;
use std::collections::BTreeSet;
use std::fmt::Display;
use telar_view::build::DiskUsageInput;

pub(super) fn measure_disk_usage(
    home: &InstallationHome,
    budget_bytes: u64,
) -> Result<DiskUsageInput, String> {
    let share = scanned("share directory", home.share_files()?.dir_size_bytes("."))?;
    let state = scanned("state directory", home.state_files()?.dir_size_bytes("."))?;
    Ok(MeasuredDisk::new(share, state, budget_bytes)?.usage())
}

fn scanned(label: &str, scan: Result<u64, impl Display>) -> Result<u64, String> {
    scan.map_err(|err| format!("{label}: {err}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredDisk {
    share: u64,
    state: u64,
    total: u64,
    budget: u64,
}

impl MeasuredDisk {
    pub fn new(share_bytes: u64, state_bytes: u64, budget_bytes: u64) -> Result<Self, String> {
        for (label, bytes) in [
            ("share directory", share_bytes),
            ("state directory", state_bytes),
        ] {
            if bytes == u64::MAX {
                return Err(format!(
                    "{label}: size overflows a 64-bit byte count and cannot be verified"
                ));
            }
        }
        let total_bytes = share_bytes
            .checked_add(state_bytes)
            .ok_or_else(|| String::from("disk usage total overflows a 64-bit byte count"))?;
        Ok(Self {
            share: share_bytes,
            state: state_bytes,
            total: total_bytes,
            budget: budget_bytes,
        })
    }

    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total
    }

    #[must_use]
    pub const fn usage(&self) -> DiskUsageInput {
        DiskUsageInput {
            total_bytes: self.total,
            share_bytes: self.share,
            state_bytes: self.state,
            budget_bytes: self.budget,
            over_budget: self.total > self.budget,
        }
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
    DuplicateKey(String),
    Overflow,
    InconsistentInventory {
        disposable_bytes: u64,
        state_bytes: u64,
    },
}

pub fn plan_reclaim(
    usage: &MeasuredDisk,
    mut candidates: Vec<ReclaimCandidate>,
) -> Result<ReclaimPlan, ReclaimRefusal> {
    let disposable_bytes = inventory_bytes(usage, &candidates)?;
    let protected_bytes = usage.total.saturating_sub(disposable_bytes);
    let required_bytes = usage.total.saturating_sub(usage.budget);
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
        headroom_bytes: usage.budget.saturating_sub(protected_bytes),
        proposed_bytes,
        residual_bytes: required_bytes.saturating_sub(proposed_bytes),
    })
}

fn inventory_bytes(
    usage: &MeasuredDisk,
    candidates: &[ReclaimCandidate],
) -> Result<u64, ReclaimRefusal> {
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
    if disposable_bytes > usage.state {
        return Err(ReclaimRefusal::InconsistentInventory {
            disposable_bytes,
            state_bytes: usage.state,
        });
    }
    Ok(disposable_bytes)
}
