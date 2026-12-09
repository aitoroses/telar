use super::CasePhase;
use super::steps::mutate_case_data;
use crate::protocol::{CaseId, CasesHash, DataMap, ProtocolName};
use crate::trail::{Entry, Fact};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedCase {
    protocol: ProtocolName,
    parent: Option<CaseId>,
    spec_version: CasesHash,
    phase: CasePhase,
    data: DataMap,
}

impl ProjectedCase {
    #[must_use]
    pub const fn protocol(&self) -> &ProtocolName {
        &self.protocol
    }

    #[must_use]
    pub const fn parent(&self) -> Option<&CaseId> {
        self.parent.as_ref()
    }

    #[must_use]
    pub const fn spec_version(&self) -> &CasesHash {
        &self.spec_version
    }

    #[must_use]
    pub const fn phase(&self) -> CasePhase {
        self.phase
    }

    #[must_use]
    pub const fn data(&self) -> &DataMap {
        &self.data
    }
}

#[must_use]
pub fn project_cases(entries: &[Entry]) -> BTreeMap<CaseId, ProjectedCase> {
    let mut cases = BTreeMap::new();
    for entry in entries {
        apply_projected_entry(&mut cases, entry);
    }
    cases
}

fn open_projected(
    protocol: &ProtocolName,
    parent: Option<&CaseId>,
    spec_version: &CasesHash,
    data: &DataMap,
) -> ProjectedCase {
    ProjectedCase {
        protocol: protocol.clone(),
        parent: parent.cloned(),
        spec_version: spec_version.clone(),
        phase: CasePhase::Open,
        data: data.clone(),
    }
}

fn move_projected(
    cases: &mut BTreeMap<CaseId, ProjectedCase>,
    case_id: &CaseId,
    to: &CasesHash,
    upcast_data: Option<&DataMap>,
) {
    if let Some(item) = cases.get_mut(case_id) {
        item.spec_version = to.clone();
        if let Some(data) = upcast_data {
            item.data = data.clone();
        }
    }
}

fn set_phase(cases: &mut BTreeMap<CaseId, ProjectedCase>, case_id: &CaseId, phase: CasePhase) {
    if let Some(item) = cases.get_mut(case_id) {
        item.phase = phase;
    }
}

fn apply_projected_entry(cases: &mut BTreeMap<CaseId, ProjectedCase>, entry: &Entry) {
    if let Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        data,
        ..
    } = entry.fact()
    {
        let item = open_projected(protocol, parent.as_ref(), entry.spec_version(), data);
        cases.insert(case_id.clone(), item);
    } else if let Fact::CaseMoved {
        case_id,
        to,
        upcast,
        ..
    } = entry.fact()
    {
        move_projected(cases, case_id, to, upcast.as_ref().map(|u| &u.data));
    } else if let Fact::CaseDataRecorded {
        case_id,
        field,
        mode,
        value,
    } = entry.fact()
    {
        if let Some(item) = cases.get_mut(case_id) {
            drop(mutate_case_data(
                case_id,
                &mut item.data,
                field,
                *mode,
                value,
            ));
        }
    } else if let Fact::CaseClosed { case_id, .. } = entry.fact() {
        set_phase(cases, case_id, CasePhase::Closed);
    } else if let Fact::CaseCancelled { case_id, .. } = entry.fact() {
        set_phase(cases, case_id, CasePhase::Cancelled);
    }
}
