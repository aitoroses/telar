use super::config::is_valid_shared_cache_name;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use telar_core::protocol::{FilesGrantMode, GranteeGrants};
use telar_core::seat::SeatId;

const SEAT_TOKEN: &str = "{seat}";
const SEAT_SAMPLE: &str = "s-000001";
const KEY_VERSION: &str = "disposable-cache/1";
const FIELDS: [&str; 4] = ["grantee", "root", "path", "owner"];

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
        let middle = concrete.strip_prefix(before)?.strip_suffix(after)?;
        let digits = middle.strip_prefix("s-")?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let seat = SeatId::from_counter(digits.parse().ok()?);
        (seat.as_str() == middle).then_some(seat)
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
                .is_some_and(is_seat_shape),
            (
                Self::Seat {
                    prefix: p1,
                    suffix: s1,
                },
                Self::Seat {
                    prefix: p2,
                    suffix: s2,
                },
            ) => prefixes_fit(p1, p2) && suffixes_fit(s1, s2),
        }
    }
}

fn prefixes_fit(a: &str, b: &str) -> bool {
    a.strip_prefix(b)
        .or_else(|| b.strip_prefix(a))
        .is_some_and(may_start_seat)
}

fn suffixes_fit(a: &str, b: &str) -> bool {
    a.strip_suffix(b)
        .or_else(|| b.strip_suffix(a))
        .is_some_and(may_end_seat)
}

fn may_start_seat(text: &str) -> bool {
    "s-".starts_with(text) || text.strip_prefix("s-").is_some_and(all_digits)
}

fn may_end_seat(text: &str) -> bool {
    all_digits(text)
        || text.strip_prefix('-').is_some_and(all_digits)
        || text.strip_prefix("s-").is_some_and(all_digits)
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

fn is_seat_shape(text: &str) -> bool {
    let Some(digits) = text.strip_prefix("s-") else {
        return false;
    };
    let len = digits.len();
    (6..=20).contains(&len)
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (len == 6 || !digits.starts_with('0'))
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
