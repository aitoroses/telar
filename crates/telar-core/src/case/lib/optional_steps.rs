use super::engine_ops::variant_step;
use super::queries::{Listing, OpenDebt, compute_seat_debts};
use super::refusal::step_guide;
use super::{CasePhase, CaseRecord, CaseTable, Seams};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, ProtocolName, RoleName, SchemaName, StateName, StepName, StepSpec,
};
use crate::seat::{ActiveSeat, SeatId, SeatRecord, seat_eligible_for_case};
use std::collections::BTreeMap;

type StepVariantsMap<'a> = BTreeMap<StepName, (&'a StepSpec, Vec<String>)>;
type ShapeVariants = (Option<SchemaName>, Option<Vec<String>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalStep {
    pub role: RoleName,
    pub case_id: CaseId,
    pub protocol: ProtocolName,
    pub state: StateName,
    pub step: StepName,
    pub to: Option<StateName>,
    pub shape: Option<SchemaName>,
    pub variants: Option<Vec<String>>,
    pub guide: Option<String>,
    pub is_withdraw: bool,
}

pub(super) fn compute_seat_optional_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    seat_id: &SeatId,
    (validators, evaluators): Seams<'_>,
) -> Vec<OptionalStep> {
    let Some(active) = table.seats.get(seat_id).and_then(SeatRecord::as_active) else {
        return Vec::new();
    };
    let mut by_key: BTreeMap<(CaseId, StepName), OptionalStep> = BTreeMap::new();
    let answerable = compute_seat_debts(
        artifacts,
        table,
        (seat_id, Listing::OptionalOnly),
        (validators, &mut *evaluators),
    );
    for debt in answerable.iter().filter(|d| d.is_optional()) {
        collect_debt_optional_steps(artifacts, table, debt, &mut by_key);
    }
    collect_withdraw_optional_steps(artifacts, table, active, &mut by_key);
    by_key.into_values().collect()
}

fn collect_debt_optional_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    debt: &OpenDebt,
    out: &mut BTreeMap<(CaseId, StepName), OptionalStep>,
) {
    let Some(rec) = table.cases.get(debt.case_id()) else {
        return;
    };
    let Some(spec) = artifacts.get(rec.snapshot.spec_version()) else {
        return;
    };
    let shape = SchemaName::new(debt.shape().as_str()).ok();
    let Some(vs) = debt.variants() else {
        if let Ok((_, step)) = variant_step(spec, rec, debt.role(), None) {
            insert_step(out, rec, debt, step, (shape, None));
        }
        return;
    };
    let mut grouped: StepVariantsMap<'_> = BTreeMap::new();
    for v in vs {
        if let Ok((_, step)) = variant_step(spec, rec, debt.role(), Some(v.as_str())) {
            let entry = grouped
                .entry(step.name.clone())
                .or_insert_with(|| (step, Vec::new()));
            if !entry.1.contains(v) {
                entry.1.push(v.clone());
            }
        }
    }
    for (_, (step, variants)) in grouped {
        insert_step(out, rec, debt, step, (shape.clone(), Some(variants)));
    }
}

fn insert_step(
    out: &mut BTreeMap<(CaseId, StepName), OptionalStep>,
    rec: &CaseRecord,
    debt: &OpenDebt,
    step: &StepSpec,
    (shape, variants): ShapeVariants,
) {
    let key = (debt.case_id().clone(), step.name.clone());
    out.entry(key)
        .and_modify(|existing| merge_variants(&mut existing.variants, variants.as_deref()))
        .or_insert_with(|| OptionalStep {
            role: debt.role().clone(),
            case_id: debt.case_id().clone(),
            protocol: rec.snapshot.protocol().clone(),
            state: rec.snapshot.state().clone(),
            step: step.name.clone(),
            to: Some(step.to.clone()),
            shape,
            variants,
            guide: step_guide(step, rec.snapshot.data()),
            is_withdraw: false,
        });
}

fn merge_variants(existing: &mut Option<Vec<String>>, incoming: Option<&[String]>) {
    let (Some(mine), Some(theirs)) = (existing, incoming) else {
        return;
    };
    for v in theirs {
        if !mine.contains(v) {
            mine.push(v.clone());
        }
    }
}

fn collect_withdraw_optional_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    active: ActiveSeat<'_>,
    out: &mut BTreeMap<(CaseId, StepName), OptionalStep>,
) {
    let Ok(withdraw_name) = StepName::new("withdraw") else {
        return;
    };
    for (case_id, rec) in &table.cases {
        if rec.snapshot.phase() != CasePhase::Open {
            continue;
        }
        if seat_eligible_for_case(active, rec.seating()).is_none() {
            continue;
        }
        let Some(proto) = artifacts
            .get(rec.snapshot.spec_version())
            .and_then(|s| s.protocols().get(rec.snapshot.protocol()))
        else {
            continue;
        };
        let Some(withdraw) = &proto.withdraw else {
            continue;
        };
        if !withdraw.allows_role(active.role())
            || !withdraw.allows_state(rec.snapshot.state(), proto)
        {
            continue;
        }
        let guide = withdraw
            .guide
            .as_ref()
            .map(|g| g.render_lenient(rec.snapshot.data()));
        out.insert(
            (case_id.clone(), withdraw_name.clone()),
            OptionalStep {
                role: active.role().clone(),
                case_id: case_id.clone(),
                protocol: rec.snapshot.protocol().clone(),
                state: rec.snapshot.state().clone(),
                step: withdraw_name.clone(),
                to: None,
                shape: None,
                variants: None,
                guide,
                is_withdraw: true,
            },
        );
    }
}
