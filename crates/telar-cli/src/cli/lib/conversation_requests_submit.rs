use super::{
    Binding, Candidate, Commit, ConversationRequests, EchoInterval, EchoWitness, RESERVE, Reason,
    Receipt, State, SubmitClaim, SubmitLink, WorkOutcome, Write, bounded, check_interval,
    check_witness, conflict, guard_seat_in,
};

type CommittedRow = (Binding, String, SubmitLink, Commit);

#[expect(
    clippy::multiple_inherent_impl,
    reason = "the file-size ceiling keeps this half of the journal in its own file"
)]
impl ConversationRequests {
    pub(in super::super) fn claim_pending(
        &self,
        candidate: &Candidate,
        link: SubmitLink,
        witness: Option<EchoWitness>,
    ) -> Result<Option<SubmitClaim>, String> {
        self.admissible(&candidate.binding, &candidate.id)?;
        if !link.strings().into_iter().all(bounded) || link.ordinal == 0 {
            return Err(String::from("REFUSED: the launch or work id is invalid"));
        }
        if let Some(w) = &witness {
            check_witness(w).map_err(|e| format!("REFUSED: {e}"))?;
        }
        let _guard = guard_seat_in(&self.state_dir, &candidate.binding.seat)?;
        let mut journal = self.load(&candidate.binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let Some(row) = journal
            .requests
            .iter_mut()
            .find(|r| r.is(&candidate.binding, &candidate.id))
        else {
            return Ok(None);
        };
        let State::Pending { text } = &row.state else {
            return Ok(None);
        };
        if row.target != candidate.target.0 || *text != candidate.text {
            return Ok(None);
        }
        let launch = link.launch.clone();
        row.state = State::Prepared {
            text: text.clone(),
            link: link.clone(),
            witness,
        };
        self.store(&journal, RESERVE)?;
        Ok(Some(SubmitClaim { launch, link }))
    }

    pub(in super::super) fn publish_dispatch(
        &self,
        (binding, id, expected): (&Binding, &str, &SubmitLink),
    ) -> Result<(), String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        let (link, witness) = match &row.state {
            State::Prepared {
                link, witness: w, ..
            } if link == expected => (link.clone(), w.clone()),
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Control { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => {
                return Err(String::from(
                    "REFUSED: the request is not prepared for this launch",
                ));
            }
        };
        row.state = State::Executing {
            launch: link.launch.clone(),
            witness,
            link: Some(link),
            commit: None,
        };
        let Err(err) = self.store(&journal, 0) else {
            return Ok(());
        };
        let published = self.load(&binding.seat).is_ok_and(|j| {
            j.requests.iter().any(|r| {
                r.is(binding, id)
                    && matches!(&r.state, State::Executing { link: Some(l), .. } if l == expected)
            })
        });
        if published { Ok(()) } else { Err(err) }
    }

    pub(in super::super) fn indeterminate_orphans(&self, seat: &str) -> Result<bool, String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        let mut moved = false;
        for row in &mut journal.requests {
            if let State::Executing { launch, .. } = &row.state {
                row.state = State::Indeterminate {
                    launch: launch.clone(),
                };
                moved = true;
            }
        }
        if moved {
            self.store(&journal, 0)?;
        }
        Ok(moved)
    }

