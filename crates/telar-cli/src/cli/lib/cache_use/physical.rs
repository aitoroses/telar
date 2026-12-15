use super::{DeferReason, PolicyOutcome};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use telar_powers::files::{
    FilesError, FilesPower, LeafLinkState, PathWitness, WitnessOrigin, inspect_absolute_witness,
    inspect_path_witness,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PhysicalRelation {
    Overlap,
    Disjoint,
    Unknown,
}

impl PhysicalRelation {
    pub(super) const fn is_disjoint(self) -> bool {
        matches!(self, Self::Disjoint)
    }

    pub(super) const fn may_overlap(self) -> bool {
        !self.is_disjoint()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in super::super) enum WitnessLinkKind {
    SingleOrDir,
    MultiLinkFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in super::super) enum WitnessSource {
    ProspectivePath,
    OpenObject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct PhysicalWitness {
    pub resolved: PathBuf,
    pub ancestors: BTreeSet<(u64, u64)>,
    pub leaf: Option<(u64, u64)>,
    pub link_kind: WitnessLinkKind,
    pub source: WitnessSource,
    pub complete_ancestry: bool,
}

impl PhysicalWitness {
    pub(super) fn from_power(w: PathWitness) -> Self {
        let link_kind = match w.link_state {
            LeafLinkState::SingleOrDir => WitnessLinkKind::SingleOrDir,
            LeafLinkState::MultiLinkFile => WitnessLinkKind::MultiLinkFile,
        };
        let source = match w.origin {
            WitnessOrigin::ProspectivePath => WitnessSource::ProspectivePath,
            WitnessOrigin::OpenObject => WitnessSource::OpenObject,
        };
        Self {
            resolved: w.resolved,
            ancestors: w.ancestors,
            leaf: w.leaf,
            link_kind,
            source,
            complete_ancestry: w.complete_ancestry,
        }
    }

    const fn is_multi_link(&self) -> bool {
        matches!(self.link_kind, WitnessLinkKind::MultiLinkFile)
    }
}

pub(super) fn witness_target(
    out_power: &FilesPower,
    relative: &str,
) -> Result<PhysicalWitness, PolicyOutcome> {
    inspect_path_witness(out_power, relative)
        .map(PhysicalWitness::from_power)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))
}

pub(super) fn witness_absolute(path: &Path) -> Option<PhysicalWitness> {
    inspect_absolute_witness(path).map(PhysicalWitness::from_power)
}

pub(super) fn compare_prospective_witnesses(
    a: &PhysicalWitness,
    b: &PhysicalWitness,
) -> PhysicalRelation {
    if a.resolved.as_os_str().is_empty() || b.resolved.as_os_str().is_empty() {
        return PhysicalRelation::Unknown;
    }
    if a.leaf.is_some_and(|id| b.ancestors.contains(&id))
        || b.leaf.is_some_and(|id| a.ancestors.contains(&id))
    {
        return PhysicalRelation::Overlap;
    }
    if a.is_multi_link() || b.is_multi_link() {
        return PhysicalRelation::Unknown;
    }
    if folded_paths_overlap(&a.resolved, &b.resolved) {
        return PhysicalRelation::Overlap;
    }
    PhysicalRelation::Disjoint
}

pub(super) fn compare_witness_to_prospective_path(
    target: &PhysicalWitness,
    candidate: &Path,
) -> PhysicalRelation {
    if !candidate.is_absolute() {
        return PhysicalRelation::Unknown;
    }
    let Some(cand) = witness_absolute(candidate) else {
        return PhysicalRelation::Unknown;
    };
    if folded_paths_overlap(&target.resolved, candidate) {
        return PhysicalRelation::Overlap;
    }
    compare_prospective_witnesses(target, &cand)
}

pub(super) fn compare_historical_target_to_prospective_path(
    target: &PhysicalWitness,
    candidate: &Path,
) -> PhysicalRelation {
    if !candidate.is_absolute() {
        return PhysicalRelation::Unknown;
    }
    let Some(cand) = witness_absolute(candidate) else {
        return PhysicalRelation::Unknown;
    };
    if target.leaf.is_some_and(|id| cand.ancestors.contains(&id))
        || cand.leaf.is_some_and(|id| target.ancestors.contains(&id))
    {
        return PhysicalRelation::Overlap;
    }
    if target.leaf.is_none()
        || !target.complete_ancestry
        || target.is_multi_link()
        || cand.is_multi_link()
        || target.resolved.as_os_str().is_empty()
        || cand.resolved.as_os_str().is_empty()
    {
        return PhysicalRelation::Unknown;
    }
    if folded_paths_overlap(&target.resolved, candidate)
        || folded_paths_overlap(&target.resolved, &cand.resolved)
    {
        return PhysicalRelation::Overlap;
    }
    PhysicalRelation::Disjoint
}

pub(super) fn merge_continuous_witness(
    earlier: &PhysicalWitness,
    later: &PhysicalWitness,
) -> PhysicalWitness {
    let continuous = earlier.leaf.is_some()
        && earlier.leaf == later.leaf
        && earlier.complete_ancestry
        && later.complete_ancestry
        && earlier.resolved == later.resolved
        && !earlier.is_multi_link()
        && !later.is_multi_link();
    let mut ancestors = earlier.ancestors.clone();
    ancestors.extend(later.ancestors.iter().copied());
    let link_kind = if earlier.is_multi_link() || later.is_multi_link() {
        WitnessLinkKind::MultiLinkFile
    } else {
        WitnessLinkKind::SingleOrDir
    };
    PhysicalWitness {
        resolved: if later.resolved.as_os_str().is_empty() {
            earlier.resolved.clone()
        } else {
            later.resolved.clone()
        },
        ancestors,
        leaf: if continuous { later.leaf } else { None },
        link_kind,
        source: later.source,
        complete_ancestry: continuous,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EpochContinuity {
    Same,
    Changed,
}

pub(super) fn fold_witness_across_epoch(
    earlier: &PhysicalWitness,
    later: &PhysicalWitness,
    continuity: EpochContinuity,
) -> PhysicalWitness {
    let mut merged = merge_continuous_witness(earlier, later);
    if continuity == EpochContinuity::Changed {
        merged.leaf = None;
        merged.complete_ancestry = false;
    }
    merged
}

pub(super) type RootIdent = Option<(u64, u64)>;

#[derive(Debug, Clone)]
pub(super) struct TargetHistory {
    pub key: String,
    pub root_ident: RootIdent,
    pub relative: String,
    pub out_power: FilesPower,
    pub witness: PhysicalWitness,
    pub last_identity_epoch: u64,
    pub generation: Option<u64>,
    pub grant: Option<String>,
}

impl TargetHistory {
    pub(super) fn new(
        key: String,
        relative: String,
        out_power: FilesPower,
        witness: PhysicalWitness,
        epoch: u64,
    ) -> Result<Self, PolicyOutcome> {
        let root_ident = read_root_ident(&out_power)?;
        Ok(Self {
            key,
            root_ident,
            relative,
            out_power,
            witness,
            last_identity_epoch: epoch,
            generation: None,
            grant: None,
        })
    }

    pub(super) fn fold_observation(
        &mut self,
        live: &PhysicalWitness,
        root_ident: RootIdent,
        epoch: u64,
    ) -> Result<(), PolicyOutcome> {
        if root_ident != self.root_ident {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!("root identity changed for target {}", self.relative),
            )));
        }
        let continuity = if epoch == self.last_identity_epoch {
            EpochContinuity::Same
        } else {
            EpochContinuity::Changed
        };
        self.witness = fold_witness_across_epoch(&self.witness, live, continuity);
        self.last_identity_epoch = epoch;
        Ok(())
    }

    pub(super) fn observe_and_fold(&mut self, epoch: u64) -> Result<(), PolicyOutcome> {
        let root_ident = read_root_ident(&self.out_power)?;
        let live = witness_target(&self.out_power, &self.relative)?;
        self.fold_observation(&live, root_ident, epoch)
    }
}

