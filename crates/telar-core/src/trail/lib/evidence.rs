use super::{TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{ExactJson, JsonInteger, JsonNumber, NonEmptyString};
use crate::world::TimestampMs;
use std::collections::BTreeMap;

const KIND: &str = "check-observed";
const CANONICAL_AT_FMT: &str = "YYYY-MM-DDTHH:MM:SS.sssZ";
const DURATION_MS_KEY: &str = "durationMs";
const READINGS_SCOPE_KEY: &str = "readingsScope";
const TIME_FIX: &str = "work time is startedAt/endedAt; the host measures actions";
const DUR_READING_FIX: &str = "use evidence.durationMs (observers)";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanonicalUtc(String);

impl CanonicalUtc {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if TimestampMs::parse_canonical_iso_utc(raw).is_ok() {
            return Ok(Self(raw.to_owned()));
        }
        Err(format!(
            "evidence.at {raw:?} is not canonical UTC (use canonical UTC format {CANONICAL_AT_FMT})"
        ))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRef {
    pub kind: NonEmptyString,
    pub id: Option<NonEmptyString>,
    pub url: Option<NonEmptyString>,
}

impl EvidenceRef {
    #[must_use]
    pub const fn new(
        kind: NonEmptyString,
        id: Option<NonEmptyString>,
        url: Option<NonEmptyString>,
    ) -> Self {
        Self { kind, id, url }
    }

    #[must_use]
    pub fn to_exact_json(&self) -> ExactJson {
        let mut map = BTreeMap::new();
        map.insert(
            String::from("kind"),
            ExactJson::String(self.kind.as_str().to_owned()),
        );
        if let Some(id) = &self.id {
            map.insert(
                String::from("id"),
                ExactJson::String(id.as_str().to_owned()),
            );
        }
        if let Some(url) = &self.url {
            map.insert(
                String::from("url"),
                ExactJson::String(url.as_str().to_owned()),
            );
        }
        ExactJson::Object(map)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Evidence {
    pub at: Option<CanonicalUtc>,
    pub refs: Vec<EvidenceRef>,
    pub status: Option<u16>,
    pub duration_ms: Option<JsonInteger>,
    pub readings: Readings,
}

impl Evidence {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.at.is_none()
            && self.refs.is_empty()
            && self.status.is_none()
            && self.duration_ms.is_none()
            && self.readings.is_empty()
    }

    #[must_use]
    pub fn into_non_empty(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }

    #[must_use]
    pub fn to_exact_json(&self) -> ExactJson {
        let mut map = BTreeMap::new();
        if let Some(at) = &self.at {
            map.insert(
                String::from("at"),
                ExactJson::String(at.as_str().to_owned()),
            );
        }
        if !self.refs.is_empty() {
            let items = self.refs.iter().map(EvidenceRef::to_exact_json).collect();
            map.insert(String::from("refs"), ExactJson::Array(items));
        }
        if let Some(status) = self.status
            && let Some(int) = JsonInteger::from_u64(u64::from(status))
        {
            map.insert(
                String::from("status"),
                ExactJson::Number(JsonNumber::from_json_integer(int)),
            );
        }
        if let Some(duration_ms) = self.duration_ms {
            map.insert(
                String::from("durationMs"),
                ExactJson::Number(JsonNumber::from_json_integer(duration_ms)),
            );
        }
        if !self.readings.is_empty() {
            map.insert(String::from("readings"), readings_json(&self.readings));
        }
        ExactJson::Object(map)
    }

    pub fn from_exact_json(raw: &ExactJson) -> Result<Self, TrailError> {
        let obj = raw
            .as_object()
            .ok_or_else(|| malformed(KIND, "evidence must be an object"))?;
        check_allowed_fields(
            obj,
            &["at", "refs", "status", "durationMs", "readings"],
            KIND,
        )?;
        let at = parse_at(obj)?;
        let refs = parse_refs(obj)?;
        let status = parse_status(obj)?;
        let duration_ms = parse_duration_ms(obj)?;
        let readings = parse_readings(obj, (KIND, "evidence."))?;
        Ok(Self {
            at,
            refs,
            status,
            duration_ms,
            readings,
        })
    }

    pub fn from_exact_json_in(raw: &ExactJson, kind: &str) -> Result<Self, TrailError> {
        Self::from_exact_json(raw).map_err(|err| {
            if let TrailError::MalformedPayload { message, .. } = err {
                malformed(kind, message)
            } else {
                err
            }
        })
    }

    #[must_use]
    pub fn has_duration_ms_reading(&self) -> bool {
        self.readings.keys().any(|k| k.as_str() == DURATION_MS_KEY)
    }

    pub fn from_observer_wire_json(raw: &ExactJson) -> Result<Self, TrailError> {
        let ev = Self::from_exact_json(raw)?;
        if ev.has_duration_ms_reading() {
            return Err(malformed(
                KIND,
                format!("evidence.readings must not carry durationMs; {DUR_READING_FIX}"),
            ));
        }
        Ok(ev)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingsScope {
    Work,
}

impl ReadingsScope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Work => "turn",
        }
    }

    pub(super) fn parse(raw: &ExactJson, kind: &str) -> Result<Self, TrailError> {
        if raw.as_str() == Some("turn") {
            return Ok(Self::Work);
        }
        Err(malformed(kind, "evidence.readingsScope must be \"turn\""))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkEvidence {
    pub refs: Vec<EvidenceRef>,
    pub status: Option<u16>,
    pub readings: Readings,
    pub readings_scope: Option<ReadingsScope>,
}

impl WorkEvidence {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.refs.is_empty() && self.status.is_none() && self.readings.is_empty()
    }

    #[must_use]
    pub fn into_non_empty(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }

    #[must_use]
    pub fn has_duration_ms_reading(&self) -> bool {
        self.readings.keys().any(|k| k.as_str() == DURATION_MS_KEY)
    }

    #[must_use]
    pub fn problem(&self) -> Option<&'static str> {
        if self.has_duration_ms_reading() {
            return Some(
                "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
            );
        }
        self.scope_problem()
    }

    fn scope_problem(&self) -> Option<&'static str> {
        self.readings_scope?;
        if self.readings.is_empty() {
            return Some("evidence.readingsScope needs readings");
        }
        if self.has_duration_ms_reading() {
            return Some("evidence.readingsScope cannot cover readings.durationMs");
        }
        None
    }

    #[must_use]
    pub fn to_exact_json(&self) -> ExactJson {
        let mut json = Evidence {
            at: None,
            refs: self.refs.clone(),
            status: self.status,
            duration_ms: None,
            readings: self.readings.clone(),
        }
        .to_exact_json();
        if let (ExactJson::Object(map), Some(scope)) = (&mut json, self.readings_scope) {
            map.insert(
                String::from(READINGS_SCOPE_KEY),
                ExactJson::String(scope.as_str().to_owned()),
            );
        }
        json
    }

    pub fn from_wire_json(raw: &ExactJson, kind: &str) -> Result<Self, TrailError> {
        let ev = split_readings_scope(raw, kind)?;
        if ev.has_duration_ms_reading() {
            return Err(malformed(
                kind,
                format!(
                    "evidence.readings must not carry durationMs ({TIME_FIX}; {DUR_READING_FIX})"
                ),
            ));
        }
        Ok(ev)
    }

    pub(super) fn from_replay_json(raw: &ExactJson, kind: &str) -> Result<Self, TrailError> {
        let mut ev = split_readings_scope(raw, kind)?;
        drop_legacy_duration_ms(&mut ev.readings);
        Ok(ev)
    }
}

fn split_readings_scope(raw: &ExactJson, kind: &str) -> Result<WorkEvidence, TrailError> {
    let mut rest = raw.clone();
    let scope_raw = if let ExactJson::Object(map) = &mut rest {
        map.remove(READINGS_SCOPE_KEY)
    } else {
        None
    };
    let readings_scope = scope_raw
        .map(|v| ReadingsScope::parse(&v, kind))
        .transpose()?;
    let ev = Evidence::from_exact_json_in(&rest, kind)?;
    if ev.at.is_some() || ev.duration_ms.is_some() {
        return Err(malformed(
            kind,
            format!("evidence must not carry at or durationMs ({TIME_FIX})"),
        ));
    }
    let work = WorkEvidence {
        refs: ev.refs,
        status: ev.status,
        readings: ev.readings,
        readings_scope,
    };
    if let Some(problem) = work.scope_problem() {
        return Err(malformed(kind, problem));
    }
    Ok(work)
}

pub(super) fn drop_legacy_duration_ms(readings: &mut Readings) {
    readings.retain(|k, _| k.as_str() != DURATION_MS_KEY);
}

pub(super) fn write_work_evidence(
    map: &mut BTreeMap<String, ExactJson>,
    evidence: Option<&WorkEvidence>,
) {
    if let Some(ev) = evidence
        && !ev.is_empty()
    {
        map.insert(String::from("evidence"), ev.to_exact_json());
    }
}

pub(super) fn write_evidence(map: &mut BTreeMap<String, ExactJson>, evidence: Option<&Evidence>) {
    if let Some(ev) = evidence
        && !ev.is_empty()
    {
        map.insert(String::from("evidence"), ev.to_exact_json());
    }
}

pub(super) fn parse_evidence_field(
    obj: &BTreeMap<String, ExactJson>,
) -> Result<Option<Evidence>, TrailError> {
    let Some(mut ev) = parse_evidence_field_in(obj, KIND)? else {
        return Ok(None);
    };
    if let Ok(key) = NonEmptyString::new(DURATION_MS_KEY)
        && let Some(raw_num) = ev.readings.remove(&key)
    {
        if ev.duration_ms.is_some() {
            return Err(malformed(
                KIND,
                "evidence cannot carry both durationMs and legacy readings.durationMs",
            ));
        }
        let int = JsonInteger::from_exact(&raw_num.to_exact_json())
            .filter(|i| i.as_i64() >= 0)
            .ok_or_else(|| {
                malformed(
                    KIND,
                    "legacy readings.durationMs must be a non-negative integer",
                )
            })?;
        ev.duration_ms = Some(int);
    }
    Ok(ev.into_non_empty())
}

pub(super) fn parse_evidence_field_in(
    obj: &BTreeMap<String, ExactJson>,
    kind: &str,
) -> Result<Option<Evidence>, TrailError> {
    match obj.get("evidence") {
        None | Some(ExactJson::Null) => Ok(None),
        Some(raw) => Ok(Evidence::from_exact_json_in(raw, kind)?.into_non_empty()),
    }
}

fn parse_at(obj: &BTreeMap<String, ExactJson>) -> Result<Option<CanonicalUtc>, TrailError> {
    let Some(raw) = obj.get("at") else {
        return Ok(None);
    };
    let Some(s) = raw.as_str() else {
        return Err(malformed(
            KIND,
            format!("evidence.at must be a canonical UTC string ({CANONICAL_AT_FMT})"),
        ));
    };
    CanonicalUtc::parse(s)
        .map(Some)
        .map_err(|msg| malformed(KIND, msg))
}

fn parse_refs(obj: &BTreeMap<String, ExactJson>) -> Result<Vec<EvidenceRef>, TrailError> {
    let Some(raw) = obj.get("refs") else {
        return Ok(Vec::new());
    };
    parse_evidence_refs(raw, KIND, "evidence.refs")
}

pub(super) fn parse_evidence_refs(
    raw: &ExactJson,
    kind: &str,
    label: &str,
) -> Result<Vec<EvidenceRef>, TrailError> {
    let arr = raw
        .as_array()
        .ok_or_else(|| malformed(kind, format!("{label} must be an array")))?;
    arr.iter()
        .map(|item| parse_one_ref(item, kind, label))
        .collect()
}

fn parse_one_ref(raw: &ExactJson, kind: &str, label: &str) -> Result<EvidenceRef, TrailError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| malformed(kind, format!("{label} item must be an object")))?;
    check_allowed_fields(obj, &["kind", "id", "url"], kind)?;
    let ref_kind = NonEmptyString::new(req_str(obj, "kind", kind)?)
        .map_err(|err| malformed(kind, err.to_string()))?;
    let id = parse_opt_non_empty(obj, "id", kind, &format!("{label}[].id"))?;
    let url = parse_opt_non_empty(obj, "url", kind, &format!("{label}[].url"))?;
    Ok(EvidenceRef {
        kind: ref_kind,
        id,
        url,
    })
}

