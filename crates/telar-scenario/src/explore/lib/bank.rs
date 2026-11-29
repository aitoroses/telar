use std::collections::BTreeMap;
use telar_core::case::{CaseSnapshot, OpenDebt, answer_instructions};
use telar_core::protocol::{
    AckDecl, CaseId, CasesSpec, DataMap, ExactJson, MessageKindName, ProtocolName, RoleName,
    StateName,
};
use telar_core::trail::{AnswerShape, Entry, Fact, FactId};

type Place = (ProtocolName, StateName);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Banked {
    place: Place,
    role: RoleName,
    shape: AnswerShape,
    payload: DataMap,
}

pub(super) type Variant = (Option<String>, Vec<DataMap>);

#[derive(Debug)]
pub(super) struct Bank(Vec<Banked>);

impl Bank {
    pub(super) fn from_entries(spec: &CasesSpec, entries: &[Entry]) -> Self {
        let mut cases: BTreeMap<CaseId, Place> = BTreeMap::new();
        let mut kinds: BTreeMap<FactId, MessageKindName> = BTreeMap::new();
        let mut banked = Vec::new();
        for entry in entries {
            let fact = entry.fact();
            let place = fact.case_id().and_then(|id| cases.get(id));
            let found = place.and_then(|place| {
                let (role, shape, payload) = paid(spec, &place.0, &kinds, fact)?;
                Some(Banked {
                    place: place.clone(),
                    role,
                    shape,
                    payload,
                })
            });
            if let Some(found) = found.filter(|b| !banked.contains(b)) {
                banked.push(found);
            }
            if let Fact::CaseOpened {
                case_id, protocol, ..
            } = fact
                && let Some(proto) = spec.protocols().get(protocol)
            {
                cases.insert(case_id.clone(), (protocol.clone(), proto.start.clone()));
            }
            if let Fact::StepTaken { case_id, to, .. } = fact
                && let Some(place) = cases.get_mut(case_id)
            {
                place.1 = to.clone();
            }
            if let Fact::MessageRecorded { message_kind, .. } = fact {
                kinds.insert(entry.id().clone(), message_kind.clone());
            }
        }
        Self(banked)
    }

    pub(super) fn variants(
        &self,
        spec: &CasesSpec,
        snapshot: &CaseSnapshot,
        debt: &OpenDebt,
    ) -> Vec<Variant> {
        let shown = answer_instructions(spec, debt);
        let variants: Vec<Option<String>> = match debt.variants() {
            Some(listed) => listed.iter().cloned().map(Some).collect(),
            None if !shown.variants.is_empty() => shown.variants.into_iter().map(Some).collect(),
            None => vec![None],
        };
        let place = (snapshot.protocol().clone(), snapshot.state().clone());
        let fits =
            |b: &&Banked| b.place == place && &b.role == debt.role() && &b.shape == debt.shape();
        let tagged = |b: &Banked, variant: &Option<String>| match (shown.tag.as_deref(), variant) {
            (Some(tag), Some(v)) => b.payload.get(tag) == Some(&ExactJson::String(v.clone())),
            (None, _) | (_, None) => true,
        };
        let of = |v: Option<String>| {
            let found = self.0.iter().filter(fits).filter(|b| tagged(b, &v));
            let payloads = found.map(|b| b.payload.clone()).collect();
            (v, payloads)
        };
        variants.into_iter().map(of).collect()
    }
}

fn paid(
    spec: &CasesSpec,
    protocol: &ProtocolName,
    kinds: &BTreeMap<FactId, MessageKindName>,
    fact: &Fact,
) -> Option<(RoleName, AnswerShape, DataMap)> {
    if let Fact::AnswerRecorded {
        role,
        shape,
        payload,
        ..
    } = fact
    {
        return Some((role.clone(), shape.clone(), payload.clone()));
    }
    let Fact::MessageAcked {
        message,
        role,
        payload,
        ..
    } = fact
    else {
        return None;
    };
    let AckDecl::Answer { shape, .. } = spec.effective_ack(protocol, kinds.get(message)?) else {
        return None;
    };
    Some((
        role.clone(),
        AnswerShape::from_ack_schema(shape),
        payload.clone(),
    ))
}
