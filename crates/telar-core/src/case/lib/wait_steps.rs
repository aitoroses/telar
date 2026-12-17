use super::effects::step_open_child_blocked;
use super::steps::step_bound_blocked;
use super::{CaseRecord, CaseTable};
use crate::protocol::{
    CasesHash, CasesSpec, CheckKind, NeedSpec, ProtocolSpec, StepSpec, ValidatorRegistry,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(super) enum WaitQuery<'a> {
    Checks(&'a CasesSpec),
    Children,
    Cases,
}

impl<'a> WaitQuery<'a> {
    pub(super) fn steps(
        self,
        tables: (&'a BTreeMap<CasesHash, CasesSpec>, &'a CaseTable),
        proto: &'a ProtocolSpec,
        rec: &'a CaseRecord,
        validators: &'a ValidatorRegistry,
    ) -> impl Iterator<Item = &'a StepSpec> {
        proto.steps.iter().filter(move |step| {
            step.from == rec.snapshot.state
                && (self.matches(&step.needs)
                    || (matches!(self, Self::Children)
                        && proto.is_final(&step.to)
                        && !step.cancels_children()))
                && !step_bound_blocked(rec, step)
                && !step_open_child_blocked(tables, (&rec.snapshot.id, step), validators)
        })
    }

    fn matches(self, needs: &[NeedSpec]) -> bool {
        needs.iter().any(|need| match need {
            NeedSpec::Any { of } => self.matches(of),
            NeedSpec::Check { check, .. } => matches!(self, Self::Checks(spec)
                if spec.checks().get(check).is_some_and(|decl| decl.kind == CheckKind::Observed)),
            NeedSpec::Children { .. } => matches!(self, Self::Children | Self::Cases),
            NeedSpec::CasesEnded { .. } | NeedSpec::Slot { .. } | NeedSpec::Parent(_) => {
                matches!(self, Self::Cases)
            }
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => false,
        })
    }
}
