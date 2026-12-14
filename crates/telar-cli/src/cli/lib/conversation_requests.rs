use super::conversation_auth::{Binding, hex};
use super::home::{InstallationHome, files_for_dir};
use super::sealed::{UnsealError, seal, unseal};
use super::seat_state::guard_seat_in;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use telar_powers::files::{
    FilesError, FilesPower, list_private_names, read_durable_private, remove_private,
    replace_private, replace_private_on,
};

const FORMAT: &str = "telar.conversation-requests/1";
const TARGET: &str = "telar.conversation-target/1";
const DIR: &str = "requests";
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

    const fn live(&self) -> bool {
        matches!(
            self.state,
            State::Pending { .. }
                | State::Executing { .. }
                | State::Indeterminate { .. }
                | State::Refusing { .. }
        )
    }

    fn receipt(&self) -> Receipt {
        match &self.state {
            State::Pending { .. } => Receipt::Pending,
            State::Executing { .. } => Receipt::Executing,
            State::Settled { work, .. } => Receipt::Settled { work: work.clone() },
            State::Refused { reason } | State::Refusing { reason } => Receipt::Refused(*reason),
            State::Indeterminate { .. } => Receipt::Indeterminate,
        }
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
        if self.requests.iter().filter(|r| r.live()).count() > 1 {
            return Err(String::from("it holds more than one live request"));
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
        let fingerprint = fingerprint(binding, id, &target.0, text);
        if let Some(row) = journal.requests.iter().find(|r| r.is(binding, id)) {
            if row.target != target.0 || row.fingerprint != fingerprint {
                return Err(conflict());
            }
            return Ok(row.receipt());
        }
        if journal.requests.len() >= ROWS_MAX {
            return Err(String::from("REFUSED: the seat holds too many requests"));
        }
        let live = journal.requests.iter().any(Row::live);
        let refused = refused.or_else(|| live.then_some(Reason::SecondPending));
        let state = refused.map_or_else(
            || State::Pending {
                text: text.to_owned(),
            },
            |reason| State::Refused { reason },
        );
        let row = Row {
            surface: binding.surface.clone(),
            generation: binding.generation.clone(),
            id: id.to_owned(),
            target: target.0.clone(),
            fingerprint,
            state,
        };
        let receipt = row.receipt();
        journal.requests.push(row);
        self.store(&journal, RESERVE).map(|()| receipt)
    }

    pub fn status(&self, binding: &Binding, id: &str) -> Result<Option<Receipt>, String> {
        self.admissible(binding, id)?;
        let _guard = guard_seat_in(&self.state_dir, &binding.seat)?;
        let journal = self.load(&binding.seat)?;
        let row = journal.requests.iter().find(|r| r.is(binding, id));
        Ok(row.map(Row::receipt))
    }

    pub fn candidate(&self, seat: &str) -> Result<Option<Candidate>, String> {
        let _guard = self.guard(seat)?;
        let journal = self.load(seat)?;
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
        let row = journal.requests.iter_mut().find(|r| r.is(binding, id));
        let row = row.ok_or_else(|| String::from("REFUSED: no such request"))?;
        if row.state == next {
            return Ok(row.receipt());
        }
        if !from(row) {
            return Err(conflict());
        }
        row.state = next;
        let receipt = row.receipt();
        self.store(&journal, 0).map(|()| receipt)
    }

    pub(super) fn guard(&self, seat: &str) -> Result<impl Drop + use<>, String> {
        if !is_seat(seat) {
            return Err(String::from("REFUSED: the seat id is invalid"));
        }
        guard_seat_in(&self.state_dir, seat)
    }

    pub fn refuse_pending(&self, seat: &str, reason: Reason) -> Result<bool, String> {
        self.refuse_state(seat, State::Refused { reason })
    }

    pub(super) fn refuse_unnotified(&self, seat: &str, reason: Reason) -> Result<bool, String> {
        self.refuse_state(seat, State::Refusing { reason })
    }

    fn refuse_state(&self, seat: &str, next: State) -> Result<bool, String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        let pending = journal
            .requests
            .iter_mut()
            .find(|r| matches!(r.state, State::Pending { .. }));
        let Some(row) = pending else {
            return Ok(false);
        };
        row.state = next;
        self.store(&journal, 0).map(|()| true)
    }

    pub(super) fn flush_notices(&self, seat: &str, err: &mut impl Write) -> Result<(), String> {
        let _guard = self.guard(seat)?;
        let mut journal = self.load(seat)?;
        let mut notes = Vec::new();
        for row in &mut journal.requests {
            if let State::Refusing { reason } = row.state {
                notes.push(reason);
                row.state = State::Refused { reason };
            }
        }
        if notes.is_empty() {
            return Ok(());
        }
        let text = seal(FORMAT, &journal)?;
        replace_private_on(&self.files()?, &slot(seat), text.as_bytes(), || {
            let io = |e: io::Error| FilesError::Io {
                message: e.to_string(),
            };
            for reason in &notes {
                writeln!(err, "{}", refusal_note(seat, *reason)).map_err(io)?;
            }
            err.flush().map_err(io)
        })
        .map_err(|_err| blocked(seat, "its journal cannot be written"))
    }

    pub(super) fn refuse_and_notify(
        &self,
        seat: &str,
        reason: Reason,
        err: &mut impl Write,
    ) -> Result<(), String> {
        let _ = self.refuse_unnotified(seat, reason)?;
        self.flush_notices(seat, err)
    }

    pub(super) fn reserved(&self, seat: &str) -> Result<bool, String> {
        Ok(self.load(seat)?.requests.iter().any(Row::live))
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
        self.refuse_and_notify(seat, Reason::SeatEnded, err)?;
        self.close(seat)
    }

    pub fn close(&self, seat: &str) -> Result<(), String> {
        let _guard = self.guard(seat)?;
        let journal = self.load(seat)?;
        if journal.requests.iter().any(Row::live) {
            return Err(blocked(seat, "a live request stays until it is resolved"));
        }
        remove_private(&self.files()?, &slot(seat))
            .map(drop)
            .map_err(|_err| blocked(seat, "its journal cannot be removed"))
    }
}
