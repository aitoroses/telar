use super::config::is_valid_shared_cache_name;
use core::cmp::Ordering;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::{FilesGrantMode, GranteeGrants};
use telar_core::seat::SeatId;

const SEAT_TOKEN: &str = "{seat}";
const SEAT_SAMPLE: &str = "s-000001";
const KEY_VERSION: &str = "disposable-cache/1";
const FIELDS: [&str; 4] = ["grantee", "root", "path", "owner"];
const SEAT_MAX_DIGITS: u8 = 20;
const SEAT_MIN_DIGITS: u8 = 6;
const SEAT_MAX_COUNTER: &[u8] = b"18446744073709551615";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisposableOwner {
    Shared,
    EndedSeat,
}

impl DisposableOwner {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "shared" => Some(Self::Shared),
            "ended-seat" => Some(Self::EndedSeat),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::EndedSeat => "ended-seat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisposableCache {
    grantee: String,
    root: String,
    path: String,
    owner: DisposableOwner,
}

impl DisposableCache {
    #[must_use]
    pub fn grantee(&self) -> &str {
        &self.grantee
    }

    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub const fn owner(&self) -> DisposableOwner {
        self.owner
    }

    #[must_use]
    pub fn key(&self) -> String {
        let mut key = String::from(KEY_VERSION);
        for part in [
            self.grantee.as_str(),
            self.root.as_str(),
            self.owner.as_str(),
            self.path.as_str(),
        ] {
            key.push(':');
            key.push_str(&part.len().to_string());
            key.push(':');
            key.push_str(part);
        }
        key
    }

    #[must_use]
    pub fn capture_seat(&self, concrete: &str) -> Option<SeatId> {
        let (before, after) = self.path.split_once(SEAT_TOKEN)?;
        canonical_seat(concrete.strip_prefix(before)?.strip_suffix(after)?)
    }

    fn physical(&self) -> Vec<Part> {
        self.root
            .split('/')
            .chain(self.path.split('/'))
            .map(Part::of)
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Literal(String),
    Seat { prefix: String, suffix: String },
}

impl Part {
    fn of(component: &str) -> Self {
        let folded = component.to_ascii_lowercase();
        match folded.split_once(SEAT_TOKEN) {
            Some((prefix, suffix)) => Self::Seat {
                prefix: prefix.to_owned(),
                suffix: suffix.to_owned(),
            },
            None => Self::Literal(folded),
        }
    }

    fn may_equal(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Literal(a), Self::Literal(b)) => a == b,
            (Self::Literal(text), Self::Seat { prefix, suffix })
            | (Self::Seat { prefix, suffix }, Self::Literal(text)) => text
                .strip_prefix(prefix.as_str())
                .and_then(|rest| rest.strip_suffix(suffix.as_str()))
                .and_then(canonical_seat)
                .is_some(),
            (
                Self::Seat {
                    prefix: p1,
                    suffix: s1,
                },
                Self::Seat {
                    prefix: p2,
                    suffix: s2,
                },
            ) => SeatPattern::new(p1, s1).meets(&SeatPattern::new(p2, s2)),
        }
    }
}

