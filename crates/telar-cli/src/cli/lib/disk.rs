use super::home::{InstallationHome, SEAT_ROOTS_DIR};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt::Display;
use std::panic::resume_unwind;
use std::path::{Component, Path};
use std::thread;
use telar_core::seat::SeatId;
use telar_powers::files::DirSize;
use telar_view::build::{DiskInput, DiskLowerBoundInput, DiskUsageInput};
use telar_view::doc::{LowerBoundOverBudget, StatusCheckDoc, StatusErrorDoc};
use telar_view::render::{format_bytes, format_exact_bytes};

pub(super) const SEAT_TEMP_UNREADABLE_REASON: &str = "seat temporary data unreadable";
const SEAT_TMP_DIR: &str = "tmp";

pub(super) fn canonical_seat_id(middle: &str) -> Option<SeatId> {
    let digits = middle.strip_prefix("s-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seat = SeatId::from_counter(digits.parse().ok()?);
    (seat.as_str() == middle).then_some(seat)
}

pub(super) fn is_managed_seat_temp_descendant(rel: &Path) -> bool {
    let mut comps = rel.components();
    let Some(Component::Normal(root)) = comps.next() else {
        return false;
    };
    if root != OsStr::new(SEAT_ROOTS_DIR) {
        return false;
    }
    let Some(Component::Normal(seat)) = comps.next() else {
        return false;
    };
    if seat.to_str().and_then(canonical_seat_id).is_none() {
        return false;
    }
    let Some(Component::Normal(sub)) = comps.next() else {
        return false;
    };
    if sub != OsStr::new(SEAT_TMP_DIR) {
        return false;
    }
    let mut has_child = false;
    for comp in comps {
        match comp {
            Component::Normal(_) => has_child = true,
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return false,
        }
    }
    has_child
}

enum DiskBudgetState {
    Configured(u64),
    Unverified(String),
}

pub(super) enum DiskInspect {
    Measured(DiskInput),
    Unverified(String),
    Unreadable(String),
}

impl DiskInspect {
    pub(super) fn into_disk(self) -> Option<DiskInput> {
        match self {
            Self::Measured(disk) => Some(disk),
            Self::Unverified(_) | Self::Unreadable(_) => None,
        }
    }
}

fn resolve_disk_budget(disk_budget_bytes: Option<u64>) -> DiskBudgetState {
    disk_budget_bytes.map_or_else(
        || DiskBudgetState::Unverified(String::from("host.json has no recorded diskBudgetBytes")),
        DiskBudgetState::Configured,
    )
}

type DiskOutcome = (DiskInspect, Option<StatusErrorDoc>);

pub(super) struct DiskLaunch<'scope, 'env> {
    scope: &'scope thread::Scope<'scope, 'env>,
    home: &'env InstallationHome,
    budget_bytes: Option<u64>,
    worker: Option<thread::ScopedJoinHandle<'scope, DiskOutcome>>,
}

impl<'env> DiskLaunch<'_, 'env> {
    pub(super) fn start(&mut self) {
        let (Some(budget_bytes), None) = (self.budget_bytes, &self.worker) else {
            return;
        };
        let home: &'env InstallationHome = self.home;
        self.worker = thread::Builder::new()
            .spawn_scoped(self.scope, move || {
                inspect_disk(home, resolve_disk_budget(Some(budget_bytes)))
            })
            .ok();
    }

    fn finish(self) -> DiskOutcome {
        self.worker.map_or_else(
            || inspect_disk(self.home, resolve_disk_budget(self.budget_bytes)),
            |worker| worker.join().unwrap_or_else(|panic| resume_unwind(panic)),
        )
    }
}

pub(super) fn overlap_disk<T>(
    home: &InstallationHome,
    budget_bytes: Option<u64>,
    caller: impl FnOnce(&mut DiskLaunch<'_, '_>) -> T,
) -> (T, DiskOutcome) {
    thread::scope(|scope| {
        let mut launch = DiskLaunch {
            scope,
            home,
            budget_bytes,
            worker: None,
        };
        let out = caller(&mut launch);
        (out, launch.finish())
    })
}

fn inspect_disk(
    home: &InstallationHome,
    budget: DiskBudgetState,
) -> (DiskInspect, Option<StatusErrorDoc>) {
    match budget {
        DiskBudgetState::Configured(budget_bytes) => match measure_disk_usage(home, budget_bytes) {
            Ok(measured) => (DiskInspect::Measured(measured.report()), None),
            Err(msg) => (
                DiskInspect::Unreadable(msg.clone()),
                Some(StatusErrorDoc {
                    code: String::from("STATE_ERROR"),
                    message: msg,
                }),
            ),
        },
        DiskBudgetState::Unverified(reason) => (DiskInspect::Unverified(reason), None),
    }
}

