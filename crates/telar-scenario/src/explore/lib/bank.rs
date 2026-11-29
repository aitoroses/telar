use std::collections::BTreeMap;
use telar_core::case::{CaseSnapshot, DebtSubject, OpenDebt};
use telar_core::protocol::{CaseId, CasesSpec, DataMap, ProtocolName, RoleName, StateName};
use telar_core::trail::{AnswerShape, Entry, Fact};

type Places = BTreeMap<CaseId, (ProtocolName, StateName)>;

struct Banked {
    protocol: ProtocolName,
    state: Option<StateName>,
    role: RoleName,
    shape: Option<AnswerShape>,
    variant: Option<String>,
    payload: DataMap,
}

pub(super) struct Bank(Vec<Banked>);

impl Bank {
    pub(super) fn from_entries(spec: &CasesSpec, entries: &[Entry]) -> Self {
        let mut at = Places::new();
        let mut banked = Vec::new();
        for fact in entries.iter().map(Entry::fact) {
            banked.extend(banked_of(spec, &at, fact));
            track(spec, &mut at, fact);
        }
        Self(banked)
    }

    pub(super) fn payloads(&self, snapshot: &CaseSnapshot, debt: &OpenDebt) -> Vec<DataMap> {
        let fits = |b: &&Banked| {
            let place = match debt.subject() {
                DebtSubject::State => {
                    b.state.as_ref() == Some(snapshot.state())
                        && b.shape.as_ref() == Some(debt.shape())
                }
                DebtSubject::Message(_) => b.state.is_none(),
            };
            let variant = debt
                .variants()
                .is_none_or(|vs| b.variant.as_ref().is_some_and(|v| vs.contains(v)));
            place && variant && &b.protocol == snapshot.protocol() && &b.role == debt.role()
        };
        let mut out: Vec<DataMap> = Vec::new();
        for b in self.0.iter().filter(fits) {
            if !out.contains(&b.payload) {
                out.push(b.payload.clone());
            }
        }
        out
    }
}

fn variant_of(
    spec: &CasesSpec,
    (protocol, state, role): (&ProtocolName, &StateName, &RoleName),
    payload: &DataMap,
) -> Option<String> {
    let proto = spec.protocols().get(protocol)?;
    let admitted = proto
        .role_answer_shapes
        .get(&(state.clone(), role.clone()))?;
    let tag = payload.get(admitted.tag()?)?;
    tag.as_str().map(str::to_owned)
}

fn track(spec: &CasesSpec, at: &mut Places, fact: &Fact) {
    if let Fact::CaseOpened {
        case_id, protocol, ..
    } = fact
        && let Some(proto) = spec.protocols().get(protocol)
    {
        at.insert(case_id.clone(), (protocol.clone(), proto.start.clone()));
    }
    if let Fact::StepTaken { case_id, to, .. } = fact
        && let Some(place) = at.get_mut(case_id)
    {
        place.1 = to.clone();
    }
}

fn banked_of(spec: &CasesSpec, at: &Places, fact: &Fact) -> Option<Banked> {
    if let Fact::AnswerRecorded {
        case_id,
        role,
        shape,
        payload,
        ..
    } = fact
    {
        let (protocol, state) = at.get(case_id)?;
        return Some(Banked {
            protocol: protocol.clone(),
            state: Some(state.clone()),
            role: role.clone(),
            shape: Some(shape.clone()),
            variant: variant_of(spec, (protocol, state, role), payload),
            payload: payload.clone(),
        });
    }
    let Fact::MessageAcked {
        case_id,
        role,
        payload,
        ..
    } = fact
    else {
        return None;
    };
    let (protocol, _) = at.get(case_id)?;
    Some(Banked {
        protocol: protocol.clone(),
        state: None,
        role: role.clone(),
        shape: None,
        variant: None,
        payload: payload.clone(),
    })
}
