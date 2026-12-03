use super::effects::{ChildOpenTarget, try_adopt_child_open};
use super::{BoundRule, CaseTable, DeliveryRule, ReplayError, TrackedRule};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, EffectSpec, NonEmptyString, ProtocolName, ProtocolSpec,
    RoleName, StepName, ValidatorRegistry,
};
use crate::trail::{Entry, Fact, OpenOrigin};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

#[derive(Debug, Clone)]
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

type OpenedInBatch = BTreeMap<CaseId, (CasesHash, ProtocolName)>;

fn lookup_parent<'a>(
    table: &'a CaseTable,
    batch_opened: &'a OpenedInBatch,
    parent_case_id: &CaseId,
) -> Option<(&'a CasesHash, &'a ProtocolName)> {
    table
        .cases
        .get(parent_case_id)
        .map(|rec| (rec.snapshot.spec_version(), rec.snapshot.protocol()))
        .or_else(|| batch_opened.get(parent_case_id).map(|(v, p)| (v, p)))
}

fn child_scope_field<'a>(
    parent_proto: &'a ProtocolSpec,
    parent_step: &StepName,
    protocol: &ProtocolName,
    for_role: Option<&RoleName>,
    scope: Option<&NonEmptyString>,
) -> Option<&'a str> {
    let step = parent_proto.step_by_name(parent_step)?;
    step.then.iter().find_map(|eff| match eff {
        EffectSpec::OpenChild {
            protocol: p,
            for_role: r,
            seat_scope_from_field,
            ..
        } if p == protocol
            && Some(r) == for_role
            && seat_scope_from_field.is_some() == scope.is_some() =>
        {
            seat_scope_from_field.as_deref()
        }
        EffectSpec::OpenChild { .. }
        | EffectSpec::RecordData { .. }
        | EffectSpec::EmitMessage { .. }
        | EffectSpec::CallAction { .. } => None,
    })
}

fn strip_engine_only_fields(proto: &ProtocolSpec, data: &DataMap) -> DataMap {
    let mut raw = data.clone();
    for (field, policy) in &proto.engine_managed_fields {
        if !policy.allow_from_parent_effect {
            raw.remove(field);
        }
    }
    raw
}

type ChildParentContext<'a> = (&'a CasesHash, Option<&'a ProtocolSpec>, Option<&'a str>);

fn child_parent_context<'a>(
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    table: &'a CaseTable,
    batch_opened: &'a OpenedInBatch,
    fact: &Fact,
) -> Option<ChildParentContext<'a>> {
    let Fact::CaseOpened {
        protocol,
        for_role,
        scope,
        origin,
        ..
    } = fact
    else {
        return None;
    };
    match origin {
        OpenOrigin::ChildEffect {
            parent_case_id,
            parent_step,
        } => {
            let (pver, pproto_name) = lookup_parent(table, batch_opened, parent_case_id)?;
            let pproto = artifacts.get(pver)?.protocols().get(pproto_name)?;
            let sf = child_scope_field(
                pproto,
                parent_step,
                protocol,
                for_role.as_ref(),
                scope.as_ref(),
            );
            Some((pver, Some(pproto), sf))
        }
        OpenOrigin::AckMissed { message, .. } => {
            let pver = table
                .cases
                .values()
                .find(|rec| rec.messages.iter().any(|m| &m.fact_id == message))
                .map(|rec| rec.snapshot.spec_version())?;
            Some((pver, None, None))
        }
        OpenOrigin::External | OpenOrigin::Source(_) => None,
    }
}

type BatchContext<'a> = (
    &'a BTreeMap<CasesHash, CasesSpec>,
    &'a CaseTable,
    &'a OpenedInBatch,
);

fn child_version_signal(
    (artifacts, table, batch_opened): BatchContext<'_>,
    (adopted, validators): (Option<&CasesSpec>, &ValidatorRegistry),
    entry: &Entry,
    child_proto: &ProtocolSpec,
) -> Option<bool> {
    let adopted = adopted?;
    let (parent_ver, parent_proto, scope_field) =
        child_parent_context(artifacts, table, batch_opened, entry.fact())?;
    if parent_ver == adopted.cases_hash() {
        return None;
    }
    if entry.spec_version() == adopted.cases_hash() {
        return Some(true);
    }
    if entry.spec_version() != parent_ver {
        return None;
    }
    let Fact::CaseOpened {
        protocol,
        for_role: Some(for_role),
        data,
        ..
    } = entry.fact()
    else {
        return None;
    };
    let raw_data = strip_engine_only_fields(child_proto, data);
    let target = ChildOpenTarget {
        parent_proto,
        protocol,
        for_role,
        scope_field,
    };
    try_adopt_child_open(&target, &raw_data, &table.cases, (adopted, validators)).map(|_| false)
}

pub(super) fn batch_version(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (adopted, validators): (Option<&CasesSpec>, &ValidatorRegistry),
    batch: &[Entry],
) -> Result<RuleVersion, ReplayError> {
    let mut common: Option<BTreeSet<RuleVersion>> = None;
    let mut batch_opened = OpenedInBatch::new();
    for entry in batch {
        let Some(open) = recorded_open(entry.fact()) else {
            continue;
        };
        let spec = artifacts.get(entry.spec_version());
        let Some(proto) = spec.and_then(|s| s.protocols().get(open.protocol)) else {
            continue;
        };
        RuleVersion::read(&open, proto)?;
        let mut wrote = RuleVersion::writers(&open, proto);
        if let Some(uses_adopted) = child_version_signal(
            (artifacts, table, &batch_opened),
            (adopted, validators),
            entry,
            proto,
        ) {
            wrote.retain(|v| v.adopts_child_version() == uses_adopted);
        }
        batch_opened.insert(
            open.case_id.clone(),
            (entry.spec_version().clone(), open.protocol.clone()),
        );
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
