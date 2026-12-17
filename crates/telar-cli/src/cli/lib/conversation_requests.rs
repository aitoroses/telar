use super::conversation_auth::{Binding, hex};
use super::conversation_echo::{EchoInterval, EchoWitness, check_interval, check_witness};
use super::home::{InstallationHome, files_for_dir};
use super::sealed::{UnsealError, seal, unseal};
use super::seat_state::guard_seat_in;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use telar_core::trail::WorkOutcome;
use telar_powers::files::{
    FilesError, FilesPower, list_private_names, read_durable_private, remove_private,
    replace_private,
};

const FORMAT: &str = "telar.conversation-requests/1";
const TARGET: &str = "telar.conversation-target/1";
const DIR: &str = "requests";
const REPORTS_DIR: &str = "host-refusals";
const REPORT_MAX: u64 = 512;
const ID_MAX: usize = 128;
const TEXT_MAX: usize = 1_048_576;
const ROWS_MAX: usize = 256;
const FILE_MAX: usize = 8_388_608;
const RESERVE: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    SecondPending,
    Held,
    SeatEnded,
    Revoked,
    SessionChanged,
    LaunchFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Invalidation {
    SeatEnded,
    Revoked,
    SessionChanged,
}

impl From<Invalidation> for Reason {
    fn from(reason: Invalidation) -> Self {
        match reason {
            Invalidation::SeatEnded => Self::SeatEnded,
            Invalidation::Revoked => Self::Revoked,
            Invalidation::SessionChanged => Self::SessionChanged,
        }
    }
}

impl TryFrom<Reason> for Invalidation {
    type Error = String;

