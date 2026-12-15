use super::conversation_auth::{Binding, hex};
use super::home::{InstallationHome, files_for_dir};
use super::sealed::{UnsealError, seal, unseal};
use super::seat_state::guard_seat_in;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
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
const RESERVE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    SecondPending,
    Held,
    SeatEnded,
    Revoked,
    SessionChanged,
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
            Reason::Held | Reason::SecondPending => Err(String::from(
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum State {
    Pending { text: String },
    Executing { launch: String },
    Settled { launch: String, work: String },
    Refused { reason: Reason },
    Refusing { reason: Reason },
    Indeterminate { launch: String },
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

fn bounded(text: &str) -> bool {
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
            Self::Executing { launch } | Self::Indeterminate { launch } => vec![launch],
            Self::Settled { launch, work } => vec![launch, work],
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
            State::Pending { .. } | State::Executing { .. } | State::Indeterminate { .. }
        )
    }

    const fn refusing(&self) -> Option<Reason> {
        match self.state {
            State::Refusing { reason } => Some(reason),
            State::Pending { .. }
            | State::Executing { .. }
            | State::Settled { .. }
            | State::Refused { .. }
            | State::Indeterminate { .. } => None,
        }
    }

    const fn barrier(&self) -> bool {
        self.active() || self.refusing().is_some()
    }

    fn receipt(&self) -> Option<Receipt> {
        match &self.state {
            State::Pending { .. } => Some(Receipt::Pending),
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
        let State::Pending { text } = &row.state else {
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
                Reason::SeatEnded | Reason::Revoked | Reason::SessionChanged => active == 0,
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
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let mut journal = self.load(&binding.seat)?;
        self.finish_refusing(&mut journal, None)?;
        journal
            .requests
            .iter()
            .find(|r| r.is(binding, id))
            .map(|r| r.confirmed(&binding.seat))
            .transpose()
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
        let exec = State::Executing {
            launch: launch.clone(),
        };
        let unsure = State::Indeterminate {
            launch: launch.clone(),
        };
        let (next, settle) = match work {
            Some(work) => (State::Settled { launch, work }, true),
            None => (State::Indeterminate { launch }, false),
        };
        self.step(binding, id, next, |row| {
            row.state == exec || (settle && row.state == unsure)
        })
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