pub(super) fn disk_check(disk: &DiskInspect) -> StatusCheckDoc {
    let (ok, detail) = match disk {
        DiskInspect::Measured(DiskInput::Complete(d)) if d.over_budget => (
            false,
            format!(
                "disk budget exceeded: {} / {}",
                format_bytes(d.total_bytes),
                format_bytes(d.budget_bytes)
            ),
        ),
        DiskInspect::Measured(DiskInput::Complete(d)) => (
            true,
            format!(
                "{} / {}",
                format_bytes(d.total_bytes),
                format_bytes(d.budget_bytes)
            ),
        ),
        DiskInspect::Measured(DiskInput::LowerBound(lb))
            if lb.over_budget == LowerBoundOverBudget::Proven =>
        {
            (
                false,
                format!(
                    "disk budget exceeded (incomplete: {}): at least {} / {}",
                    lb.reason,
                    format_exact_bytes(lb.total_bytes_at_least),
                    format_bytes(lb.budget_bytes)
                ),
            )
        }
        DiskInspect::Measured(DiskInput::LowerBound(lb)) => (
            false,
            format!(
                "disk budget unverified ({}): at least {} / {}",
                lb.reason,
                format_exact_bytes(lb.total_bytes_at_least),
                format_bytes(lb.budget_bytes)
            ),
        ),
        DiskInspect::Unverified(reason) => (false, format!("disk budget unverified: {reason}")),
        DiskInspect::Unreadable(reason) => (false, format!("disk usage unreadable: {reason}")),
    };
    StatusCheckDoc {
        name: String::from("disk"),
        ok,
        detail: Some(detail),
    }
}

pub(super) fn measure_disk_usage(
    home: &InstallationHome,
    budget_bytes: u64,
) -> Result<MeasuredDisk, String> {
    let share = scanned("share directory", home.share_files()?.dir_size_bytes("."))?;
    let state = scanned(
        "state directory",
        home.state_files()?
            .dir_size_with_denied_policy(".", is_managed_seat_temp_descendant),
    )?;
    MeasuredDisk::from_scan(share, state, budget_bytes)
}

fn scanned<T>(label: &str, scan: Result<T, impl Display>) -> Result<T, String> {
    scan.map_err(|err| format!("{label}: {err}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredDisk {
    share: u64,
    state: u64,
    total: u64,
    budget: u64,
    incomplete: bool,
}

impl MeasuredDisk {
    pub fn from_scan(
        share_bytes: u64,
        state_scan: DirSize,
        budget_bytes: u64,
    ) -> Result<Self, String> {
        for (label, bytes) in [
            ("share directory", share_bytes),
            ("state directory", state_scan.bytes),
        ] {
            if bytes == u64::MAX {
                return Err(format!(
                    "{label}: size overflows a 64-bit byte count and cannot be verified"
                ));
            }
        }
        let total_bytes = share_bytes
            .checked_add(state_scan.bytes)
            .ok_or_else(|| String::from("disk usage total overflows a 64-bit byte count"))?;
        Ok(Self {
            share: share_bytes,
            state: state_scan.bytes,
            total: total_bytes,
            budget: budget_bytes,
            incomplete: state_scan.incomplete,
        })
    }

    pub fn new(share_bytes: u64, state_bytes: u64, budget_bytes: u64) -> Result<Self, String> {
        Self::from_scan(
            share_bytes,
            DirSize {
                bytes: state_bytes,
                incomplete: false,
            },
            budget_bytes,
        )
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        !self.incomplete
    }

    #[must_use]
    pub const fn exact_total_bytes(&self) -> Option<u64> {
        if self.incomplete {
            None
        } else {
            Some(self.total)
        }
    }

    #[must_use]
    pub fn report(&self) -> DiskInput {
        if self.incomplete {
            DiskInput::LowerBound(DiskLowerBoundInput {
                total_bytes_at_least: self.total,
                share_bytes: self.share,
                state_bytes_at_least: self.state,
                budget_bytes: self.budget,
                over_budget: if self.total > self.budget {
                    LowerBoundOverBudget::Proven
                } else {
                    LowerBoundOverBudget::Unknown
                },
                reason: String::from(SEAT_TEMP_UNREADABLE_REASON),
            })
        } else {
            DiskInput::Complete(DiskUsageInput {
                total_bytes: self.total,
                share_bytes: self.share,
                state_bytes: self.state,
                budget_bytes: self.budget,
                over_budget: self.total > self.budget,
            })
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
    IncompleteMeasurement,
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
    if usage.incomplete {
        return Err(ReclaimRefusal::IncompleteMeasurement);
    }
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
