mod evaluator;
mod send_gate;

pub use self::evaluator::{
    CheckEvaluator, Evaluation, EvaluatorError, EvaluatorRegistry, NoEvaluators,
};
pub use self::send_gate::{
    CaseSummary, GateError, SeatSummary, SendGate, SendInput, SendOrigin, SendSubject, SendVerdict,
};

use crate::protocol::CaseId;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampMs(i64);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClockError {
    #[error("timestamp arithmetic overflow")]
    Overflow,
    #[error("invalid UTC ISO-8601 timestamp: {input}")]
    InvalidTimestamp { input: String },
}

impl TimestampMs {
    #[must_use]
    pub const fn new(ms: i64) -> Self {
        Self(ms)
    }

    #[must_use]
    pub const fn as_i64(self) -> i64 {
        self.0
    }

    pub fn checked_add_ms(self, delta_ms: u64) -> Result<Self, ClockError> {
        let delta = i64::try_from(delta_ms).map_err(|_overflow| ClockError::Overflow)?;
        self.0
            .checked_add(delta)
            .map(Self)
            .ok_or(ClockError::Overflow)
    }

    pub fn parse_iso_utc(input: &str) -> Result<Self, ClockError> {
        parse_iso_utc_ms(input)
    }
}

pub trait Clock {
    fn now_utc_ms(&self) -> TimestampMs;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualClock {
    now: TimestampMs,
}

impl ManualClock {
    #[must_use]
    pub const fn new(now: TimestampMs) -> Self {
        Self { now }
    }

    pub const fn set(&mut self, now: TimestampMs) {
        self.now = now;
    }