fn canonical_seat(middle: &str) -> Option<SeatId> {
    let digits = middle.strip_prefix("s-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seat = SeatId::from_counter(digits.parse().ok()?);
    (seat.as_str() == middle).then_some(seat)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SeatPos {
    Before(usize),
    Digits {
        count: u8,
        zero_first: bool,
        versus_max: Ordering,
    },
    After(usize),
}

struct SeatPattern {
    before: Vec<u8>,
    after: Vec<u8>,
}

impl SeatPattern {
    fn new(prefix: &str, suffix: &str) -> Self {
        Self {
            before: [prefix, "s-"].concat().into_bytes(),
            after: suffix.as_bytes().to_vec(),
        }
    }

    fn closure(pos: SeatPos) -> Vec<SeatPos> {
        match pos {
            SeatPos::Digits {
                count,
                zero_first,
                versus_max,
            } if count == SEAT_MIN_DIGITS
                || (count > SEAT_MIN_DIGITS
                    && !zero_first
                    && (count < SEAT_MAX_DIGITS || versus_max != Ordering::Greater)) =>
            {
                vec![pos, SeatPos::After(0)]
            }
            SeatPos::Before(_) | SeatPos::Digits { .. } | SeatPos::After(_) => vec![pos],
        }
    }

    fn expects(&self, pos: SeatPos) -> Vec<u8> {
        match pos {
            SeatPos::Before(i) => self.before.get(i).copied().into_iter().collect(),
            SeatPos::Digits { count, .. } if count < SEAT_MAX_DIGITS => (b'0'..=b'9').collect(),
            SeatPos::Digits { .. } => Vec::new(),
            SeatPos::After(i) => self.after.get(i).copied().into_iter().collect(),
        }
    }

    fn step(&self, pos: SeatPos, byte: u8) -> Option<SeatPos> {
        match pos {
            SeatPos::Before(i) => (self.before.get(i) == Some(&byte)).then(|| {
                let next = i.saturating_add(1);
                if next == self.before.len() {
                    SeatPos::Digits {
                        count: 0,
                        zero_first: false,
                        versus_max: Ordering::Equal,
                    }
                } else {
                    SeatPos::Before(next)
                }
            }),
            SeatPos::Digits {
                count,
                zero_first,
                versus_max,
            } => (count < SEAT_MAX_DIGITS && byte.is_ascii_digit()).then(|| SeatPos::Digits {
                count: count.saturating_add(1),
                zero_first: if count == 0 { byte == b'0' } else { zero_first },
                versus_max: if versus_max == Ordering::Equal {
                    SEAT_MAX_COUNTER
                        .get(usize::from(count))
                        .map_or(Ordering::Greater, |max| byte.cmp(max))
                } else {
                    versus_max
                },
            }),
            SeatPos::After(i) => {
                (self.after.get(i) == Some(&byte)).then(|| SeatPos::After(i.saturating_add(1)))
            }
        }
    }

    fn accepts(&self, pos: SeatPos) -> bool {
        pos == SeatPos::After(self.after.len())
    }

    fn meets(&self, other: &Self) -> bool {
        let mut seen = BTreeSet::new();
        let mut queue = vec![(SeatPos::Before(0), SeatPos::Before(0))];
        while let Some((mine, theirs)) = queue.pop() {
            if !seen.insert((mine, theirs)) {
                continue;
            }
            if self.accepts(mine) && other.accepts(theirs) {
                return true;
            }
            queue.extend(self.successors(other, mine, theirs));
        }
        false
    }

    fn successors(&self, other: &Self, mine: SeatPos, theirs: SeatPos) -> Vec<(SeatPos, SeatPos)> {
        self.expects(mine)
            .into_iter()
            .filter_map(|byte| Some((self.step(mine, byte)?, other.step(theirs, byte)?)))
            .flat_map(|(a, b)| {
                Self::closure(a)
                    .into_iter()
                    .flat_map(move |x| Self::closure(b).into_iter().map(move |y| (x, y)))
            })
            .collect()
    }
}

pub(super) fn check_disposable_caches(
    config: &Value,
    grants: &BTreeMap<String, GranteeGrants>,
) -> Result<Vec<DisposableCache>, String> {
    let Some(raw) = config.get("disposableCaches") else {
        return Ok(Vec::new());
    };
    let entries = raw.as_array().ok_or_else(|| {
        String::from("disposableCaches must be an array of { grantee, root, path, owner }")
    })?;
    let mut caches = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let cache = check_entry(entry, grants)
            .map_err(|problem| format!("disposableCaches[{idx}]{problem}"))?;
        if let Some(prior) = caches
            .iter()
            .position(|known: &DisposableCache| overlaps(known, &cache))
        {
            return Err(format!(
                "disposableCaches[{idx}] overlaps disposableCaches[{prior}]: declared trees must be disjoint"
            ));
        }
        caches.push(cache);
    }
    Ok(caches)
}

fn overlaps(a: &DisposableCache, b: &DisposableCache) -> bool {
    a.physical()
        .iter()
        .zip(b.physical().iter())
        .all(|(x, y)| x.may_equal(y))
}

fn check_entry(
    entry: &Value,
    grants: &BTreeMap<String, GranteeGrants>,
) -> Result<DisposableCache, String> {
    let fields = entry
        .as_object()
        .ok_or_else(|| String::from(" must be an object { grantee, root, path, owner }"))?;
    if let Some(extra) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!(".{extra} is not a supported field"));
    }
    let owner_raw = text_field(fields, "owner")?;
    let owner = DisposableOwner::parse(owner_raw)
        .ok_or_else(|| format!(".owner {owner_raw:?} must be \"shared\" or \"ended-seat\""))?;
    let cache = DisposableCache {
        grantee: text_field(fields, "grantee")?.to_owned(),
        root: text_field(fields, "root")?.to_owned(),
        path: text_field(fields, "path")?.to_owned(),
        owner,
    };
    check_grant(&cache, grants)?;
    check_spelling(&cache)?;
    Ok(cache)
}

fn text_field<'a>(fields: &'a Map<String, Value>, name: &str) -> Result<&'a str, String> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!(".{name} is required and must be a string"))
}

fn check_grant(
    cache: &DisposableCache,
    grants: &BTreeMap<String, GranteeGrants>,
) -> Result<(), String> {
    if cache.root == "config" {
        return Err(String::from(
            ".root \"config\" is read-only installation configuration, never a cache",
        ));
    }
    let granted = grants
        .get(&cache.grantee)
        .and_then(|g| g.files.iter().find(|f| f.root == cache.root));
    match granted.map(|f| f.mode) {
        Some(FilesGrantMode::ReadWrite) => Ok(()),
        Some(FilesGrantMode::Read) => Err(format!(
            ".root {:?} is granted read-only to {:?}; a disposable cache needs a read-write files grant",
            cache.root, cache.grantee
        )),
        None => Err(format!(
            ".root {:?} has no files grant for grantee {:?}; a roots grant alone is not enough",
            cache.root, cache.grantee
        )),
    }
}

fn check_spelling(cache: &DisposableCache) -> Result<(), String> {
    if !cache.root.split('/').all(is_valid_shared_cache_name) {
        return Err(format!(
            ".root {:?} must be a normal relative path of portable names",
            cache.root
        ));
    }
    let tokens = cache.path.matches(SEAT_TOKEN).count();
    let wanted = match cache.owner {
        DisposableOwner::Shared => 0,
        DisposableOwner::EndedSeat => 1,
    };
    if tokens != wanted {
        return Err(format!(
            ".path {:?} must contain {SEAT_TOKEN} exactly {wanted} time(s) for owner {:?}",
            cache.path,
            cache.owner.as_str()
        ));
    }
    let sample = cache.path.replace(SEAT_TOKEN, SEAT_SAMPLE);
    if !sample.split('/').all(is_valid_shared_cache_name) {
        return Err(format!(
            ".path {:?} must be a nonempty relative path below the root: components of letters, digits, '.', '_' or '-' starting with a letter or digit, no globs",
            cache.path
        ));
    }
    Ok(())
}