    pub(in super::super) fn commit_work(
        &self,
        (binding, id, launch): (&Binding, &str, &str),
        commit: &Commit,
    ) -> Result<(), String> {
        self.admissible(binding, id)?;
        if !bounded(&commit.work) || WorkOutcome::parse(&commit.outcome).is_none() {
            return Err(String::from("REFUSED: the commitment is invalid"));
        }
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        match &mut row.state {
            State::Executing {
                launch: l,
                commit: held,
                ..
            } if l == launch => {
                if held.as_ref() == Some(commit) {
                    return Ok(());
                }
                if held.is_some() {
                    return Err(conflict());
                }
                *held = Some(commit.clone());
            }
            State::Settled { launch: l, .. } if l == launch => return Ok(()),
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. }
            | State::Control { .. } => return Err(conflict()),
        }
        self.store(&journal, 0)
    }

    pub(in super::super) fn committed(&self, seat: &str) -> Result<Vec<CommittedRow>, String> {
        let journal = self.load(seat)?;
        Ok(journal
            .requests
            .iter()
            .filter_map(|r| match &r.state {
                State::Executing {
                    link: Some(link),
                    commit: Some(commit),
                    ..
                } => Some((
                    journal.binding(r),
                    r.id.clone(),
                    link.clone(),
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

    pub(in super::super) fn requeue_prepared(&self, seat: &str) -> Result<bool, String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        let mut moved = false;
        for row in &mut journal.requests {
            if let State::Prepared { text, .. } = &row.state {
                row.state = State::Pending { text: text.clone() };
                moved = true;
            }
        }
        if moved {
            self.store(&journal, 0)?;
        }
        Ok(moved)
    }

    pub(in super::super) fn resolve_settled(
        &self,
        (binding, id): (&Binding, &str),
        (launch, work): (&str, &str),
        outcome: WorkOutcome,
        echo: Option<EchoInterval>,
    ) -> Result<Receipt, String> {
        self.admissible(binding, id)?;
        if !bounded(launch) || !bounded(work) {
            return Err(String::from("REFUSED: the launch or work id is invalid"));
        }
        if let Some(interval) = &echo {
            check_interval(interval).map_err(|e| format!("REFUSED: {e}"))?;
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
            } if l == launch && w == work => return row.confirmed(&binding.seat),
            State::Executing { launch: l, .. } | State::Indeterminate { launch: l }
                if l == launch => {}
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Control { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => return Err(conflict()),
        }
        row.state = State::Settled {
            launch: launch.to_owned(),
            work: work.to_owned(),
            outcome: Some(outcome.as_str().to_owned()),
            echo,
        };
        let receipt = row.confirmed(&binding.seat)?;
        self.store(&journal, 0).map(|()| receipt)
    }

    pub(in super::super) fn refuse_pending_launch_failed(
        &self,
        binding: &Binding,
        id: &str,
        mut err: Option<&mut (dyn Write + '_)>,
    ) -> Result<bool, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, err.as_deref_mut())?;
        let Some(row) = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id) && matches!(r.state, State::Pending { .. }))
        else {
            return Ok(false);
        };
        row.state = State::Refusing {
            reason: Reason::LaunchFailed,
        };
        self.store(&journal, 0)?;
        self.finish_refusing(&mut journal, err).map(|()| true)
    }

    pub(in super::super) fn refuse_executing(
        &self,
        (binding, id, launch): (&Binding, &str, &str),
        reason: Reason,
        mut err: Option<&mut (dyn Write + '_)>,
    ) -> Result<bool, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, err.as_deref_mut())?;
        let row = journal
            .requests
            .iter_mut()
            .find(|r| r.is(binding, id))
            .ok_or_else(|| String::from("REFUSED: no such request"))?;
        match &row.state {
            State::Refused { reason: r } if *r == reason => return Ok(false),
            State::Executing { launch: l, .. } if l == launch => {}
            State::Prepared { link, .. } if link.launch == launch => {}
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Control { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => return Err(conflict()),
        }
        row.state = State::Refusing { reason };
        self.store(&journal, 0)?;
        self.finish_refusing(&mut journal, err).map(|()| true)
    }

    pub(in super::super) fn has_executing_match(
        &self,
        (binding, id): (&Binding, &str),
        (launch, work): (&str, &str),
        (ordinal, profile, session): (u64, &str, &str),
    ) -> Result<bool, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let journal = self.load(&binding.seat)?;
        Ok(journal.requests.iter().any(|r| {
            r.is(binding, id)
                && match &r.state {
                    State::Executing {
                        launch: l,
                        link: Some(link),
                        ..
                    } => l == launch && link.agrees((work, ordinal), (profile, session)),
                    State::Executing { launch: l, .. } | State::Indeterminate { launch: l } => {
                        l == launch
                    }
                    State::Settled {
                        launch: l, work: w, ..
                    } => l == launch && w == work,
                    State::Pending { .. }
                    | State::Prepared { .. }
                    | State::Control { .. }
                    | State::Refused { .. }
                    | State::Refusing { .. } => false,
                }
        }))
    }

    pub(in super::super) fn executing_witness(
        &self,
        binding: &Binding,
        id: &str,
        launch: &str,
    ) -> Result<Option<EchoWitness>, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let journal = self.load(&binding.seat)?;
        Ok(journal.requests.iter().find_map(|r| {
            if !r.is(binding, id) {
                return None;
            }
            match &r.state {
                State::Executing {
                    launch: l,
                    witness: Some(w),
                    ..
                } if l == launch => Some(w.clone()),
                State::Pending { .. }
                | State::Prepared { .. }
                | State::Control { .. }
                | State::Executing { .. }
                | State::Settled { .. }
                | State::Refused { .. }
                | State::Refusing { .. }
                | State::Indeterminate { .. } => None,
            }
        }))
    }
}
