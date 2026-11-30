use crate::protocol::{
    CaseId, CasesSpec, DataMap, LabelKey, LabelValue, NonEmptyString, ProtocolName, RoleName,
    SeatLabel,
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
    #[error("binding: all requires role {role} default view to be all")]
    AllBindingRequiresAllView { role: String },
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
pub enum SeatBinding {
    Case { case_id: CaseId },
    Scope { scope: NonEmptyString },
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSeatBinding {
    binding: SeatBinding,
    labels: SeatLabels,
}

impl ValidatedSeatBinding {
    pub fn new(
        role: &RoleName,
        binding: SeatBinding,
        labels: SeatLabels,
        spec: &CasesSpec,
    ) -> Result<Self, SeatError> {
        let Some(policy) = spec.roles().get(role) else {
            return Err(SeatError::UnknownRole {
                role: role.as_str().to_owned(),
            });
        };
        if matches!(binding, SeatBinding::All) && policy.kind() != ViewKind::All {
            return Err(SeatError::AllBindingRequiresAllView {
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
    pub const fn as_binding(&self) -> &SeatBinding {
        &self.binding
    }
    #[must_use]
    pub const fn labels(&self) -> &SeatLabels {
        &self.labels
    }
    #[must_use]
    pub fn into_parts(self) -> (SeatBinding, SeatLabels) {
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
    binding: SeatBinding,
    labels: SeatLabels,
    holder: SeatHolder,
    work: BTreeSet<NonEmptyString>,
    phase: SeatPhase,
}

impl SeatRecord {
    #[must_use]
    pub fn new(id: SeatId, role: RoleName, binding: ValidatedSeatBinding) -> Self {
        let (binding, labels) = binding.into_parts();
        Self {
            id,
            role,
            binding,
            labels,
            holder: SeatHolder::new(),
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
    pub const fn binding(&self) -> &SeatBinding {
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

#[derive(Debug, Clone, Copy)]
pub struct SeatingCase<'a> {
    pub id: &'a CaseId,
    pub scope: Option<&'a str>,
    pub case_bound_roles: &'a BTreeSet<RoleName>,
}

fn binding_admits(seat: &SeatRecord, case: SeatingCase<'_>) -> bool {
    let case_bound = case.case_bound_roles.contains(seat.role());
    match seat.binding() {
        SeatBinding::Case { case_id } => case_id == case.id,
        SeatBinding::Scope { scope } => !case_bound && case.scope == Some(scope.as_str()),
        SeatBinding::All => !case_bound,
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
}

#[derive(Debug, Clone, Copy)]
pub struct ViewCaseNode<'a> {
    pub id: &'a CaseId,
    pub protocol: &'a ProtocolName,
    pub parent: Option<&'a CaseId>,
    pub scope: Option<&'a str>,
    pub is_closed: bool,
    pub predecessor: Option<&'a CaseId>,
    pub data: &'a DataMap,
    pub policy: ViewPolicy,
    pub case_bound_roles: &'a BTreeSet<RoleName>,
}

impl<'a> ViewCaseNode<'a> {
    const fn seating(&self) -> SeatingCase<'a> {
        SeatingCase {
            id: self.id,
            scope: self.scope,
            case_bound_roles: self.case_bound_roles,
        }
    }
}

#[must_use]
pub fn compute_seat_view(
    seat: &SeatRecord,
    nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
) -> SeatView {
    let anchors = nodes.values().filter(|n| binding_admits(seat, n.seating()));
    let mut visible = BTreeSet::new();
    for node in anchors {
        match node.policy.kind() {
            ViewKind::All => visible.extend(nodes.keys().cloned()),
            ViewKind::Blind => {
                visible.insert(node.id.clone());
                if let Some(p) = node.parent
                    && nodes.contains_key(p)
                {
                    visible.insert(p.clone());
                }
            }
            ViewKind::Lineage => collect_lineage(node, nodes, &mut visible),
        }
    }
    let case_data = visible
        .iter()
        .filter_map(|id| nodes.get(id).map(|n| (id.clone(), n.data.clone())))
        .collect();
    SeatView {
        visible_cases: visible,
        case_data,
    }
}

fn collect_lineage(
    anchor: &ViewCaseNode<'_>,
    nodes: &BTreeMap<CaseId, ViewCaseNode<'_>>,
    visible: &mut BTreeSet<CaseId>,
) {
    let mut cur = Some(anchor.id);
    while let Some(id) = cur {
        if !visible.insert(id.clone()) {
            break;
        }
        cur = nodes.get(id).and_then(|n| n.parent);
    }
    let mut queue = VecDeque::from([anchor.id.clone()]);
    while let Some(pid) = queue.pop_front() {
        for child in nodes.values().filter(|n| n.parent == Some(&pid)) {
            if visible.insert(child.id.clone()) {
                queue.push_back(child.id.clone());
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
        SeatBinding, SeatError, SeatId, SeatLabels, SeatRecord, SeatingCase, ValidatedSeatBinding,
        ViewCaseNode, ViewKind, ViewPolicy, compute_seat_view, seat_eligible_for_case,
    };
    use crate::protocol::{
        CaseId, DataMap, InstallationSpec, NonEmptyString, ProtocolName, RoleName,
    };
    use std::collections::{BTreeMap, BTreeSet};

    const NONE_BOUND: &BTreeSet<RoleName> = &BTreeSet::new();

    fn is_seat_eligible(seat: &SeatRecord, case_id: &CaseId, case_scope: Option<&str>) -> bool {
        let case = SeatingCase {
            id: case_id,
            scope: case_scope,
            case_bound_roles: NONE_BOUND,
        };
        seat.as_active()
            .and_then(|active| seat_eligible_for_case(active, case))
            .is_some()
    }

    const SPEC_JSON: &str =
        include_str!("../../../../../docs/design/examples/t2-gated-check.spec.json");

    #[test]
    fn seat_binding_eligibility_and_views() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let owner = RoleName::new("owner").unwrap();
        let all_b =
            ValidatedSeatBinding::new(&owner, SeatBinding::All, SeatLabels::new(), spec.cases())
                .unwrap();
        let (c1, c2) = (CaseId::new("c-1").unwrap(), CaseId::new("c-2").unwrap());
        let alpha = NonEmptyString::new("alpha").unwrap();
        let scope_b = ValidatedSeatBinding::new(
            &owner,
            SeatBinding::Scope { scope: alpha },
            SeatLabels::new(),
            spec.cases(),
        )
        .unwrap();
        let mut s_scope = SeatRecord::new(SeatId::from_counter(1), owner.clone(), scope_b);
        assert!(is_seat_eligible(&s_scope, &c1, Some("alpha")));
        assert!(!is_seat_eligible(&s_scope, &c2, Some("beta")));
        s_scope.close();
        assert!(!is_seat_eligible(&s_scope, &c1, Some("alpha")));
        assert!(matches!(
            ValidatedSeatBinding::new(
                &RoleName::new("missing").unwrap(),
                SeatBinding::All,
                SeatLabels::new(),
                spec.cases(),
            ),
            Err(SeatError::UnknownRole { .. })
        ));
        let s_all = SeatRecord::new(SeatId::from_counter(2), owner, all_b);
        assert!(is_seat_eligible(&s_all, &c2, None));
    }

    fn mk_node<'a>(
        id: &'a CaseId,
        protocol: &'a ProtocolName,
        parent: Option<&'a CaseId>,
        predecessor: Option<&'a CaseId>,
        data: &'a DataMap,
    ) -> ViewCaseNode<'a> {
        ViewCaseNode {
            id,
            protocol,
            parent,
            scope: Some("alpha"),
            is_closed: predecessor.is_none() && parent.is_none(),
            predecessor,
            data,
            policy: if parent.is_some() {
                ViewPolicy::new(ViewKind::Blind)
            } else {
                ViewPolicy::new(ViewKind::Lineage).with_predecessor()
            },
            case_bound_roles: NONE_BOUND,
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
        let bind =
            |b| ValidatedSeatBinding::new(&owner, b, SeatLabels::new(), spec.cases()).unwrap();
        let s_case = SeatRecord::new(
            SeatId::from_counter(2),
            owner.clone(),
            bind(SeatBinding::Case {
                case_id: c2.clone(),
            }),
        );
        let view = compute_seat_view(&s_case, &nodes);
        assert_eq!(view.visible_cases().len(), 3);
        let s_blind = SeatRecord::new(
            SeatId::from_counter(3),
            owner.clone(),
            bind(SeatBinding::Case {
                case_id: c3.clone(),
            }),
        );
        let bview = compute_seat_view(&s_blind, &nodes);
        assert!(bview.visible_cases().contains(&c3) && bview.visible_cases().contains(&c2));
        assert!(!bview.visible_cases().contains(&c1));
        let s_all = SeatRecord::new(
            SeatId::from_counter(4),
            owner.clone(),
            bind(SeatBinding::All),
        );
        assert_eq!(compute_seat_view(&s_all, &nodes).visible_cases().len(), 3);
    }
}