pub(super) fn read_root_ident(out_power: &FilesPower) -> Result<RootIdent, PolicyOutcome> {
    match out_power.file_identity("") {
        Ok(id) => Ok(Some(id.parts())),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(e) => Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            e.to_string(),
        ))),
    }
}

pub(super) fn compare_witness_to_open_object(
    target: &PhysicalWitness,
    open_witness: Option<&PhysicalWitness>,
) -> PhysicalRelation {
    let Some(live) = open_witness else {
        return PhysicalRelation::Unknown;
    };
    compare_target_with_live_object(target, live)
}

fn compare_target_with_live_object(
    target: &PhysicalWitness,
    live: &PhysicalWitness,
) -> PhysicalRelation {
    if target.leaf.is_some_and(|id| live.ancestors.contains(&id))
        || live.leaf.is_some_and(|id| target.ancestors.contains(&id))
    {
        return PhysicalRelation::Overlap;
    }
    if target.leaf.is_none()
        || !target.complete_ancestry
        || target.is_multi_link()
        || live.source != WitnessSource::OpenObject
        || live.leaf.is_none()
        || !live.complete_ancestry
        || live.is_multi_link()
    {
        return PhysicalRelation::Unknown;
    }
    if target.resolved.as_os_str().is_empty() || live.resolved.as_os_str().is_empty() {
        return PhysicalRelation::Unknown;
    }
    if folded_paths_overlap(&target.resolved, &live.resolved) {
        return PhysicalRelation::Overlap;
    }
    PhysicalRelation::Disjoint
}

pub(super) fn witness_covers_prior(requested: &PhysicalWitness, prior: &PhysicalWitness) -> bool {
    if requested.resolved.as_os_str().is_empty() || prior.resolved.as_os_str().is_empty() {
        return false;
    }
    if let Some(req_id) = requested.leaf
        && !prior.ancestors.contains(&req_id)
    {
        return false;
    }
    let req_parts = exact_components(&requested.resolved);
    let prior_parts = exact_components(&prior.resolved);
    !req_parts.is_empty()
        && prior_parts.len() >= req_parts.len()
        && prior_parts.get(..req_parts.len()) == Some(req_parts.as_slice())
}

pub(super) fn folded_paths_overlap(a: &Path, b: &Path) -> bool {
    let ca = folded_components(a);
    let cb = folded_components(b);
    !ca.is_empty() && !cb.is_empty() && ca.iter().zip(&cb).all(|(x, y)| x == y)
}

pub(super) fn folded_path(path: &Path) -> String {
    folded_components(path).join("/")
}

pub(super) fn folded_components(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => parts.push(String::from("/")),
            Component::Normal(s) => parts.push(s.to_string_lossy().to_ascii_lowercase()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() > 1 {
                    drop(parts.pop());
                }
            }
            Component::Prefix(p) => {
                parts.push(p.as_os_str().to_string_lossy().to_ascii_lowercase());
            }
        }
    }
    parts
}

fn exact_components(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => parts.push(String::from("/")),
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() > 1 {
                    drop(parts.pop());
                }
            }
            Component::Prefix(p) => parts.push(p.as_os_str().to_string_lossy().into_owned()),
        }
    }
    parts
}
