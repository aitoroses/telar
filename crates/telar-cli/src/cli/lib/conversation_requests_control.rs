use super::{
    Binding, Commit, ConversationRequests, Journal, RESERVE, ROWS_MAX, Reason, Receipt, Row, State,
    Target, WorkOutcome, bounded, conflict, control_fingerprint, guard_seat_in,
};

type OpenControl = (Binding, String, String);
type CommittedControl = (Binding, String, String, Commit);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Aim {
    Running,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum Interrupt {
    Stored(Receipt),
    Accepted,
}

fn control_state(journal: &Journal, attempt: &str, aim: Aim) -> State {
    let open = journal
        .requests
        .iter()
        .any(|r| matches!(r.state, State::Control { .. }));
    if aim == Aim::Gone || open {
        return State::Refusing {
            reason: Reason::Stale,
        };
    }
    let launch = journal.requests.iter().find_map(|r| match &r.state {
        State::Executing { launch, .. } => Some(launch.clone()),
        State::Pending { .. }
        | State::Prepared { .. }
        | State::Settled { .. }
        | State::Refused { .. }
        | State::Refusing { .. }
        | State::Indeterminate { .. }
        | State::Control { .. } => None,
    });
    State::Control {
        attempt: attempt.to_owned(),
        launch,
        commit: None,
    }
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "the file-size ceiling keeps this half of the journal in its own file"
)]
impl ConversationRequests {
    pub(in super::super) fn begin_interrupt(
        &self,
        (binding, id): (&Binding, &str),
        target: &Target,
        attempt: &str,
        aim: Aim,
    ) -> Result<Interrupt, String> {
        self.admissible(binding, id)?;
        if !bounded(attempt) {
            return Err(String::from("REFUSED: the attempt id is invalid"));
        }
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let fp = control_fingerprint(binding, id, &target.0, attempt);
        if let Some(row) = journal.requests.iter().find(|r| r.is(binding, id)) {
            if row.target != target.0 || row.fingerprint != fp {
                return Err(conflict());
            }
            return row.confirmed(&binding.seat).map(Interrupt::Stored);
        }
        if journal.requests.len() >= ROWS_MAX {
            return Err(String::from("REFUSED: the seat holds too many requests"));
        }
        let state = control_state(&journal, attempt, aim);
        let refused = matches!(state, State::Refusing { .. });
        journal.requests.push(Row {
            surface: binding.surface.clone(),
            generation: binding.generation.clone(),
            id: id.to_owned(),
            target: target.0.clone(),
            fingerprint: fp,
            state,
        });
        self.store(&journal, RESERVE)?;
        if refused {
            self.finish_refusing(&mut journal, None)?;
            return Ok(Interrupt::Stored(Receipt::Refused(Reason::Stale)));
        }
        Ok(Interrupt::Accepted)
    }

    pub(in super::super) fn refuse_control(
        &self,
        (binding, id): (&Binding, &str),
    ) -> Result<Receipt, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        match &row.state {
            State::Refused {
                reason: Reason::Stale,
            } => return row.confirmed(&binding.seat),
            State::Control { .. } => {}
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => return Err(conflict()),
        }
        row.state = State::Refusing {
            reason: Reason::Stale,
        };
        self.store(&journal, 0)?;
        self.finish_refusing(&mut journal, None)?;
        Ok(Receipt::Refused(Reason::Stale))
    }

    pub(in super::super) fn settle_control(
        &self,
        (binding, id): (&Binding, &str),
        attempt: &str,
        (work, outcome): (&str, WorkOutcome),
    ) -> Result<Receipt, String> {
        self.admissible(binding, id)?;
        if !bounded(work) {
            return Err(String::from("REFUSED: the work id is invalid"));
        }
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        match &row.state {
            State::Settled {
                launch: l, work: w, ..
            } if l == attempt && w == work => return row.confirmed(&binding.seat),
            State::Control { attempt: a, .. } if a == attempt => {}
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. }
            | State::Control { .. } => return Err(conflict()),
        }
        row.state = State::Settled {
            launch: attempt.to_owned(),
            work: work.to_owned(),
            outcome: Some(outcome.as_str().to_owned()),
            echo: None,
        };
        let receipt = row.confirmed(&binding.seat)?;
        self.store(&journal, 0).map(|()| receipt)
    }

    pub(in super::super) fn commit_control(
        &self,
        (binding, id): (&Binding, &str),
        commit: &Commit,
    ) -> Result<(), String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        match &mut row.state {
            State::Control { commit: held, .. } => {
                if held.as_ref() == Some(commit) {
                    return Ok(());
                }
                if held.is_some() {
                    return Err(conflict());
                }
                *held = Some(commit.clone());
            }
            State::Settled { .. } | State::Refused { .. } => return Ok(()),
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => return Err(conflict()),
        }
        self.store(&journal, 0)
    }

    pub(in super::super) fn committed_controls(
        &self,
        seat: &str,
    ) -> Result<Vec<CommittedControl>, String> {
        let journal = self.load(seat)?;
        Ok(journal
            .requests
            .iter()
            .filter_map(|r| match &r.state {
                State::Control {
                    attempt,
                    commit: Some(commit),
                    ..
                } => Some((
                    journal.binding(r),
                    r.id.clone(),
                    attempt.clone(),
                    commit.clone(),
                )),
                State::Pending { .. }
                | State::Prepared { .. }
                | State::Executing { .. }
                | State::Settled { .. }
                | State::Refused { .. }
                | State::Refusing { .. }
                | State::Indeterminate { .. }
                | State::Control { .. } => None,
            })
            .collect())
    }

    pub(in super::super) fn open_controls(&self, seat: &str) -> Result<Vec<OpenControl>, String> {
        let journal = self.load(seat)?;
        Ok(journal
            .requests
            .iter()
            .filter_map(|r| match &r.state {
                State::Control { attempt, .. } => {
                    Some((journal.binding(r), r.id.clone(), attempt.clone()))
                }
                State::Pending { .. }
                | State::Prepared { .. }
                | State::Executing { .. }
                | State::Settled { .. }
                | State::Refused { .. }
                | State::Refusing { .. }
                | State::Indeterminate { .. } => None,
            })
            .collect())
    }
}