    fn try_from(reason: Reason) -> Result<Self, Self::Error> {
        match reason {
            Reason::SeatEnded => Ok(Self::SeatEnded),
            Reason::Revoked => Ok(Self::Revoked),
            Reason::SessionChanged => Ok(Self::SessionChanged),
            Reason::Held | Reason::SecondPending | Reason::LaunchFailed => Err(String::from(
                "REFUSED: admission-only reason cannot invalidate a pending request",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receipt {
    Pending,
    Executing,
    Settled { work: String },
    Refused(Reason),
    Indeterminate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target(String);

impl Target {
    #[must_use]
    pub fn new(profile: &str, session: &str, authority: &str) -> Self {
        Self(digest(&[TARGET, profile, session, authority]))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub binding: Binding,
    pub id: String,
    pub target: Target,
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    instance: String,
    seat: String,
    requests: Vec<Row>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    surface: String,
    generation: String,
    id: String,
    target: String,
    fingerprint: String,
    state: State,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RequestRowInfo {
    pub(super) receipt: Receipt,
    pub(super) outcome: Option<WorkOutcome>,
    pub(super) echo: Option<EchoInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubmitLink {
    pub(super) launch: String,
    pub(super) work: String,
    pub(super) ordinal: u64,
    pub(super) profile: String,
    pub(super) session: String,
}

impl SubmitLink {
    pub(super) fn new(
        (launch, work, ordinal): (&str, &str, u64),
        (profile, session): (&str, &str),
    ) -> Self {
        Self {
            launch: launch.to_owned(),
            work: work.to_owned(),
            ordinal,
            profile: digest(&["telar.conversation-link/1", "profile", profile]),
            session: digest(&["telar.conversation-link/1", "session", session]),
        }
    }

    fn strings(&self) -> [&str; 4] {
        [&self.launch, &self.work, &self.profile, &self.session]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubmitClaim {
    pub(super) launch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum State {
    Pending {
        text: String,
    },
    Prepared {
        text: String,
        link: SubmitLink,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        witness: Option<EchoWitness>,
    },
    Executing {
        launch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        witness: Option<EchoWitness>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<SubmitLink>,
    },
    Settled {
        launch: String,
        work: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        echo: Option<EchoInterval>,
    },
    Refused {
        reason: Reason,
    },
    Refusing {
        reason: Reason,
    },
    Indeterminate {
        launch: String,
    },
}

fn digest(fields: &[&str]) -> String {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update(u64::try_from(field.len()).unwrap_or(u64::MAX).to_be_bytes());
        hash.update(field.as_bytes());
    }
    hex(&hash.finalize())
}

fn fingerprint(b: &Binding, id: &str, target: &str, text: &str) -> String {
    digest(&[
        "telar.conversation-request/1",
        &b.instance,
        &b.surface,
        &b.seat,
        &b.generation,
        id,
        "submit",
        target,
        text,
    ])
}

pub(super) fn bounded(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= ID_MAX
        && text.trim() == text
        && !text.chars().any(char::is_control)
}

fn is_seat(seat: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !seat.is_empty() && seat.len() <= ID_MAX && seat.chars().all(plain)
}

pub(super) fn blocked(seat: &str, detail: &str) -> String {
    format!("REQUESTS_BLOCKED: seat {seat}: {detail}; its requests stay blocked")
}

fn refusal_note(seat: &str, reason: Reason) -> String {
    let why = match reason {
        Reason::SeatEnded => "the seat ended",
        Reason::Revoked => "its surface authority was revoked",
        Reason::SessionChanged => "its session changed",
        Reason::Held => "a terminal holds the seat",
        Reason::SecondPending => "another request is live",
        Reason::LaunchFailed => "its launch failed before sending",
    };
    format!("seat {seat}: its conversation request is refused: {why}")
}

fn locator_note(seat: &str) -> String {
    format!("seat {seat}: conversation refusal report recorded in {REPORTS_DIR}/")
}

fn report_name(seat: &str, index: usize) -> String {
    format!("{seat}.{index}.log")
}

fn conflict() -> String {
    String::from("CONFLICT: the request differs from the one recorded under its id")
}

impl State {
    fn links(&self) -> Vec<&str> {
        match self {
            Self::Pending { .. } | Self::Refused { .. } | Self::Refusing { .. } => Vec::new(),
            Self::Prepared { link, .. } => link.strings().to_vec(),
            Self::Executing {
                launch,
                link: Some(link),
                ..
            } => [vec![launch.as_str()], link.strings().to_vec()].concat(),
            Self::Executing { launch, .. } | Self::Indeterminate { launch } => vec![launch],
            Self::Settled { launch, work, .. } => vec![launch, work],
        }
    }

    fn check_extra(&self) -> Result<(), String> {
        match self {
            Self::Prepared {
                witness: Some(w), ..
            }
            | Self::Executing {
                witness: Some(w), ..
            } => check_witness(w),
            Self::Settled { outcome, echo, .. } => {
                if let Some(raw) = outcome
                    && WorkOutcome::parse(raw).is_none()
                {
                    return Err(String::from("its settled outcome is invalid"));
                }
                if let Some(interval) = echo {
                    check_interval(interval)?;
                }
                Ok(())
            }
            Self::Pending { .. }
            | Self::Prepared { witness: None, .. }
            | Self::Executing { witness: None, .. }
            | Self::Refused { .. }
            | Self::Refusing { .. }
            | Self::Indeterminate { .. } => Ok(()),
        }
    }
}

impl Row {
    fn is(&self, binding: &Binding, id: &str) -> bool {
        self.surface == binding.surface && self.generation == binding.generation && self.id == id
    }

    const fn active(&self) -> bool {
        matches!(
            self.state,
            State::Pending { .. }
                | State::Prepared { .. }
                | State::Executing { .. }
                | State::Indeterminate { .. }
        )
    }

    const fn refusing(&self) -> Option<Reason> {
        match self.state {
            State::Refusing { reason } => Some(reason),
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Indeterminate { .. } => None,
        }
    }

    const fn unresolved_send(&self) -> bool {
        matches!(
            self.state,
            State::Executing { .. } | State::Indeterminate { .. }
        )
    }

    const fn barrier(&self) -> bool {
        self.active() || self.refusing().is_some()
    }

    const fn needs_reconcile(&self) -> bool {
        matches!(self.state, State::Pending { .. } | State::Refusing { .. })
    }

    fn receipt(&self) -> Option<Receipt> {
        match &self.state {
            State::Pending { .. } | State::Prepared { .. } => Some(Receipt::Pending),
            State::Executing { .. } => Some(Receipt::Executing),
            State::Settled { work, .. } => Some(Receipt::Settled { work: work.clone() }),
            State::Refused { reason } => Some(Receipt::Refused(*reason)),
            State::Refusing { .. } => None,
            State::Indeterminate { .. } => Some(Receipt::Indeterminate),
        }
    }

    fn confirmed(&self, seat: &str) -> Result<Receipt, String> {
        self.receipt()
            .ok_or_else(|| blocked(seat, "its refusal report is pending"))
    }
}

impl Journal {
    fn binding(&self, row: &Row) -> Binding {
        Binding {
            instance: self.instance.clone(),
            surface: row.surface.clone(),
            seat: self.seat.clone(),
            generation: row.generation.clone(),
        }
    }

    fn check_row(&self, row: &Row) -> Result<(), String> {
        let keys = [
            &row.surface,
            &row.generation,
            &row.id,
            &row.target,
            &row.fingerprint,
        ];
        if !keys
            .map(String::as_str)
            .into_iter()
            .chain(row.state.links())
            .all(bounded)
        {
            return Err(String::from("it names an invalid request"));
        }
        row.state.check_extra()?;
        let (State::Pending { text } | State::Prepared { text, .. }) = &row.state else {
            return Ok(());
        };
        let sealed = fingerprint(&self.binding(row), &row.id, &row.target, text);
        if text.is_empty() || text.len() > TEXT_MAX || sealed != row.fingerprint {
            return Err(String::from("its pending request fails its fingerprint"));
        }
        Ok(())
    }

    fn check(&self, instance: &str, seat: &str) -> Result<(), String> {
        if self.instance != instance || self.seat != seat {
            return Err(String::from("it names another installation or seat"));
        }
        if self.requests.len() > ROWS_MAX {
            return Err(String::from("it holds more requests than allowed"));
        }
        let mut keys = BTreeSet::new();
        for row in &self.requests {
            self.check_row(row)?;
            if !keys.insert((&row.surface, &row.generation, &row.id)) {
                return Err(String::from("it records one request twice"));
            }
        }
        let active = self.requests.iter().filter(|r| r.active()).count();
        if active > 1 {
            return Err(String::from("it holds more than one live request"));
        }
        let mut refusing = self.requests.iter().filter_map(Row::refusing);
        if let Some(reason) = refusing.next() {
            if refusing.next().is_some() {
                return Err(String::from("it holds more than one unconfirmed refusal"));
            }
            let valid = match reason {
                Reason::Held => true,
                Reason::SecondPending => active == 1,
                Reason::SeatEnded
                | Reason::Revoked
                | Reason::SessionChanged
                | Reason::LaunchFailed => active == 0,
            };
            if !valid {
                return Err(String::from("it holds an invalid refusal combination"));
            }
        }
        Ok(())
    }
}

fn slot(seat: &str) -> String {
    format!("{seat}.json")
}

#[derive(Debug, Clone)]
pub struct ConversationRequests {
    state_dir: PathBuf,
    instance: String,
}

impl ConversationRequests {
    #[must_use]
    pub fn open(state_dir: &Path, instance: &str) -> Self {
        Self {
            state_dir: state_dir.to_path_buf(),
            instance: instance.to_owned(),
        }
    }

    pub(super) fn for_home(home: &InstallationHome) -> Self {
        Self::open(&home.state_dir, &home.name)
    }

    fn files(&self) -> Result<FilesPower, String> {
        files_for_dir(&self.state_dir.join(DIR))
    }

    fn load(&self, seat: &str) -> Result<Journal, String> {
        let empty = Journal {
            instance: self.instance.clone(),
            seat: seat.to_owned(),
            requests: Vec::new(),
        };
        let present = files_for_dir(&self.state_dir)?.probe_exists(DIR);
        if !present.map_err(|_err| blocked(seat, "its journal is unreadable"))? {
            return Ok(empty);
        }
        let limit = u64::try_from(FILE_MAX).unwrap_or(u64::MAX);
        let raw = match read_durable_private(&self.files()?, &slot(seat), limit) {
            Ok(raw) => raw,
            Err(FilesError::NotFound { .. }) => return Ok(empty),
            Err(_) => return Err(blocked(seat, "its journal is unreadable")),
        };
        let raw =
            String::from_utf8(raw).map_err(|_err| blocked(seat, "its journal is malformed"))?;
        let journal: Journal = unseal(FORMAT, &raw).map_err(|e| match e {
            UnsealError::Malformed(_) => blocked(seat, "its journal is malformed"),
            UnsealError::Format(_) => blocked(seat, "its journal has an unsupported format"),
            UnsealError::Checksum => blocked(seat, "its journal fails its checksum"),
        })?;
        journal
            .check(&self.instance, seat)
            .map_err(|d| blocked(seat, &format!("its journal is invalid: {d}")))?;
        Ok(journal)
    }

    fn store(&self, journal: &Journal, reserve: usize) -> Result<(), String> {
        let seat = &journal.seat;
        let text = seal(FORMAT, journal)?;
        if text.len().saturating_add(reserve) > FILE_MAX {
            return Err(format!(
                "REFUSED: the request journal of seat {seat} is full"
            ));
        }
        replace_private(&self.files()?, &slot(seat), text.as_bytes())
            .map_err(|_err| blocked(seat, "its journal cannot be written"))
    }

    pub(super) fn admissible(&self, binding: &Binding, id: &str) -> Result<(), String> {
        let named = bounded(&binding.surface) && bounded(&binding.generation);
        if binding.instance != self.instance || !is_seat(&binding.seat) || !named {
            return Err(String::from(
                "STALE_BINDING: the binding names no seat of this installation",
            ));
        }
        if !bounded(id) {
            return Err(String::from("REFUSED: the request id is invalid"));
        }
        Ok(())
    }

    pub fn submit(
        &self,
        binding: &Binding,
        id: &str,
        target: &Target,
        text: &str,
    ) -> Result<Receipt, String> {
        self.record((binding, id), target, text, None)
    }

    fn publish_report(&self, seat: &str, index: usize, reason: Reason) -> Result<(), String> {
        if !is_seat(seat) || index >= ROWS_MAX {
            return Err(blocked(seat, "its refusal report address is invalid"));
        }
        #[cfg(test)]
        fault::hit(fault::Step::Report, &self.state_dir, seat, index)?;
        let reports = files_for_dir(&self.state_dir.join(REPORTS_DIR))?;
        let name = report_name(seat, index);
        let expected = format!("{}\n", refusal_note(seat, reason));
        match read_durable_private(&reports, &name, REPORT_MAX) {
            Ok(raw) if raw == expected.as_bytes() => {}
            Ok(_) => return Err(blocked(seat, "its refusal report does not match")),
            Err(FilesError::NotFound { .. }) => {
                #[cfg(test)]
                fault::hit(fault::Step::Publish, &self.state_dir, seat, index)?;
                replace_private(&reports, &name, expected.as_bytes())
                    .map_err(|_err| blocked(seat, "its refusal report cannot be written"))?;
            }
            Err(_) => return Err(blocked(seat, "its refusal report is unreadable")),
        }
        Ok(())
    }

    fn finish_refusing(
        &self,
        journal: &mut Journal,
        err: Option<&mut (dyn Write + '_)>,
    ) -> Result<(), String> {
        let found = journal
            .requests
            .iter()
            .enumerate()
            .find_map(|(i, r)| r.refusing().map(|reason| (i, reason)));
        let Some((index, reason)) = found else {
            return Ok(());
        };
        self.publish_report(&journal.seat, index, reason)?;
        if let Some(writer) = err {
            drop(writeln!(writer, "{}", locator_note(&journal.seat)));
        }
        #[cfg(test)]
        fault::hit(fault::Step::Ack, &self.state_dir, &journal.seat, index)?;
        if let Some(row) = journal.requests.get_mut(index) {
            row.state = State::Refused { reason };
        }
        self.store(journal, 0)
    }

    pub(super) fn record(
        &self,
        (binding, id): (&Binding, &str),
        target: &Target,
        text: &str,
        refused: Option<Reason>,
    ) -> Result<Receipt, String> {
        self.admissible(binding, id)?;
        if text.is_empty() || text.len() > TEXT_MAX {
            return Err(String::from(
                "REFUSED: the request text is empty or too long",
            ));
        }
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let fp = fingerprint(binding, id, &target.0, text);
        if let Some(row) = journal.requests.iter().find(|r| r.is(binding, id)) {
            if row.target != target.0 || row.fingerprint != fp {
                return Err(conflict());
            }
            return row.confirmed(&binding.seat);
        }
        if journal.requests.len() >= ROWS_MAX {
            return Err(String::from("REFUSED: the seat holds too many requests"));
        }
        let active = journal.requests.iter().any(Row::active);
        let refused = refused.or_else(|| active.then_some(Reason::SecondPending));
        let state = refused.map_or_else(
            || State::Pending {
                text: text.to_owned(),
            },
            |reason| State::Refusing { reason },
        );
        journal.requests.push(Row {
            surface: binding.surface.clone(),
            generation: binding.generation.clone(),
            id: id.to_owned(),
            target: target.0.clone(),
            fingerprint: fp,
            state,
        });
        self.store(&journal, RESERVE)?;
        if let Some(reason) = refused {
            self.finish_refusing(&mut journal, None)?;
            return Ok(Receipt::Refused(reason));
        }
        Ok(Receipt::Pending)
    }

    pub fn status(&self, binding: &Binding, id: &str) -> Result<Option<Receipt>, String> {
        Ok(self.inspect_row(binding, id)?.map(|info| info.receipt))
    }

    pub fn candidate(&self, seat: &str) -> Result<Option<Candidate>, String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        self.finish_refusing(&mut journal, None)?;
        let pending = journal.requests.iter().find_map(|row| {
            let State::Pending { text } = &row.state else {
                return None;
            };
            Some(Candidate {
                binding: journal.binding(row),
                id: row.id.clone(),
                target: Target(row.target.clone()),
                text: text.clone(),
            })
        });
        Ok(pending)
    }

    pub fn begin(&self, candidate: &Candidate, launch: &str) -> Result<Receipt, String> {
        let next = State::Executing {
            launch: launch.to_owned(),
            witness: None,
            link: None,
        };
        self.step(&candidate.binding, &candidate.id, next, |row| {
            let State::Pending { text } = &row.state else {
                return false;
            };
            row.target == candidate.target.0 && *text == candidate.text
        })
    }

    pub fn resolve(
        &self,
        binding: &Binding,
        id: &str,
        launch: &str,
        work: Option<&str>,
    ) -> Result<Receipt, String> {
        let (launch, work) = (launch.to_owned(), work.map(ToOwned::to_owned));
        let (next, settle) = work.map_or_else(
            || {
                (
                    State::Indeterminate {
                        launch: launch.clone(),
                    },
                    false,
                )
            },
            |work| {
                (
                    State::Settled {
                        launch: launch.clone(),
                        work,
                        outcome: None,
                        echo: None,
                    },
                    true,
                )
            },
        );
        self.step(binding, id, next, |row| {
            matches!(&row.state, State::Executing { launch: l, .. } if *l == launch)
                || (settle
                    && matches!(&row.state, State::Indeterminate { launch: l } if *l == launch))
        })
    }

    pub(super) fn claim_pending(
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
            link,
            witness,
        };
        self.store(&journal, RESERVE)?;
        Ok(Some(SubmitClaim { launch }))
    }

    pub(super) fn publish_dispatch(
        &self,
        (binding, id, launch): (&Binding, &str, &str),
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
            } if link.launch == launch => (link.clone(), w.clone()),
            State::Pending { .. }
            | State::Prepared { .. }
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
        };
        let Err(err) = self.store(&journal, 0) else {
            return Ok(());
        };
        let published = self.load(&binding.seat).is_ok_and(|j| {
            j.requests.iter().any(|r| {
                r.is(binding, id)
                    && matches!(&r.state, State::Executing { launch: l, link: Some(_), .. } if l == launch)
            })
        });
        if published { Ok(()) } else { Err(err) }
    }

    pub(super) fn requeue_prepared(&self, seat: &str) -> Result<bool, String> {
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

    pub(super) fn resolve_settled(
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

    pub(super) fn refuse_pending_launch_failed(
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

    pub(super) fn refuse_executing(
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

    pub(super) fn has_executing_match(
        &self,
        binding: &Binding,
        id: &str,
        launch: &str,
        work: &str,
    ) -> Result<bool, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let journal = self.load(&binding.seat)?;
        Ok(journal.requests.iter().any(|r| {
            r.is(binding, id)
                && match &r.state {
                    State::Executing { launch: l, .. } | State::Indeterminate { launch: l } => {
                        l == launch
                    }
                    State::Settled {
                        launch: l, work: w, ..
                    } => l == launch && w == work,
                    State::Pending { .. }
                    | State::Prepared { .. }
                    | State::Refused { .. }
                    | State::Refusing { .. } => false,
                }
        }))
    }

    pub(super) fn executing_witness(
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
                | State::Executing { .. }
                | State::Settled { .. }
                | State::Refused { .. }
                | State::Refusing { .. }
                | State::Indeterminate { .. } => None,
            }
        }))
    }

    pub(super) fn has_unresolved_send(&self, seat: &str) -> Result<bool, String> {
        Ok(self.load(seat)?.requests.iter().any(Row::unresolved_send))
    }

    pub(super) fn inspect_row(
        &self,
        binding: &Binding,
        id: &str,
    ) -> Result<Option<RequestRowInfo>, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let Some(row) = journal.requests.iter().find(|r| r.is(binding, id)) else {
            return Ok(None);
        };
        let receipt = row.confirmed(&binding.seat)?;
        let (outcome, echo) = match &row.state {
            State::Settled { outcome, echo, .. } => (
                outcome.as_deref().and_then(WorkOutcome::parse),
                echo.clone(),
            ),
            State::Pending { .. }
            | State::Prepared { .. }
            | State::Executing { .. }
            | State::Refused { .. }
            | State::Refusing { .. }
            | State::Indeterminate { .. } => (None, None),
        };
        Ok(Some(RequestRowInfo {
            receipt,
            outcome,
            echo,
        }))
    }

    fn step(
        &self,
        binding: &Binding,
        id: &str,
        next: State,
        from: impl FnOnce(&Row) -> bool,
    ) -> Result<Receipt, String> {
        self.admissible(binding, id)?;
        if !next.links().into_iter().all(bounded) {
            return Err(String::from("REFUSED: the launch or work id is invalid"));
        }
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        let row = journal.requests.iter_mut().find(|r| r.is(binding, id));
        let row = row.ok_or_else(|| String::from("REFUSED: no such request"))?;
        if row.state == next {
            return row.confirmed(&binding.seat);
        }
        if !from(row) {
            return Err(conflict());
        }
        row.state = next;
        let receipt = row.confirmed(&binding.seat)?;
        self.store(&journal, 0).map(|()| receipt)
    }

    pub(super) fn guard(&self, seat: &str) -> Result<impl Drop + use<>, String> {
        if !is_seat(seat) {
            return Err(String::from("REFUSED: the seat id is invalid"));
        }
        guard_seat_in(&self.state_dir, seat)
    }

    pub fn refuse_pending(&self, seat: &str, reason: Reason) -> Result<bool, String> {
        self.refuse_pending_with(seat, Invalidation::try_from(reason)?, None)
    }

    pub(super) fn refuse_pending_with(
        &self,
        seat: &str,
        reason: Invalidation,
        mut err: Option<&mut (dyn Write + '_)>,
    ) -> Result<bool, String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        self.finish_refusing(&mut journal, err.as_deref_mut())?;
        let pending = journal
            .requests
            .iter_mut()
            .find(|r| matches!(r.state, State::Pending { .. }));
        let Some(row) = pending else {
            return Ok(false);
        };
        row.state = State::Refusing {
            reason: reason.into(),
        };
        self.store(&journal, 0)?;
        self.finish_refusing(&mut journal, err).map(|()| true)
    }

    pub(super) fn resume_refusals(
        &self,
        seat: &str,
        err: Option<&mut dyn Write>,
    ) -> Result<(), String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        self.finish_refusing(&mut journal, err)
    }

    pub(super) fn reserved(&self, seat: &str) -> Result<bool, String> {
        Ok(self.load(seat)?.requests.iter().any(Row::barrier))
    }

    pub(super) fn needs_reconcile(&self, seat: &str) -> Result<bool, String> {
        Ok(self.load(seat)?.requests.iter().any(Row::needs_reconcile))
    }

    pub(super) fn seats(&self) -> Result<Vec<String>, String> {
        let state = files_for_dir(&self.state_dir)?;
        let listed = match state.probe_exists(DIR) {
            Ok(true) => list_private_names(&self.files()?),
            Ok(false) => Ok(Vec::new()),
            Err(e) => Err(e),
        };
        let names = listed.map_err(|_err| {
            String::from("REQUESTS_BLOCKED: the requests directory is unreadable")
        })?;
        let seats = names.iter().filter_map(|n| n.strip_suffix(".json"));
        Ok(seats.filter(|s| is_seat(s)).map(str::to_owned).collect())
    }

    pub(super) fn end(&self, seat: &str, err: &mut impl Write) -> Result<(), String> {
        let _guard = self.guard(seat)?;
        let _ = self.refuse_pending_with(seat, Invalidation::SeatEnded, Some(err))?;
        #[cfg(test)]
        fault::hit(fault::Step::Remove, &self.state_dir, seat, 0)?;
        self.close(seat)
    }

    pub fn close(&self, seat: &str) -> Result<(), String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        self.finish_refusing(&mut journal, None)?;
        if journal.requests.iter().any(Row::barrier) {
            return Err(blocked(seat, "a live request stays until it is resolved"));
        }
        remove_private(&self.files()?, &slot(seat))
            .map(drop)
            .map_err(|_err| blocked(seat, "its journal cannot be removed"))
    }
}

#[cfg(test)]
#[path = "conversation_requests_test.rs"]
pub(super) mod fault;