fn parse_opt_non_empty(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
    label: &str,
) -> Result<Option<NonEmptyString>, TrailError> {
    match obj.get(key) {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) => NonEmptyString::new(s.as_str())
            .map(Some)
            .map_err(|err| malformed(kind, err.to_string())),
        Some(_) => Err(malformed(kind, format!("{label} must be a string"))),
    }
}

fn parse_status(obj: &BTreeMap<String, ExactJson>) -> Result<Option<u16>, TrailError> {
    let Some(raw) = obj.get("status") else {
        return Ok(None);
    };
    let int = JsonInteger::from_exact(raw)
        .ok_or_else(|| malformed(KIND, "evidence.status must be an integer"))?;
    let code = u16::try_from(int.as_i64())
        .map_err(|_err| malformed(KIND, "evidence.status out of range"))?;
    if !(100..=599).contains(&code) {
        return Err(malformed(
            KIND,
            "evidence.status must be between 100 and 599",
        ));
    }
    Ok(Some(code))
}

fn parse_duration_ms(obj: &BTreeMap<String, ExactJson>) -> Result<Option<JsonInteger>, TrailError> {
    let Some(raw) = obj.get("durationMs") else {
        return Ok(None);
    };
    let int = JsonInteger::from_exact(raw)
        .ok_or_else(|| malformed(KIND, "evidence.durationMs must be an integer"))?;
    if int.as_i64() < 0 {
        return Err(malformed(KIND, "evidence.durationMs must be non-negative"));
    }
    Ok(Some(int))
}

pub(super) type Readings = BTreeMap<NonEmptyString, JsonNumber>;

pub(super) fn parse_readings(
    obj: &BTreeMap<String, ExactJson>,
    (kind, at): (&str, &str),
) -> Result<Readings, TrailError> {
    let Some(raw) = obj.get("readings") else {
        return Ok(BTreeMap::new());
    };
    let map = raw
        .as_object()
        .ok_or_else(|| malformed(kind, format!("{at}readings must be an object")))?;
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key =
            NonEmptyString::new(k.as_str()).map_err(|err| malformed(kind, err.to_string()))?;
        let ExactJson::Number(num) = v else {
            return Err(malformed(
                kind,
                format!("{at}readings.{k} must be a number"),
            ));
        };
        out.insert(key, num.clone());
    }
    Ok(out)
}

pub(super) fn readings_json(readings: &Readings) -> ExactJson {
    ExactJson::Object(
        readings
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.to_exact_json()))
            .collect(),
    )
}
