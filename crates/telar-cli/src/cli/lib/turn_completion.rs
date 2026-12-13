use super::acp_client::turn_work_id;
use super::home::{InstallationHome, RunnerErrorRecord, state_err};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use telar_core::protocol::{
    CaseId, NonEmptyString, canonicalize_json, parse_exact_json, sha256_hex,
};
use telar_core::trail::{Work, WorkEvidence, WorkOutcome};
use telar_powers::files::FilesError;
use telar_std::host::{ActiveLease, StuckReason, TurnRecord};

const FORMAT: &str = "telar.completion/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    format: String,
    checksum: String,
    body: Value,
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
    pub(super) woken: TurnRecord,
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
pub(super) enum Effects {
    Settled { record: Box<TurnRecord> },
    Failed(Box<Failure>),
    Limited { until: i64, next_index: usize },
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

    fn check(&self, home: &InstallationHome, seat: &str) -> Result<(), String> {
        if self.seat != seat || self.woken.seat != seat {
            return Err(format!("its completion record names seat {}", self.seat));
        }
        if self.instance != home.name {
            return Err(format!("its completion record names {}", self.instance));
        }
        if self.ordinal == 0 || self.prior.as_ref().is_some_and(|p| p.seat != seat) {
            return Err(String::from("its completion record names no launch"));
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
        let record = match &self.effects {
            Effects::Limited { until, .. } if *until <= self.observed_ms => {
                return Err(String::from(
                    "its limited deadline is not after the observation",
                ));
            }
            Effects::Limited { .. } => return Ok(()),
            Effects::Settled { record } => record,
            Effects::Failed(failure) => &failure.record,
        };
        if record.seat != seat {
            return Err(format!("its turn record names seat {}", record.seat));
        }
        Ok(())
    }
}

fn decode(home: &InstallationHome, seat: &str, raw: &str) -> Result<Staged, String> {
    let envelope: Envelope = serde_json::from_str(raw)
        .map_err(|e| format!("its completion record is malformed: {e}"))?;
    if envelope.format != FORMAT {
        return Err(format!(
            "its completion record has format {:?}",
            envelope.format
        ));
    }
    let canonical = canonicalize_json(&envelope.body).map_err(|e| e.to_string())?;
    if sha256_hex(&canonical) != envelope.checksum {
        return Err(String::from("its completion record fails its checksum"));
    }
    let staged: Staged = serde_json::from_value(envelope.body)
        .map_err(|e| format!("its completion record is malformed: {e}"))?;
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

fn encode(staged: &Staged) -> Result<String, String> {
    let body = serde_json::to_value(staged).map_err(|e| e.to_string())?;
    let canonical = canonicalize_json(&body).map_err(|e| e.to_string())?;
    let envelope = Envelope {
        format: FORMAT.to_owned(),
        checksum: sha256_hex(&canonical),
        body,
    };
    serde_json::to_string(&envelope).map_err(|e| e.to_string())
}

fn unwritable(e: &FilesError) -> String {
    format!("its completion record cannot be written: {e}")
}

pub(super) fn create(
    home: &InstallationHome,
    seat: &str,
    launch: &Launch,
) -> Result<String, String> {
    let text = encode(&Staged::Resolving(Box::new(launch.clone())))?;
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
    let text = encode(&Staged::Ready(Box::new(ready.clone())))?;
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
