use telar_core::case::{
    AdmittedAnswer, DebtSubject, Engine, EngineError, OpenDebt, answer_instructions,
};
use telar_core::protocol::{CaseId, DataMap, ExactJson, FactId, FieldProblems, SchemaName};
use telar_core::seat::SeatId;
use telar_core::trail::TrailStore;
use telar_core::world::{Clock, SendVerdict};

#[derive(Debug)]
pub enum SeatAnswerError {
    Shape {
        problems: Box<FieldProblems>,
        guide: Option<String>,
    },
    Refused {
        code: &'static str,
        message: String,
    },
    Engine(Box<EngineError>),
}

impl SeatAnswerError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Shape { .. } => "INVALID_ANSWER_SHAPE",
            Self::Refused { code, .. } => code,
            Self::Engine(err) => err.code(),
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Shape { problems, .. } => format!("invalid answer shape: {problems}"),
            Self::Refused { message, .. } => message.clone(),
            Self::Engine(err) => err.to_string(),
        }
    }

    #[must_use]
    pub fn admission(err: EngineError) -> Self {
        if let EngineError::InvalidAnswerShape { problems, guide } = err {
            return Self::Shape { problems, guide };
        }
        Self::Engine(Box::new(err))
    }
}

const fn refused(code: &'static str, message: String) -> SeatAnswerError {
    SeatAnswerError::Refused { code, message }
}

pub fn admit_as_seat<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    target: &str,
    rendered: String,
    payload: &DataMap,
) -> Result<(CaseId, AdmittedAnswer), SeatAnswerError> {
    let (case_id, debt) = resolve_seat_answer_target(engine, seat_id, target)?;
    let inst = answer_instructions(
        engine
            .spec_for_case(&case_id)
            .unwrap_or_else(|| engine.cases_spec()),
        &debt,
    );
    let variant = (inst.tag.as_ref())
        .and_then(|tag| payload.get(tag))
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    gate_draft(engine, (&case_id, seat_id), (inst.shape, variant), rendered)?;
    let admitted = engine
        .admit_answer(&case_id, seat_id, debt.subject().clone(), payload)
        .map_err(SeatAnswerError::admission)?;
    Ok((case_id, admitted))
}

fn find_open_debt<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    subject: Option<&DebtSubject>,
    variant: Option<&str>,
) -> Result<OpenDebt, SeatAnswerError> {
    let matching: Vec<OpenDebt> = engine
        .seat_answerable(seat_id)
        .into_iter()
        .filter(|d| d.case_id() == case_id && subject.is_none_or(|s| d.subject() == s))
        .collect();
    let covers = |d: &OpenDebt, v: &str| d.variants().is_none_or(|vs| vs.iter().any(|x| x == v));
    let by_variant = variant.and_then(|v| matching.iter().find(|d| covers(d, v)).cloned());
    by_variant
        .or_else(|| matching.into_iter().next())
        .ok_or_else(|| {
            refused(
                "DEBT_NOT_OPEN",
                format!("seat {seat_id} has no open debt on case {case_id}"),
            )
        })
}

pub fn resolve_seat_answer_target<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    seat_id: &SeatId,
    raw_target: &str,
) -> Result<(CaseId, OpenDebt), SeatAnswerError> {
    if raw_target.starts_with("f-") {
        let msg_id =
            FactId::new(raw_target).map_err(|e| refused("INVALID_MESSAGE", e.to_string()))?;
        let subject = DebtSubject::Message(msg_id.clone());
        let debt = engine
            .seat_answerable(seat_id)
            .into_iter()
            .find(|d| d.subject() == &subject)
            .ok_or_else(|| {
                refused(
                    "DEBT_NOT_OPEN",
                    format!("seat {seat_id} has no open debt on message {msg_id}"),
                )
            })?;
        return Ok((debt.case_id().clone(), debt));
    }
    let case_id = CaseId::new(raw_target).map_err(|e| refused("INVALID_CASE", e.to_string()))?;
    let debt = find_open_debt(engine, (&case_id, seat_id), Some(&DebtSubject::State), None)?;
    Ok((case_id, debt))
}

pub fn gate_draft<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    subject: (SchemaName, Option<String>),
    rendered: String,
) -> Result<(), SeatAnswerError> {
    let input = engine
        .draft_send_input(case_id, seat_id, subject, rendered)
        .map_err(|e| SeatAnswerError::Engine(Box::new(e)))?;
    match engine
        .decide_draft(&input)
        .map_err(|e| SeatAnswerError::Engine(Box::new(e)))?
    {
        SendVerdict::Allow => Ok(()),
        SendVerdict::Deny { reason } => Err(refused("SEND_DENIED", reason.as_str().to_owned())),
    }
}
