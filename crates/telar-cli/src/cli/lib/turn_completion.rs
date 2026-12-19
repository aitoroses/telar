use super::acp_client::turn_work_id;
use super::conversation_auth::{Binding, generation};
use super::conversation_echo::{EchoInterval, check_interval};
use super::conversation_requests::bounded;
use super::home::{InstallationHome, RunnerErrorRecord, state_err};
use super::sealed::{UnsealError, seal, unseal};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use telar_core::protocol::{CaseId, NonEmptyString, parse_exact_json};
use telar_core::trail::{Work, WorkEvidence, WorkOutcome};
use telar_powers::files::FilesError;
use telar_std::host::{ActiveLease, StuckReason, TurnRecord};

const FORMAT: &str = "telar.completion/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SubmitLocator {
    pub(super) surface: String,
    pub(super) generation: String,
    pub(super) request_id: String,
    pub(super) launch: String,
    pub(super) session: String,
}

impl SubmitLocator {
    pub(super) fn binding(&self, instance: &str, seat: &str) -> Binding {
        Binding {
            instance: instance.to_owned(),
            surface: self.surface.clone(),
            seat: seat.to_owned(),
            generation: self.generation.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct InterruptLocator {
    pub(super) surface: String,
    pub(super) generation: String,
    pub(super) request_id: String,
    pub(super) attempt: String,
    #[serde(default)]
    pub(super) sent: bool,
}

pub(super) enum LaunchOrigin<'a> {
    Wake(&'a TurnRecord),
    Submit(&'a SubmitLocator),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Launch {
    pub(super) instance: String,
    pub(super) seat: String,
    pub(super) ordinal: u64,
    pub(super) start_seq: u64,
    pub(super) profile: String,
    pub(super) session: Option<String>,
    pub(super) grant: Option<ActiveLease>,
    pub(super) prior: Option<TurnRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) woken: Option<TurnRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) submit: Option<SubmitLocator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) interrupt: Option<InterruptLocator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Charge {
    pub(super) id: String,
    pub(super) started_at: String,
    pub(super) ended_at: String,
    pub(super) evidence: Option<String>,
    pub(super) cases: Vec<String>,
    pub(super) outcome: String,
    pub(super) profile: String,
    pub(super) session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct StagedNotice {
    pub(super) storage_key: String,
    pub(super) episode: String,
    pub(super) seat: String,
    pub(super) role: String,
    pub(super) cases: Vec<String>,
    pub(super) reason: StuckReason,
    pub(super) last_reply: Option<String>,
    pub(super) runner_episode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Failure {
    pub(super) record: TurnRecord,
    pub(super) prior: Option<RunnerErrorRecord>,
    pub(super) error: RunnerErrorRecord,
    pub(super) clears: bool,
    pub(super) notices: Vec<StagedNotice>,
    pub(super) logged: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SubmitEffects {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) record: Option<Box<TurnRecord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) limited_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) echo: Option<EchoInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Effects {
    Settled { record: Box<TurnRecord> },
    Failed(Box<Failure>),
    Limited { until: i64, next_index: usize },
    Submit(Box<SubmitEffects>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Ready {
    pub(super) launch: Launch,
    pub(super) work: Charge,
    pub(super) served: Vec<String>,
    pub(super) observed_ms: i64,
    pub(super) holder: BTreeMap<String, String>,
    pub(super) runtime: BTreeMap<String, String>,
    pub(super) reply: Option<String>,
    pub(super) effects: Effects,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) deferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Staged {
    Resolving(Box<Launch>),
    Ready(Box<Ready>),
}

pub(super) fn completion_conflict(seat: &str, detail: &str) -> String {
    format!("COMPLETION_CONFLICT: seat {seat}: {detail}; the seat stays blocked")
}

fn slot(seat: &str) -> String {
    format!("completions/{seat}.json")
}

fn outcome_of(raw: &str) -> Result<WorkOutcome, String> {
    WorkOutcome::parse(raw).ok_or_else(|| format!("its charge has outcome {raw:?}"))
}

impl Charge {
    pub(super) fn from_work(work: &Work) -> Result<Self, String> {
        let outcome = work.outcome.ok_or("its charge has no outcome")?;
        let evidence = work.evidence.as_ref();
        Ok(Self {
            id: work.id.as_str().to_owned(),
            started_at: work.started_at.as_str().to_owned(),
            ended_at: work.ended_at.as_str().to_owned(),
            evidence: evidence.map(|e| e.to_exact_json().to_json_string()),
            cases: work.cases.iter().map(|c| c.as_str().to_owned()).collect(),
            outcome: outcome.as_str().to_owned(),
            profile: work
                .profile
                .as_ref()
                .map(|p| p.as_str().to_owned())
                .ok_or("its charge has no profile")?,
            session: work.session.as_ref().map(|s| s.as_str().to_owned()),
        })
    }

    pub(super) fn to_work(&self) -> Result<Work, String> {
        let ne =
            |s: &str| NonEmptyString::new(s).map_err(|e| format!("its charge is invalid: {e}"));
        let evidence = self.evidence.as_deref().map(|raw| {
            let exact =
                parse_exact_json(raw).map_err(|e| format!("its evidence is invalid: {e}"))?;
            WorkEvidence::from_wire_json(&exact, "work-recorded")
                .map_err(|e| format!("its evidence is invalid: {e}"))
        });
        let cases = self.cases.iter().map(|c| CaseId::new(c.as_str()));
        Ok(Work {
            id: ne(&self.id)?,
            started_at: ne(&self.started_at)?,
            ended_at: ne(&self.ended_at)?,
            evidence: evidence.transpose()?,
            cases: cases
                .collect::<Result<_, _>>()
                .map_err(|e| format!("its charge names a bad case: {e}"))?,
            outcome: Some(outcome_of(&self.outcome)?),
            profile: Some(ne(&self.profile)?),
            session: self.session.as_deref().map(ne).transpose()?,
        })
    }
}

impl Launch {
    pub(super) fn owner(&self) -> &str {
        self.session.as_deref().unwrap_or(&self.seat)
    }

    pub(super) fn origin(&self) -> Result<LaunchOrigin<'_>, String> {
        match (&self.woken, &self.submit) {
            (Some(woken), None) => Ok(LaunchOrigin::Wake(woken)),
            (None, Some(submit)) => Ok(LaunchOrigin::Submit(submit)),
            (Some(_), Some(_)) => Err(String::from(
                "its completion record mixes wake and submit launch origins",
            )),
            (None, None) => Err(String::from("its completion record names no launch origin")),
        }
    }

    fn check(&self, home: &InstallationHome, seat: &str) -> Result<(), String> {
        if self.seat != seat {
            return Err(format!("its completion record names seat {}", self.seat));
        }
        if self.instance != home.name {
            return Err(format!("its completion record names {}", self.instance));
        }
        if self.ordinal == 0 || self.prior.as_ref().is_some_and(|p| p.seat != seat) {
            return Err(String::from("its completion record names no launch"));
        }
        if let Some(i) = &self.interrupt {
            let fields = [&i.surface, &i.generation, &i.request_id, &i.attempt];
            if !fields.into_iter().map(String::as_str).all(bounded) {
                return Err(String::from("its interrupt locator is invalid"));
            }
        }
        match self.origin()? {
            LaunchOrigin::Wake(woken) => {
                if woken.seat != seat {
                    return Err(format!("its completion record names seat {}", woken.seat));
                }
            }
            LaunchOrigin::Submit(submit) => {
                let fields = [
                    submit.surface.as_str(),
                    submit.generation.as_str(),
                    submit.request_id.as_str(),
                    submit.launch.as_str(),
                    submit.session.as_str(),
                ];
                if !fields.into_iter().all(bounded) {
                    return Err(String::from("its submit launch locator is invalid"));
                }
                if self.session.as_deref() != Some(submit.session.as_str())
                    || generation(&self.profile, &submit.session) != submit.generation
                {
                    return Err(String::from(
                        "its submit launch session does not match its binding",
                    ));
                }
            }
        }
        Ok(())
    }
}

const fn expected(effects: &Effects) -> &'static [WorkOutcome] {
    match effects {
        Effects::Settled { .. } => &[
            WorkOutcome::Done,
            WorkOutcome::Asked,
            WorkOutcome::Cancelled,
        ],
        Effects::Failed(_) => &[WorkOutcome::Failed],
        Effects::Limited { .. } => &[WorkOutcome::Limited],
        Effects::Submit { .. } => &[
            WorkOutcome::Done,
            WorkOutcome::Asked,
            WorkOutcome::Cancelled,
            WorkOutcome::Failed,
            WorkOutcome::Limited,
        ],
    }
}

impl Ready {
    fn check(&self, home: &InstallationHome, seat: &str) -> Result<(), String> {
        self.launch.check(home, seat)?;
        let work = self.work.to_work()?;
        let canonical = turn_work_id(self.launch.owner(), self.launch.ordinal);
        let profile = work.profile.as_ref().map(NonEmptyString::as_str);
        let session = work.session.as_ref().map(NonEmptyString::as_str);
        if work.id.as_str() != canonical
            || profile != Some(self.launch.profile.as_str())
            || session != self.launch.session.as_deref()
        {
            return Err(format!("its charge {} is not turn {canonical}", work.id));
        }
        let outcome = outcome_of(&self.work.outcome)?;
        if !expected(&self.effects).contains(&outcome) {
            return Err(format!("its {} charge has other effects", outcome.as_str()));
        }
        self.check_effects(seat, outcome)
    }

    fn check_effects(&self, seat: &str, outcome: WorkOutcome) -> Result<(), String> {
        let origin = self.launch.origin()?;
        let record = match (origin, &self.effects) {
            (LaunchOrigin::Wake(_), Effects::Submit { .. }) => {
                return Err(String::from("its wake launch carries submit effects"));
            }
            (
                LaunchOrigin::Submit(_),
                Effects::Settled { .. } | Effects::Failed(_) | Effects::Limited { .. },
            ) => return Err(String::from("its submit launch carries wake effects")),
            (LaunchOrigin::Wake(_), Effects::Limited { until, .. })
                if *until <= self.observed_ms =>
            {
                return Err(String::from(
                    "its limited deadline is not after the observation",
                ));
            }
            (LaunchOrigin::Wake(_), Effects::Limited { .. }) => return Ok(()),
            (LaunchOrigin::Wake(_), Effects::Settled { record }) => Some(record.as_ref()),
            (LaunchOrigin::Wake(_), Effects::Failed(failure)) => Some(&failure.record),
            (LaunchOrigin::Submit(_), Effects::Submit(submit)) => {
                let valid_limit = match (outcome == WorkOutcome::Limited, submit.limited_until) {
                    (true, Some(until)) => until > self.observed_ms,
                    (false, None) => true,
                    (true, None) | (false, Some(_)) => false,
                };
                if !valid_limit {
                    return Err(String::from("its submit cooldown disagrees with outcome"));
                }
                if let Some(interval) = &submit.echo {
                    check_interval(interval)?;
                }
                submit.record.as_deref()
            }
        };
        if let Some(record) = record
            && record.seat != seat
        {
            return Err(format!("its turn record names seat {}", record.seat));
        }
        Ok(())
    }
}

fn decode(home: &InstallationHome, seat: &str, raw: &str) -> Result<Staged, String> {
    let staged: Staged = unseal(FORMAT, raw).map_err(|e| match e {
        UnsealError::Malformed(detail) => format!("its completion record is malformed: {detail}"),
        UnsealError::Format(found) => format!("its completion record has format {found:?}"),
        UnsealError::Checksum => String::from("its completion record fails its checksum"),
    })?;
    match &staged {
        Staged::Resolving(launch) => launch.check(home, seat)?,
        Staged::Ready(ready) => ready.check(home, seat)?,
    }
    Ok(staged)
}

pub(super) fn load(home: &InstallationHome, seat: &str) -> Result<Option<Staged>, String> {
    let read = home.state_files()?.read_to_string(&slot(seat));
    let raw = match read {
        Ok(raw) => raw,
        Err(FilesError::NotFound { .. }) => return Ok(None),
        Err(e) => {
            return Err(completion_conflict(
                seat,
                &format!("its completion record is unreadable: {e}"),
            ));
        }
    };
    decode(home, seat, &raw)
        .map(Some)
        .map_err(|detail| completion_conflict(seat, &detail))
}

fn unwritable(e: &FilesError) -> String {
    format!("its completion record cannot be written: {e}")
}

pub(super) fn create(
    home: &InstallationHome,
    seat: &str,
    launch: &Launch,
) -> Result<String, String> {
    let text = seal(FORMAT, &Staged::Resolving(Box::new(launch.clone())))?;
    let files = home.state_files()?;
    if !files
        .write_new_string(&slot(seat), &text)
        .map_err(|e| unwritable(&e))?
    {
        return Err(String::from("another completion record is staged"));
    }
    Ok(text)
}

pub(super) fn promote(
    home: &InstallationHome,
    seat: &str,
    own: &str,
    ready: &Ready,
) -> Result<(), String> {
    ready.check(home, seat)?;
    let files = home.state_files()?;
    let held = files
        .read_to_string(&slot(seat))
        .map_err(|e| format!("its completion record is unreadable: {e}"))?;
    if held != own {
        return Err(String::from(
            "its completion record changed while it resolved",
        ));
    }
    let text = seal(FORMAT, &Staged::Ready(Box::new(ready.clone())))?;
    files
        .replace_string(&slot(seat), &text)
        .map_err(|e| unwritable(&e))
}

pub(super) fn remove(home: &InstallationHome, seat: &str) -> Result<(), String> {
    let files = home.state_files()?;
    files.remove_file(&slot(seat)).map(drop).map_err(state_err)
}

pub(super) fn staged_seats(home: &InstallationHome) -> Result<Vec<String>, String> {
    let files = home.state_files()?;
    if !files.probe_exists("completions").map_err(state_err)? {
        return Ok(Vec::new());
    }
    let names = files.list_files("completions").map_err(state_err)?;
    let seats = names.iter().filter_map(|n| n.strip_suffix(".json"));
    Ok(seats.map(str::to_owned).collect())
}

pub(super) fn has_slot(home: &InstallationHome, seat: &str) -> Result<bool, String> {
    home.state_files()?
        .probe_exists(&slot(seat))
        .map_err(state_err)
}
