use crate::protocol::{
    CaseId, CasesSpec, DataMap, FieldName, LabelKey, LabelValue, NonEmptyString, ProtocolName,
    RoleBinding, RoleName, SeatLabel,
};
pub use crate::protocol::{ViewKind, ViewPolicy};
use core::fmt;
use core::ops::Deref;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SeatError {
    #[error("seat id must be non-empty, trimmed, and free of control characters: {value:?}")]
    InvalidId { value: String },
    #[error("unknown role {role}")]
    UnknownRole { role: String },
    #[error("role {role} does not declare seat label {key}")]
    UnknownLabel { role: String, key: String },
    #[error("role {role} does not admit seat label {key} = {value}")]
    LabelValueNotAdmitted {
        role: String,
        key: String,
        value: String,
    },
}

pub type SeatLabels = BTreeMap<LabelKey, LabelValue>;
pub type SeatHolder = BTreeMap<NonEmptyString, NonEmptyString>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatIdentity {
    pub env: NonEmptyString,
    pub value: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(String);

impl SeatId {
    pub fn new(value: impl Into<String>) -> Result<Self, SeatError> {
        let raw = value.into();
        if !CaseId::is_valid_non_empty(&raw) {
            return Err(SeatError::InvalidId { value: raw });
        }
        Ok(Self(raw))
    }
    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("s-{counter:06}"))
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SeatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatKey {
    Case {
        case_id: CaseId,
    },
    All,
    Field {
        field: FieldName,
        value: NonEmptyString,
    },
    Ancestor {
        protocol: ProtocolName,
        case_id: CaseId,
    },
}

impl SeatKey {
    #[must_use]
    pub fn is_of(&self, binding: &RoleBinding) -> bool {
        match binding {
            RoleBinding::Case => matches!(self, Self::Case { .. }),
            RoleBinding::All => matches!(self, Self::All),
            RoleBinding::Field { field } => {
                matches!(self, Self::Field { field: f, .. } if f == field)
            }
            RoleBinding::Ancestor { protocol } => {
                matches!(self, Self::Ancestor { protocol: p, .. } if p == protocol)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Seat(SeatId),
    Case(CaseId),
    Installation,
}

pub const LEGACY_SCOPE_FIELD: &str = "scope";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSeatKey {
    binding: SeatKey,
    labels: SeatLabels,
}

impl ValidatedSeatKey {
    pub fn new(
        role: &RoleName,
        binding: SeatKey,
        labels: SeatLabels,
        spec: &CasesSpec,
    ) -> Result<Self, SeatError> {
        if !spec.roles().contains_key(role) {
            return Err(SeatError::UnknownRole {
                role: role.as_str().to_owned(),
            });
        }
        let declared = spec.role_seat_labels().get(role);
        for (key, value) in &labels {
            let admitted =
                declared
                    .and_then(|d| d.values(key))
                    .ok_or_else(|| SeatError::UnknownLabel {
                        role: role.as_str().to_owned(),
                        key: key.as_str().to_owned(),
                    })?;
            if !admitted.contains(value) {
                return Err(SeatError::LabelValueNotAdmitted {
                    role: role.as_str().to_owned(),
                    key: key.as_str().to_owned(),
                    value: value.as_str().to_owned(),
                });
            }
        }
        Ok(Self { binding, labels })
    }
    #[must_use]
    pub const fn as_binding(&self) -> &SeatKey {
        &self.binding
    }
    #[must_use]
    pub const fn labels(&self) -> &SeatLabels {
        &self.labels
    }
    #[must_use]
    pub fn into_parts(self) -> (SeatKey, SeatLabels) {
        (self.binding, self.labels)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatPhase {
    Active,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatRecord {
    id: SeatId,
    role: RoleName,
    binding: SeatKey,
    labels: SeatLabels,
    holder: SeatHolder,
    identity: Option<SeatIdentity>,
    work: BTreeSet<NonEmptyString>,
    phase: SeatPhase,
}

type RestoredSeatParts = (
    SeatHolder,
    Option<SeatIdentity>,
    BTreeSet<NonEmptyString>,
    SeatPhase,
);

impl SeatRecord {
    #[must_use]
    pub fn new(id: SeatId, role: RoleName, binding: ValidatedSeatKey) -> Self {
        let (binding, labels) = binding.into_parts();
        Self {
            id,
            role,
            binding,
            labels,
            holder: SeatHolder::new(),
            identity: None,
            work: BTreeSet::new(),
            phase: SeatPhase::Active,
        }
    }
    #[must_use]
    pub const fn labels(&self) -> &SeatLabels {
        &self.labels
    }
    #[must_use]
    pub const fn holder(&self) -> &SeatHolder {
        &self.holder
    }
    pub fn set_holder(&mut self, holder: SeatHolder) {
        self.holder = holder;
    }
    #[must_use]
    pub const fn identity(&self) -> Option<&SeatIdentity> {
        self.identity.as_ref()
    }
    pub fn set_identity(&mut self, identity: Option<SeatIdentity>) {
        self.identity = identity;
    }
    #[must_use]
    pub fn has_work(&self, work_id: &NonEmptyString) -> bool {
        self.work.contains(work_id)
    }
    pub fn record_work(&mut self, work_id: NonEmptyString) -> bool {
        self.work.insert(work_id)
    }
    #[must_use]
    pub fn holds(&self, wanted: &SeatLabel) -> bool {
        wanted.is_held_by(&self.labels)
    }
    pub const fn close(&mut self) {
        self.phase = SeatPhase::Closed;
    }
    #[must_use]
    pub const fn id(&self) -> &SeatId {
        &self.id
    }
    #[must_use]
    pub const fn role(&self) -> &RoleName {
        &self.role
    }
    #[must_use]
    pub const fn binding(&self) -> &SeatKey {
        &self.binding
    }
    #[must_use]
    pub const fn phase(&self) -> SeatPhase {
        self.phase
    }
    #[must_use]
    pub const fn as_active(&self) -> Option<ActiveSeat<'_>> {
        match self.phase {
            SeatPhase::Active => Some(ActiveSeat(self)),
            SeatPhase::Closed => None,
        }
    }
    #[must_use]
    pub(crate) const fn work_ids(&self) -> &BTreeSet<NonEmptyString> {
        &self.work
    }
    #[must_use]
    pub(crate) fn from_restored(
        (id, role, binding, labels): (SeatId, RoleName, SeatKey, SeatLabels),
        (holder, identity, work, phase): RestoredSeatParts,
    ) -> Self {
        Self {
            id,
            role,
            binding,
            labels,
            holder,
            identity,
            work,
            phase,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveSeat<'a>(&'a SeatRecord);

impl<'a> ActiveSeat<'a> {
    #[must_use]
    pub const fn record(self) -> &'a SeatRecord {
        self.0
    }
}

impl Deref for ActiveSeat<'_> {
    type Target = SeatRecord;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EligibleSeat<'a>(&'a SeatRecord);

impl<'a> EligibleSeat<'a> {
    #[must_use]
    pub const fn record(self) -> &'a SeatRecord {
        self.0
    }
}

impl Deref for EligibleSeat<'_> {
    type Target = SeatRecord;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

pub type Lineage = [(ProtocolName, CaseId)];

#[derive(Debug, Clone, Copy)]
pub struct SeatingCase<'a> {
    pub id: &'a CaseId,
    pub data: &'a DataMap,
    pub lineage: &'a Lineage,
    pub legacy_scope: Option<&'a str>,
    pub case_bound_roles: &'a BTreeSet<RoleName>,
}

impl SeatingCase<'_> {
    #[must_use]
    pub fn key_for(&self, role: &RoleName, binding: &RoleBinding) -> Option<SeatKey> {
        let own = || SeatKey::Case {
            case_id: self.id.clone(),
        };
        if self.case_bound_roles.contains(role) {
            return Some(own());
        }
        match binding {
            RoleBinding::Case => Some(own()),
            RoleBinding::All => Some(SeatKey::All),
            RoleBinding::Field { field } => {
                let value = NonEmptyString::new(self.field(field)?).ok()?;
                Some(SeatKey::Field {
                    field: field.clone(),
                    value,
                })
            }
            RoleBinding::Ancestor { protocol } => {
                self.nearest(protocol).map(|case_id| SeatKey::Ancestor {
                    protocol: protocol.clone(),
                    case_id: case_id.clone(),
                })
            }
        }
    }

    fn field(&self, field: &FieldName) -> Option<&str> {
        match self.data.get(field.as_str()) {
            Some(value) => value.as_str(),
            None if field.as_str() == LEGACY_SCOPE_FIELD => self.legacy_scope,
            None => None,
        }
    }

    fn nearest(&self, protocol: &ProtocolName) -> Option<&CaseId> {
        self.lineage
            .iter()
            .find(|(p, _)| p == protocol)
            .map(|(_, id)| id)
    }
}

fn binding_admits(seat: &SeatRecord, case: SeatingCase<'_>) -> bool {
    let case_bound = case.case_bound_roles.contains(seat.role());
    match seat.binding() {
        SeatKey::Case { case_id } => case_id == case.id,
        SeatKey::All => !case_bound,
        SeatKey::Field { field, value } => !case_bound && case.field(field) == Some(value.as_str()),
        SeatKey::Ancestor { protocol, case_id } => {
            !case_bound && case.nearest(protocol) == Some(case_id)
        }
    }
}

#[must_use]
pub fn seat_eligible_for_case<'a>(
    seat: ActiveSeat<'a>,
    case: SeatingCase<'_>,
) -> Option<EligibleSeat<'a>> {
    binding_admits(seat.record(), case).then_some(EligibleSeat(seat.record()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatView {
    visible_cases: BTreeSet<CaseId>,
    case_data: BTreeMap<CaseId, DataMap>,
}

impl SeatView {
    #[must_use]
    pub const fn visible_cases(&self) -> &BTreeSet<CaseId> {
        &self.visible_cases
    }
    #[must_use]
    pub const fn case_data(&self) -> &BTreeMap<CaseId, DataMap> {
        &self.case_data
    }
    #[must_use]
    pub(crate) fn compute_scoped(
        seat: &SeatRecord,
        nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
        data_ids: Option<&BTreeSet<CaseId>>,
    ) -> Self {
        compute_seat_view_inner(seat, nodes, data_ids)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ViewCaseNode<'a> {
    pub seating: SeatingCase<'a>,
    pub protocol: &'a ProtocolName,
    pub parent: Option<&'a CaseId>,
    pub is_closed: bool,
    pub predecessor: Option<&'a CaseId>,
    pub policy: ViewPolicy,
}

#[must_use]
pub fn compute_seat_view(
    seat: &SeatRecord,
    nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
) -> SeatView {
    compute_seat_view_inner(seat, nodes, None)
}

fn compute_seat_view_inner(
    seat: &SeatRecord,
    nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
    data_ids: Option<&BTreeSet<CaseId>>,
) -> SeatView {
    let anchors = nodes.values().filter(|n| binding_admits(seat, n.seating));
    let children = children_of(nodes);
    let mut visible = BTreeSet::new();
    let mut sees_all = false;
    for node in anchors {
        match node.policy.kind() {
            ViewKind::All => sees_all = true,
            ViewKind::Blind => {
                visible.insert(node.seating.id.clone());
                if let Some(p) = node.parent
                    && nodes.contains_key(p)
                {
                    visible.insert(p.clone());
                }
            }
            ViewKind::Lineage => collect_lineage(node, (nodes, &children), &mut visible),
        }
    }
    if sees_all {
        visible = nodes.keys().cloned().collect();
    }
    let case_data = visible
        .iter()
        .filter(|id| data_ids.is_none_or(|keep| keep.contains(*id)))
        .filter_map(|id| nodes.get(id).map(|n| (id.clone(), n.seating.data.clone())))
        .collect();
    SeatView {
        visible_cases: visible,
        case_data,
    }
}

#[must_use]
pub fn compute_case_view(
    anchor: &CaseId,
    nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
) -> BTreeSet<CaseId> {
    let mut visible = BTreeSet::new();
    if let Some(node) = nodes.get(anchor) {
        collect_lineage(node, (nodes, &children_of(nodes)), &mut visible);
    }
    visible
}

type Children<'n> = BTreeMap<&'n CaseId, Vec<&'n CaseId>>;

fn children_of<'n>(nodes: &'n BTreeMap<CaseId, ViewCaseNode<'_>>) -> Children<'n> {
    let mut children: Children<'n> = BTreeMap::new();
    for (id, node) in nodes {
        if let Some(parent) = node.parent {
            children.entry(parent).or_default().push(id);
        }
    }
    children
}

fn collect_lineage(
    anchor: &ViewCaseNode<'_>,
    (nodes, children): (&BTreeMap<CaseId, ViewCaseNode<'_>>, &Children<'_>),
    visible: &mut BTreeSet<CaseId>,
) {
    let mut cur = Some(anchor.seating.id);
    while let Some(id) = cur {
        if !visible.insert(id.clone()) {
            break;
        }
        cur = nodes.get(id).and_then(|n| n.parent);
    }
    let mut queue = VecDeque::from([anchor.seating.id.clone()]);
    while let Some(pid) = queue.pop_front() {
        for &child in children.get(&pid).into_iter().flatten() {
            if visible.insert(child.clone()) {
                queue.push_back(child.clone());
            }
        }
    }
    if anchor.policy.include_predecessor() {
        let mut pred = anchor.predecessor;
        while let Some(pid) = pred {
            let Some(pnode) = nodes.get(pid) else {
                break;
            };
            if !pnode.is_closed || !visible.insert(pid.clone()) {
                break;
            }
            pred = pnode.predecessor;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SeatError, SeatId, SeatKey, SeatLabels, SeatRecord, SeatingCase, ValidatedSeatKey,
        ViewCaseNode, ViewKind, ViewPolicy, compute_seat_view, seat_eligible_for_case,
    };
    use crate::protocol::{
        CaseId, DataMap, ExactJson, FieldName, InstallationSpec, NonEmptyString, ProtocolName,
        RoleName,
    };
    use std::collections::{BTreeMap, BTreeSet};

    const NONE_BOUND: &BTreeSet<RoleName> = &BTreeSet::new();

    struct Case {
        id: CaseId,
        data: DataMap,
        lineage: Vec<(ProtocolName, CaseId)>,
        legacy_scope: Option<&'static str>,
    }

    impl Case {
        fn new(id: &str, lineage: &[(&str, &str)]) -> Self {
            let id = CaseId::new(id).unwrap();
            let lineage = lineage
                .iter()
                .map(|(p, c)| (ProtocolName::new(*p).unwrap(), CaseId::new(*c).unwrap()))
                .collect();
            Self {
                id,
                data: DataMap::new(),
                lineage,
                legacy_scope: None,
            }
        }
        fn with(mut self, field: &str, value: &str) -> Self {
            self.data
                .insert(field.to_owned(), ExactJson::String(value.to_owned()));
            self
        }
        fn seating(&self) -> SeatingCase<'_> {
            SeatingCase {
                id: &self.id,
                data: &self.data,
                lineage: &self.lineage,
                legacy_scope: self.legacy_scope,
                case_bound_roles: NONE_BOUND,
            }
        }
    }

    fn admits(seat: &SeatRecord, case: &Case) -> bool {
        seat.as_active()
            .and_then(|active| seat_eligible_for_case(active, case.seating()))
            .is_some()
    }

    const SPEC_JSON: &str =
        include_str!("../../../../../docs/design/examples/t2-gated-check.spec.json");

    #[test]
    fn each_seat_key_admits_only_its_cases() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let owner = RoleName::new("owner").unwrap();
        let seat = |n, key| {
            let key = ValidatedSeatKey::new(&owner, key, SeatLabels::new(), spec.cases()).unwrap();
            SeatRecord::new(SeatId::from_counter(n), owner.clone(), key)
        };
        let field = |f: &str, v: &str| SeatKey::Field {
            field: FieldName::new(f).unwrap(),
            value: NonEmptyString::new(v).unwrap(),
        };
        let mut by_project = seat(1, field("project", "alpha"));
        let alpha = Case::new("c-1", &[]).with("project", "alpha");
        assert!(admits(&by_project, &alpha));
        assert!(!admits(
            &by_project,
            &Case::new("c-2", &[]).with("project", "beta")
        ));
        assert!(!admits(&by_project, &Case::new("c-3", &[])));
        by_project.close();
        assert!(!admits(&by_project, &alpha));

        let by_scope = seat(2, field("scope", "alpha"));
        let mut old = Case::new("c-4", &[]);
        old.legacy_scope = Some("alpha");
        assert!(admits(&by_scope, &old));
        assert!(!admits(&by_scope, &old.with("scope", "beta")));

        let by_area = seat(
            3,
            SeatKey::Ancestor {
                protocol: ProtocolName::new("area").unwrap(),
                case_id: CaseId::new("a-1").unwrap(),
            },
        );
        let lineage = [("conv", "c-5"), ("outcome", "o-1"), ("area", "a-1")];
        assert!(admits(&by_area, &Case::new("c-5", &lineage)));
        assert!(admits(&by_area, &Case::new("a-1", &[("area", "a-1")])));
        let nested = [("area", "a-2"), ("area", "a-1")];
        assert!(!admits(&by_area, &Case::new("a-2", &nested)));
        assert!(!admits(&by_area, &Case::new("c-6", &[("conv", "c-6")])));

        assert!(admits(&seat(4, SeatKey::All), &Case::new("c-7", &[])));
        assert!(matches!(
            ValidatedSeatKey::new(
                &RoleName::new("missing").unwrap(),
                SeatKey::All,
                SeatLabels::new(),
                spec.cases(),
            ),
            Err(SeatError::UnknownRole { .. })
        ));
    }

    fn mk_node<'a>(
        id: &'a CaseId,
        protocol: &'a ProtocolName,
        parent: Option<&'a CaseId>,
        predecessor: Option<&'a CaseId>,
        data: &'a DataMap,
    ) -> ViewCaseNode<'a> {
        ViewCaseNode {
            seating: SeatingCase {
                id,
                data,
                lineage: &[],
                legacy_scope: None,
                case_bound_roles: NONE_BOUND,
            },
            protocol,
            parent,
            is_closed: predecessor.is_none() && parent.is_none(),
            predecessor,
            policy: if parent.is_some() {
                ViewPolicy::new(ViewKind::Blind)
            } else {
                ViewPolicy::new(ViewKind::Lineage).with_predecessor()
            },
        }
    }

    #[test]
    fn seat_views_lineage_blind_and_all() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let owner = RoleName::new("owner").unwrap();
        let (c1, c2, c3) = (
            CaseId::new("c-1").unwrap(),
            CaseId::new("c-2").unwrap(),
            CaseId::new("c-3").unwrap(),
        );
        let p = ProtocolName::new("release").unwrap();
        let empty = DataMap::new();
        let nodes = BTreeMap::from([
            (c1.clone(), mk_node(&c1, &p, None, None, &empty)),
            (c2.clone(), mk_node(&c2, &p, None, Some(&c1), &empty)),
            (c3.clone(), mk_node(&c3, &p, Some(&c2), None, &empty)),
        ]);
        let bind = |b| ValidatedSeatKey::new(&owner, b, SeatLabels::new(), spec.cases()).unwrap();
        let s_case = SeatRecord::new(
            SeatId::from_counter(2),
            owner.clone(),
            bind(SeatKey::Case {
                case_id: c2.clone(),
            }),
        );
        let view = compute_seat_view(&s_case, &nodes);
        assert_eq!(view.visible_cases().len(), 3);
        let s_blind = SeatRecord::new(
            SeatId::from_counter(3),
            owner.clone(),
            bind(SeatKey::Case {
                case_id: c3.clone(),
            }),
        );
        let bview = compute_seat_view(&s_blind, &nodes);
        assert!(bview.visible_cases().contains(&c3) && bview.visible_cases().contains(&c2));
        assert!(!bview.visible_cases().contains(&c1));
        let s_all = SeatRecord::new(SeatId::from_counter(4), owner.clone(), bind(SeatKey::All));
        assert_eq!(compute_seat_view(&s_all, &nodes).visible_cases().len(), 3);
    }
}
