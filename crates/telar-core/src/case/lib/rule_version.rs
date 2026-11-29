use super::{BoundRule, DeliveryRule, ReplayError, TrackedRule};
use crate::protocol::{CaseId, CasesHash, CasesSpec, ProtocolName, ProtocolSpec};
use crate::trail::{Entry, Fact};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RuleVersion {
    Unmarked,
    LinkedBounds,
    TrackedDelivery,
    SendOrigin,
    BlindCaseBound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Marker {
    LinksBounds,
    TracksDelivery,
    SendOrigin,
    BlindCaseBound,
}

pub(super) type OpenMarkers = BTreeSet<Marker>;

pub(super) struct RecordedOpen<'a> {
    pub case_id: &'a CaseId,
    pub protocol: &'a ProtocolName,
    pub markers: OpenMarkers,
}

impl Marker {
    const fn as_str(self) -> &'static str {
        match self {
            Self::LinksBounds => "links_bounds",
            Self::TracksDelivery => "tracks_delivery",
            Self::SendOrigin => "send_origin",
            Self::BlindCaseBound => "blind_case_bound",
        }
    }
}

impl RuleVersion {
    pub(super) const CURRENT: Self = Self::BlindCaseBound;

    const NEWEST_FIRST: [Self; 5] = [
        Self::BlindCaseBound,
        Self::SendOrigin,
        Self::TrackedDelivery,
        Self::LinkedBounds,
        Self::Unmarked,
    ];

    pub(super) fn markers(self, proto: &ProtocolSpec) -> OpenMarkers {
        let written = [
            (
                Marker::LinksBounds,
                proto.links_bounds() && self != Self::Unmarked,
            ),
            (
                Marker::TracksDelivery,
                matches!(
                    self,
                    Self::TrackedDelivery | Self::SendOrigin | Self::BlindCaseBound
                ),
            ),
            (
                Marker::SendOrigin,
                matches!(self, Self::SendOrigin | Self::BlindCaseBound),
            ),
            (Marker::BlindCaseBound, self == Self::BlindCaseBound),
        ];
        written
            .into_iter()
            .filter_map(|(m, on)| on.then_some(m))
            .collect()
    }

    pub(super) fn read(open: &RecordedOpen<'_>, proto: &ProtocolSpec) -> Result<Self, ReplayError> {
        let mut written = Self::NEWEST_FIRST.into_iter();
        let found = written.find(|v| v.markers(proto) == open.markers);
        found.ok_or_else(|| {
            let names: Vec<&str> = open.markers.iter().map(|m| m.as_str()).collect();
            ReplayError::UnwrittenOpenMarkers {
                case_id: open.case_id.as_str().to_owned(),
                markers: format!("{{{}}}", names.join(", ")),
            }
        })
    }

    pub(super) fn bound_rule(self, proto: &ProtocolSpec) -> BoundRule {
        if self.markers(proto).contains(&Marker::LinksBounds) {
            BoundRule::Linked
        } else {
            BoundRule::PreT8a
        }
    }

    pub(super) const fn delivery_rule(self) -> DeliveryRule {
        match self {
            Self::Unmarked | Self::LinkedBounds => DeliveryRule::PreT6a,
            Self::TrackedDelivery => DeliveryRule::Tracked(TrackedRule::PRE_ORIGIN),
            Self::SendOrigin | Self::BlindCaseBound => {
                DeliveryRule::Tracked(TrackedRule::SEND_ORIGIN)
            }
        }
    }

    pub(super) const fn binds_blind_cases(self) -> bool {
        matches!(self, Self::BlindCaseBound)
    }
}

pub(super) fn recorded_open(fact: &Fact) -> Option<RecordedOpen<'_>> {
    let Fact::CaseOpened {
        case_id,
        protocol,
        links_bounds,
        tracks_delivery,
        send_origin,
        blind_case_bound,
        ..
    } = fact
    else {
        return None;
    };
    let recorded = [
        (Marker::LinksBounds, *links_bounds),
        (Marker::TracksDelivery, *tracks_delivery),
        (Marker::SendOrigin, *send_origin),
        (Marker::BlindCaseBound, *blind_case_bound),
    ];
    let markers = recorded.into_iter().filter_map(|(m, on)| on.then_some(m));
    Some(RecordedOpen {
        case_id,
        protocol,
        markers: markers.collect(),
    })
}

pub(super) fn batch_version(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    batch: &[Entry],
) -> Result<RuleVersion, ReplayError> {
    let mut opens = Vec::new();
    for entry in batch {
        let Some(open) = recorded_open(entry.fact()) else {
            continue;
        };
        let spec = artifacts.get(entry.spec_version());
        let Some(proto) = spec.and_then(|s| s.protocols().get(open.protocol)) else {
            continue;
        };
        RuleVersion::read(&open, proto)?;
        opens.push((open.markers, proto));
    }
    let (Some(first), false) = (batch.first(), opens.is_empty()) else {
        return Ok(RuleVersion::CURRENT);
    };
    let wrote_all = |v: &RuleVersion| opens.iter().all(|(m, proto)| v.markers(proto) == *m);
    let version = RuleVersion::NEWEST_FIRST.into_iter().find(wrote_all);
    version.ok_or_else(|| ReplayError::MixedOpenMarkers {
        batch_id: first.batch_id().as_str().to_owned(),
    })
}
