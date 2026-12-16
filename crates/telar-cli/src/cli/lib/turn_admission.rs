use super::home::InstallationHome;
use super::status_view::TrailEngine;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use telar_core::protocol::{JsonInteger, parse_exact_json};
use telar_core::seat::Principal;
use telar_scenario::runner::select_on_view_store;

pub(super) const FILE: &str = "turn-holds.json";
type Holds = BTreeMap<String, String>;

#[derive(Debug, Clone, Default)]
pub(super) struct TurnAdmission {
    sql: Option<String>,
    last: Arc<Mutex<Option<Projection>>>,
}

#[derive(Debug)]
struct Projection {
    seq: u64,
    as_of: i64,
    expires: i64,
    holds: Arc<Holds>,
}

impl Projection {
    const fn current(&self, seq: u64, now: i64) -> bool {
        self.seq == seq && self.as_of <= now && now < self.expires
    }

    fn from_rows(seq: u64, now: i64, rows: Vec<Map<String, Value>>) -> Result<Self, String> {
        let mut seen = BTreeSet::new();
        let mut holds = Holds::new();
        let mut expires = i64::MAX;
        for row in rows {
            let text = |key| {
                row.get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
                    .ok_or_else(|| format!("TURN_ADMISSION: expected a nonempty {key}"))
            };
            let id = text("caseId")?;
            if !seen.insert(id.to_owned()) {
                return Err(String::from("TURN_ADMISSION: duplicate case"));
            }
            if let Some(at) = row.get("recheckAtMs").filter(|v| !v.is_null()) {
                let at = parse_exact_json(&at.to_string())
                    .ok()
                    .as_ref()
                    .and_then(JsonInteger::from_exact)
                    .and_then(JsonInteger::to_u64)
                    .and_then(|n| i64::try_from(n).ok())
                    .filter(|n| *n > now)
                    .ok_or_else(|| String::from("TURN_ADMISSION: expected a future recheckAtMs"))?;
                expires = expires.min(at);
            }
            let pending = row.get("reason").is_some_and(Value::is_null);
            if pending && row.get("recheckAtMs").is_none_or(Value::is_null) {
                return Err(String::from(
                    "TURN_ADMISSION: a pending hold needs a deadline",
                ));
            }
            if pending {
                continue;
            }
            let reason = text("reason")?;
            if reason.len() > 512 {
                return Err(String::from("TURN_ADMISSION: reason over 512 bytes"));
            }
            holds.insert(id.to_owned(), reason.to_owned());
        }
        Ok(Self {
            seq,
            as_of: now,
            expires,
            holds: Arc::new(holds),
        })
    }
}
impl TurnAdmission {
    pub(super) const fn enabled(&self) -> bool {
        self.sql.is_some()
    }

    pub(super) fn new(sql: Option<String>) -> Self {
        Self {
            sql,
            ..Self::default()
        }
    }

    pub(super) fn holds(
        &self,
        engine: &TrailEngine,
        home: &InstallationHome,
        now: i64,
    ) -> Result<Arc<Holds>, String> {
        let mut last = self
            .last
            .lock()
            .map_err(|_poisoned| String::from("TURN_ADMISSION: cache unavailable"))?;
        let seq = engine.last_seq();
        if let Some(old) = last
            .as_ref()
            .filter(|p| p.current(seq, now) || self.sql.is_none())
        {
            return Ok(Arc::clone(&old.holds));
        }
        let rows = if let Some(sql) = self.sql.as_deref() {
            let view = engine.read_snapshot(&Principal::Installation);
            select_on_view_store(engine.store(), sql, &Map::new(), &view, now)
                .map_err(|e| format!("TURN_ADMISSION: {e:?}"))?
        } else {
            Vec::new()
        };
        let next = Projection::from_rows(seq, now, rows)?;
        if last.as_ref().is_none_or(|old| old.holds != next.holds)
            && (self.sql.is_some() || !home.read_state_map::<String>(FILE)?.is_empty())
        {
            home.write_state_map_if_changed(FILE, &next.holds)?;
        }
        let result = Arc::clone(&next.holds);
        *last = Some(next);
        drop(last);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rechecks_before_the_next_launch_at_the_exact_boundary() {
        let hold = json!({"caseId":"one","reason":"waiting for approval"});
        let deadline = json!({"caseId":"two","reason":null,"recheckAtMs":25});
        let rows = vec![
            hold.as_object().unwrap().clone(),
            deadline.as_object().unwrap().clone(),
        ];
        let p = Projection::from_rows(10, 20, rows.clone()).unwrap();
        assert_eq!(p.holds.len(), 1);
        assert!(p.holds.contains_key("one"));
        assert!(p.current(10, 24));
        assert!(!p.current(10, 25));
        assert!(!p.current(11, 24));
        assert!(!p.current(10, 19));
        assert!(Projection::from_rows(10, 20, vec![rows[1].clone(), rows[1].clone()]).is_err());
        assert!(Projection::from_rows(10, 25, rows).is_err());
    }
    #[test]
    fn malformed_and_conflicting_rows_do_not_admit_work() {
        let hold = json!({"caseId":"one","reason":"approval"});
        let row = hold.as_object().unwrap().clone();
        assert!(Projection::from_rows(1, 1, vec![row.clone(), row]).is_err());
        assert!(Projection::from_rows(1, 1, vec![Map::new()]).is_err());
    }
}
