use super::{BoundRule, DeliveryRule, ReplayError, TrackedRule};
use crate::protocol::{CaseId, CasesHash, CasesSpec, ProtocolName, ProtocolSpec, RoleName};
use crate::trail::{Entry, Fact, OpenOrigin};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(in crate::case) enum RuleVersion {
    Unmarked,
    LinkedBounds,
    TrackedDelivery,
    SendOrigin,
    BlindCaseBound,
    MissChild,
    AdoptedChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Marker {
    LinksBounds,
    TracksDelivery,
    SendOrigin,
    BlindCaseBound,
}

pub(super) type OpenMarkers = BTreeSet<Marker>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::case) struct OpenRules {
    pub version: RuleVersion,
    pub bound_rule: BoundRule,
    pub case_bound_roles: BTreeSet<RoleName>,
}

impl OpenRules {
    pub(super) const UNMARKED: Self = Self {
        version: RuleVersion::Unmarked,
        bound_rule: BoundRule::PreT8a,
        case_bound_roles: BTreeSet::new(),
    };
}

pub(super) struct RecordedOpen<'a> {
    pub case_id: &'a CaseId,
    pub protocol: &'a ProtocolName,
    pub markers: OpenMarkers,
    pub miss_root: Option<bool>,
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
    pub(super) const CURRENT: Self = Self::AdoptedChild;

    const ALL: [Self; 7] = [
        Self::Unmarked,
        Self::LinkedBounds,
        Self::TrackedDelivery,
        Self::SendOrigin,
        Self::BlindCaseBound,
        Self::MissChild,
        Self::AdoptedChild,
    ];

    pub(super) fn markers(self, proto: &ProtocolSpec) -> OpenMarkers {
        let written = [
            (
                Marker::LinksBounds,
                proto.links_bounds() && self != Self::Unmarked,
            ),
            (Marker::TracksDelivery, self >= Self::TrackedDelivery),
            (Marker::SendOrigin, self >= Self::SendOrigin),
            (Marker::BlindCaseBound, self >= Self::BlindCaseBound),
        ];
        written
            .into_iter()
            .filter_map(|(m, on)| on.then_some(m))
            .collect()
    }

    fn writers(open: &RecordedOpen<'_>, proto: &ProtocolSpec) -> BTreeSet<Self> {
        let wrote = |v: &Self| {
            v.markers(proto) == open.markers
                && open
                    .miss_root
                    .is_none_or(|root| root != v.opens_miss_as_child())
        };
        Self::ALL.into_iter().filter(wrote).collect()
    }

    pub(super) fn read(open: &RecordedOpen<'_>, proto: &ProtocolSpec) -> Result<Self, ReplayError> {
        let newest = Self::writers(open, proto).last().copied();
        newest.ok_or_else(|| {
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
            Self::SendOrigin | Self::BlindCaseBound | Self::MissChild | Self::AdoptedChild => {
                DeliveryRule::Tracked(TrackedRule::SEND_ORIGIN)
            }
        }
    }

    pub(super) const fn binds_blind_cases(self) -> bool {
        matches!(
            self,
            Self::BlindCaseBound | Self::MissChild | Self::AdoptedChild
        )
    }

    pub(super) const fn opens_miss_as_child(self) -> bool {
        matches!(self, Self::MissChild | Self::AdoptedChild)
    }

    pub(super) const fn adopts_child_version(self) -> bool {
        matches!(self, Self::AdoptedChild)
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
        parent,
        origin,
        ..
    } = fact
    else {
        return None;
    };
    let miss_root = matches!(origin, OpenOrigin::AckMissed { .. }).then_some(parent.is_none());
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
        miss_root,
    })
}

pub(super) fn batch_version(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    batch: &[Entry],
) -> Result<RuleVersion, ReplayError> {
    let mut common: Option<BTreeSet<RuleVersion>> = None;
    for entry in batch {
        let Some(open) = recorded_open(entry.fact()) else {
            continue;
        };
        let spec = artifacts.get(entry.spec_version());
        let Some(proto) = spec.and_then(|s| s.protocols().get(open.protocol)) else {
            continue;
        };
        RuleVersion::read(&open, proto)?;
        let wrote = RuleVersion::writers(&open, proto);
        common = Some(match common {
            Some(seen) => &seen & &wrote,
            None => wrote,
        });
    }
    let Some(common) = common else {
        return Ok(RuleVersion::CURRENT);
    };
    common
        .last()
        .copied()
        .ok_or_else(|| ReplayError::MixedOpenMarkers {
            batch_id: batch
                .first()
                .map_or_else(String::new, |e| e.batch_id().as_str().to_owned()),
        })
}