    pub fn advance_ms(&mut self, delta_ms: u64) -> Result<TimestampMs, ClockError> {
        let next = self.now.checked_add_ms(delta_ms)?;
        self.now = next;
        Ok(next)
    }
}

impl Clock for ManualClock {
    fn now_utc_ms(&self) -> TimestampMs {
        self.now
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    #[error(
        "invalid command executable {value:?}: must be non-empty trimmed text without control characters"
    )]
    InvalidExecutable { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllowedCommand {
    executable: String,
    args: Vec<String>,
}

impl AllowedCommand {
    pub fn new(executable: impl Into<String>, args: Vec<String>) -> Result<Self, CommandError> {
        let executable = executable.into();
        if !CaseId::is_valid_non_empty(&executable) {
            return Err(CommandError::InvalidExecutable { value: executable });
        }
        Ok(Self { executable, args })
    }

    #[must_use]
    pub fn executable(&self) -> &str {
        &self.executable
    }

    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    #[must_use]
    pub fn matches(&self, executable: &str, args: &[String]) -> bool {
        self.executable == executable && self.args.as_slice() == args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerKind {
    Process { allowed_execs: Vec<AllowedCommand> },
    Files { root: String },
    Network,
    Clock,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GrantError {
    #[error("power {kind:?} is not granted")]
    NotGranted { kind: PowerKind },
    #[error("grant for {actual:?} does not allow {expected:?}")]
    WrongPower {
        expected: PowerKind,
        actual: PowerKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    kind: PowerKind,
}

impl Grant {
    #[must_use]
    pub const fn kind(&self) -> &PowerKind {
        &self.kind
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantIssuer {
    allowed: Vec<PowerKind>,
}

impl GrantIssuer {
    #[must_use]
    pub const fn new(allowed: Vec<PowerKind>) -> Self {
        Self { allowed }
    }

    pub fn issue(&self, kind: PowerKind) -> Result<Grant, GrantError> {
        if self.allowed.contains(&kind) {
            Ok(Grant { kind })
        } else {
            Err(GrantError::NotGranted { kind })
        }
    }
}

fn parse_digits(bytes: &[u8], start: usize, len: usize) -> Option<u32> {
    let end = start.checked_add(len)?;
    let slice = bytes.get(start..end)?;
    let mut acc = 0_u32;
    for &b in slice {
        if !b.is_ascii_digit() {
            return None;
        }
        let digit = u32::from(b.checked_sub(b'0')?);
        acc = acc.checked_mul(10)?.checked_add(digit)?;
    }
    Some(acc)
}

fn parse_fraction_ms(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 9 {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let d0 = u32::from(bytes.first()?.checked_sub(b'0')?);
    let d1 = u32::from(bytes.get(1).copied().unwrap_or(b'0').checked_sub(b'0')?);
    let d2 = u32::from(bytes.get(2).copied().unwrap_or(b'0').checked_sub(b'0')?);
    d0.checked_mul(100)?
        .checked_add(d1.checked_mul(10)?)?
        .checked_add(d2)
}

const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i64, month: u32) -> Option<u32> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(year) { 29 } else { 28 }),
        _ => None,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = if month > 2 {
        month.checked_sub(3)?
    } else {
        month.checked_add(9)?
    };
    let doy = m_adj
        .checked_mul(153)?
        .checked_add(2)?
        .div_euclid(5)
        .checked_add(day)?
        .checked_sub(1)?;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe.div_euclid(4))?
        .checked_sub(yoe.div_euclid(100))?
        .checked_add(doy)?;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

fn parse_iso_utc_ms(input: &str) -> Result<TimestampMs, ClockError> {
    let invalid = || ClockError::InvalidTimestamp {
        input: input.to_owned(),
    };
    let bytes = input.as_bytes();
    if bytes.len() < 20 || bytes.last() != Some(&b'Z') {
        return Err(invalid());
    }
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return Err(invalid());
    }
    let year = i64::from(parse_digits(bytes, 0, 4).ok_or_else(invalid)?);
    let month = parse_digits(bytes, 5, 2).ok_or_else(invalid)?;
    let day = parse_digits(bytes, 8, 2).ok_or_else(invalid)?;
    let hour = parse_digits(bytes, 11, 2).ok_or_else(invalid)?;
    let minute = parse_digits(bytes, 14, 2).ok_or_else(invalid)?;
    let second = parse_digits(bytes, 17, 2).ok_or_else(invalid)?;
    let max_day = days_in_month(year, month).ok_or_else(invalid)?;
    if day == 0 || day > max_day || hour > 23 || minute > 59 || second > 59 {
        return Err(invalid());
    }
    let millis = parse_tail_ms(bytes).ok_or_else(invalid)?;
    let days = days_from_civil(year, i64::from(month), i64::from(day)).ok_or_else(invalid)?;
    let secs = days
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(i64::from(hour).checked_mul(3_600)?))
        .and_then(|s| s.checked_add(i64::from(minute).checked_mul(60)?))
        .and_then(|s| s.checked_add(i64::from(second)))
        .ok_or_else(invalid)?;
    let total_ms = secs
        .checked_mul(1_000)
        .and_then(|m| m.checked_add(i64::from(millis)))
        .ok_or_else(invalid)?;
    Ok(TimestampMs(total_ms))
}

fn parse_tail_ms(bytes: &[u8]) -> Option<u32> {
    if bytes.len() == 20 {
        return Some(0);
    }
    if bytes.get(19) != Some(&b'.') {
        return None;
    }
    let end = bytes.len().checked_sub(1)?;
    let frac = bytes.get(20..end)?;
    parse_fraction_ms(frac)
}

#[cfg(test)]
mod tests {
    use super::{Clock, ClockError, ManualClock, TimestampMs};

    #[test]
    fn parses_iso_utc_and_advances_manual_clock() {
        let epoch = TimestampMs::parse_iso_utc("1970-01-01T00:00:00Z").unwrap();
        assert_eq!(epoch.as_i64(), 0);
        let start = TimestampMs::parse_iso_utc("2026-01-01T00:00:00Z").unwrap();
        assert_eq!(start.as_i64(), 1_767_225_600_000);
        let frac = TimestampMs::parse_iso_utc("2026-01-01T00:00:00.25Z").unwrap();
        assert_eq!(frac.as_i64(), 1_767_225_600_250);

        let mut clock = ManualClock::new(start);
        assert_eq!(clock.now_utc_ms(), start);
        let later = clock.advance_ms(5_000).unwrap();
        assert_eq!(later.as_i64(), 1_767_225_605_000);
        assert_eq!(clock.now_utc_ms(), later);

        assert!(matches!(
            TimestampMs::parse_iso_utc("2026-02-29T00:00:00Z"),
            Err(ClockError::InvalidTimestamp { .. })
        ));
    }
}
