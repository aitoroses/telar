use super::HostStdError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use telar_core::protocol::{ExactJson, canonicalize_json, sha256_bytes_hex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadStatus {
    Idle,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSnapshot {
    pub id: String,
    pub title: String,
    pub status: ThreadStatus,
    pub turn_marker: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatWork {
    pub seat: String,
    pub debts: Vec<ExactJson>,
    pub unread: Vec<ExactJson>,
    pub standing_only: bool,
}

impl SeatWork {
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.debts.is_empty() || !self.unread.is_empty()
    }

    pub fn digest(&self) -> Result<String, HostStdError> {
        let mut map = BTreeMap::new();
        map.insert(String::from("debts"), ExactJson::Array(self.debts.clone()));
        map.insert(String::from("seat"), ExactJson::String(self.seat.clone()));
        if self.standing_only {
            map.insert(String::from("standingOnly"), ExactJson::Bool(true));
        }
        map.insert(
            String::from("unread"),
            ExactJson::Array(self.unread.clone()),
        );
        let value = ExactJson::Object(map).to_value();
        let canonical = canonicalize_json(&value).map_err(|err| HostStdError::Digest {
            message: err.to_string(),
        })?;
        Ok(sha256_bytes_hex(canonical.as_bytes()))
    }
}

#[must_use]
pub fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NudgePhase {
    Clear,
    WokenOnce,
    Rewoken,
    Stuck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToldRecord {
    pub seat: String,
    pub thread: String,
    pub digest: String,
    pub told_turn: String,
    pub phase: NudgePhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TellKind {
    Work,
    Rewake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassOutcome {
    SkipBusy,
    NoOp,
    RecordOnly {
        record: ToldRecord,
    },
    Tell {
        kind: TellKind,
        digest: String,
        record: ToldRecord,
    },
    MarkStuck {
        record: ToldRecord,
    },
}

pub fn decide_pass(
    prev: Option<&ToldRecord>,
    work: &SeatWork,
    thread: &ThreadSnapshot,
) -> Result<PassOutcome, HostStdError> {
    if thread.status == ThreadStatus::Busy {
        return Ok(PassOutcome::SkipBusy);
    }
    let digest = work.digest()?;
    if !work.has_work() {
        let record = make_record(work, thread, digest, NudgePhase::Clear);
        if prev.is_some_and(|p| p == &record) {
            return Ok(PassOutcome::NoOp);
        }
        return Ok(PassOutcome::RecordOnly { record });
    }
    let Some(prior) = prev.filter(|p| p.digest == digest) else {
        let record = make_record(work, thread, digest.clone(), NudgePhase::WokenOnce);
        return Ok(PassOutcome::Tell {
            kind: TellKind::Work,
            digest,
            record,
        });
    };
    Ok(decide_same_digest(prior, work, thread, digest))
}

fn decide_same_digest(
    prior: &ToldRecord,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    digest: String,
) -> PassOutcome {
    if prior.phase == NudgePhase::Stuck {
        return PassOutcome::NoOp;
    }
    if prior.phase == NudgePhase::Clear {
        let record = make_record(work, thread, digest.clone(), NudgePhase::WokenOnce);
        return PassOutcome::Tell {
            kind: TellKind::Work,
            digest,
            record,
        };
    }
    if thread.turn_marker == prior.told_turn {
        return PassOutcome::NoOp;
    }
    if work.standing_only {
        let record = make_record(work, thread, digest, NudgePhase::WokenOnce);
        return PassOutcome::RecordOnly { record };
    }
    match prior.phase {
        NudgePhase::WokenOnce => {
            let record = make_record(work, thread, digest.clone(), NudgePhase::Rewoken);
            PassOutcome::Tell {
                kind: TellKind::Rewake,
                digest,
                record,
            }
        }
        NudgePhase::Rewoken => {
            let record = make_record(work, thread, digest, NudgePhase::Stuck);
            PassOutcome::MarkStuck { record }
        }
        NudgePhase::Clear | NudgePhase::Stuck => PassOutcome::NoOp,
    }
}

fn make_record(
    work: &SeatWork,
    thread: &ThreadSnapshot,
    digest: String,
    phase: NudgePhase,
) -> ToldRecord {
    ToldRecord {
        seat: work.seat.clone(),
        thread: thread.id.clone(),
        digest,
        told_turn: thread.turn_marker.clone(),
        phase,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telar_core::protocol::parse_exact_json;

    fn idle(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            id: String::from("thread-1"),
            title: String::from("telar acme s-000001 · lead"),
            status: ThreadStatus::Idle,
            turn_marker: turn.to_owned(),
        }
    }

    fn busy(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            status: ThreadStatus::Busy,
            ..idle(turn)
        }
    }

    fn work_with_debt(tag: &str) -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: vec![parse_exact_json(&format!(r#"{{"case":"c-1","shape":"{tag}"}}"#)).unwrap()],
            unread: Vec::new(),
            standing_only: false,
        }
    }

    fn standing_work(tag: &str) -> SeatWork {
        SeatWork {
            standing_only: true,
            ..work_with_debt(tag)
        }
    }

    fn empty_work() -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: Vec::new(),
            unread: Vec::new(),
            standing_only: false,
        }
    }

    #[test]
    fn busy_thread_is_skipped_without_writing_digest() {
        let out = decide_pass(None, &work_with_debt("go"), &busy("0")).unwrap();
        assert_eq!(out, PassOutcome::SkipBusy);
    }

    #[test]
    fn no_repeat_while_turn_in_flight() {
        let work = work_with_debt("go");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record,
            ..
        } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let second = decide_pass(Some(&record), &work, &idle("0")).unwrap();
        assert_eq!(second, PassOutcome::NoOp);
    }

    #[test]
    fn incident_4_rewakes_once_then_marks_stuck_with_no_further_tells() {
        let work = work_with_debt("go");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        assert_eq!(first.phase, NudgePhase::WokenOnce);

        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: second,
            ..
        } = decide_pass(Some(&first), &work, &idle("1")).unwrap()
        else {
            panic!("expected single re-wake");
        };
        assert_eq!(second.phase, NudgePhase::Rewoken);

        assert_eq!(
            decide_pass(Some(&second), &work, &idle("1")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &work, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };
        assert_eq!(stuck.phase, NudgePhase::Stuck);

        assert_eq!(
            decide_pass(Some(&stuck), &work, &idle("2")).unwrap(),
            PassOutcome::NoOp
        );
        assert_eq!(
            decide_pass(Some(&stuck), &work, &idle("3")).unwrap(),
            PassOutcome::NoOp
        );
    }

    #[test]
    fn recurring_identical_work_after_empty_pass_wakes_again_and_clears_stuck() {
        let work = work_with_debt("go");
        let PassOutcome::Tell { record: first, .. } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            decide_pass(Some(&first), &work, &idle("1")).unwrap()
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &work, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };

        let PassOutcome::RecordOnly { record: cleared } =
            decide_pass(Some(&stuck), &empty_work(), &idle("2")).unwrap()
        else {
            panic!("expected empty digest write");
        };
        assert_eq!(cleared.phase, NudgePhase::Clear);

        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: recurred,
            ..
        } = decide_pass(Some(&cleared), &work, &idle("2")).unwrap()
        else {
            panic!("expected recurrence wake");
        };
        assert_eq!(recurred.phase, NudgePhase::WokenOnce);
    }

    #[test]
    fn standing_only_wakes_once_then_records_without_rewake_or_stuck() {
        let standing = standing_work("open");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        assert_eq!(first.phase, NudgePhase::WokenOnce);

        assert_eq!(
            decide_pass(Some(&first), &standing, &idle("0")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::RecordOnly { record: second } =
            decide_pass(Some(&first), &standing, &idle("1")).unwrap()
        else {
            panic!("expected RecordOnly without Rewake");
        };
        assert_eq!(second.phase, NudgePhase::WokenOnce);
        assert_eq!(second.told_turn, "1");

        assert_eq!(
            decide_pass(Some(&second), &standing, &idle("1")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::RecordOnly { record: third } =
            decide_pass(Some(&second), &standing, &idle("2")).unwrap()
        else {
            panic!("expected RecordOnly without MarkStuck");
        };
        assert_eq!(third.phase, NudgePhase::WokenOnce);
        assert_eq!(third.told_turn, "2");
    }

    fn assert_rewakes_then_marks_stuck(prev: &ToldRecord, work: &SeatWork) {
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(Some(prev), work, &idle("1")).unwrap()
        else {
            panic!("expected wake");
        };
        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: second,
            ..
        } = decide_pass(Some(&first), work, &idle("2")).unwrap()
        else {
            panic!("expected rewake");
        };
        assert!(matches!(
            decide_pass(Some(&second), work, &idle("3")).unwrap(),
            PassOutcome::MarkStuck { .. }
        ));
    }

    #[test]
    fn unread_or_non_standing_debt_alongside_standing_still_rewakes_and_marks_stuck() {
        let standing = standing_work("open");
        let PassOutcome::Tell { record: first, .. } =
            decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let with_unread = SeatWork {
            unread: vec![parse_exact_json(r#"{"message":"f-1"}"#).unwrap()],
            standing_only: false,
            ..standing.clone()
        };
        assert_rewakes_then_marks_stuck(&first, &with_unread);

        let with_blocking = SeatWork {
            debts: vec![
                standing.debts[0].clone(),
                parse_exact_json(r#"{"case":"c-2","shape":"go"}"#).unwrap(),
            ],
            unread: Vec::new(),
            standing_only: false,
            seat: standing.seat,
        };
        assert_rewakes_then_marks_stuck(&first, &with_blocking);
    }

    #[test]
    fn blocking_stuck_to_standing_with_identical_debt_clears_stuck() {
        let blocking = work_with_debt("note");
        let PassOutcome::Tell { record: first, .. } =
            decide_pass(None, &blocking, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            decide_pass(Some(&first), &blocking, &idle("1")).unwrap()
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &blocking, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };
        assert_eq!(stuck.phase, NudgePhase::Stuck);

        let standing = standing_work("note");
        assert_eq!(standing.debts, blocking.debts);
        assert_eq!(standing.unread, Vec::new());
        assert_eq!(blocking.unread, Vec::new());

        let outcome = decide_pass(Some(&stuck), &standing, &idle("2")).unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: reset,
            ..
        } = outcome
        else {
            panic!("expected TellKind::Work clearing Stuck, got {outcome:?}");
        };
        assert_eq!(reset.phase, NudgePhase::WokenOnce);
        assert_ne!(reset.digest, stuck.digest);
        assert_ne!(standing.digest().unwrap(), blocking.digest().unwrap());
    }

    #[test]
    fn standing_to_blocking_with_identical_debt_and_same_turn_emits_work() {
        let standing = standing_work("note");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: woken,
            ..
        } = decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial standing wake");
        };
        assert_eq!(woken.phase, NudgePhase::WokenOnce);

        let blocking = work_with_debt("note");
        assert_eq!(blocking.debts, standing.debts);
        assert_eq!(blocking.unread, Vec::new());
        assert_eq!(standing.unread, Vec::new());

        let outcome = decide_pass(Some(&woken), &blocking, &idle("0")).unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: transitioned,
            ..
        } = outcome
        else {
            panic!("expected TellKind::Work on blocking transition, got {outcome:?}");
        };
        assert_eq!(transitioned.phase, NudgePhase::WokenOnce);
        assert_ne!(transitioned.digest, woken.digest);
        assert_ne!(blocking.digest().unwrap(), standing.digest().unwrap());
    }
}
