use super::super::home::{InstallationHome, SeatRunnerEntry, SeatRunnerRoute};
use super::capability::push_exact_map;
use super::{DeferReason, ObservedConsumers};
use std::collections::BTreeMap;
use std::path::PathBuf;
use telar_core::protocol::sha256_bytes_hex;
use telar_powers::files::OpenExclusion;

pub(in super::super) trait WriterPin: OpenExclusion {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct WriterBinding {
    pub domain_id: String,
    pub instance: String,
    pub state_root: PathBuf,
    pub state_ident: (u64, u64),
    pub share_root: PathBuf,
    pub share_ident: (u64, u64),
    pub config_root: PathBuf,
    pub config_ident: (u64, u64),
    pub checkout_root: PathBuf,
    pub checkout_ident: (u64, u64),
    pub trail_path: PathBuf,
    pub trail_ident: (u64, u64),
}

#[derive(Debug, Clone, Copy)]
pub(in super::super) struct ControlledSources<'a> {
    pub runner_map_digest: &'a str,
    pub completions_digest: &'a str,
    pub trail_digest: &'a str,
    pub observer_handle_id: Option<u64>,
    pub observer: &'a ObservedConsumers,
    pub reservation_rev: Option<u64>,
}

pub(in super::super) trait WriterDomain {
    fn binding(&self) -> Result<WriterBinding, DeferReason>;
    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason>;
    fn verify_sources(&self, live: &ControlledSources<'_>) -> Result<(), DeferReason>;
    fn on_reservation_commit(&self, new_rev: u64);
    fn continuity_epoch(&self) -> Option<(String, u64)>;
    fn note_identity_loss(&self, attempt: &str, gkey: &str);
    fn is_identity_lost(&self, attempt: &str, gkey: &str) -> bool;
}

pub(in super::super) fn completions_digest(home: &InstallationHome) -> Result<String, DeferReason> {
    let files = home.state_files().map_err(DeferReason::Io)?;
    if !files
        .probe_exists("completions")
        .map_err(|e| DeferReason::Io(e.to_string()))?
    {
        return Ok(sha256_bytes_hex(b"c:0:"));
    }
    let mut names = files
        .list_files("completions")
        .map_err(|e| DeferReason::Io(e.to_string()))?;
    names.sort();
    let mut buf = Vec::new();
    buf.extend_from_slice(format!("c:{}:", names.len()).as_bytes());
    for name in &names {
        let bytes = files
            .read_bytes(&format!("completions/{name}"))
            .map_err(|e| DeferReason::Io(e.to_string()))?;
        buf.extend_from_slice(format!("{}:{};", name.len(), name).as_bytes());
        buf.extend_from_slice(format!("{}:", bytes.len()).as_bytes());
        buf.extend_from_slice(&bytes);
        buf.push(b';');
    }
    Ok(sha256_bytes_hex(&buf))
}

pub(in super::super) fn runner_map_digest(runners: &BTreeMap<String, SeatRunnerEntry>) -> String {
    let mut buf = String::new();
    buf.push_str("r:");
    buf.push_str(&runners.len().to_string());
    buf.push(':');
    for (seat, entry) in runners {
        push_str(&mut buf, seat);
        encode_route(&mut buf, &entry.primary);
        buf.push(if entry.primary_done { '1' } else { '0' });
        buf.push_str("p:");
        buf.push_str(&entry.pending_cleanup.len().to_string());
        buf.push(':');
        for route in &entry.pending_cleanup {
            encode_route(&mut buf, route);
        }
    }
    sha256_bytes_hex(buf.as_bytes())
}

fn encode_route(buf: &mut String, route: &SeatRunnerRoute) {
    push_str(buf, &route.runner);
    push_exact_map(buf, "o:", &route.options);
}

fn push_str(buf: &mut String, s: &str) {
    buf.push_str(&s.len().to_string());
    buf.push(':');
    buf.push_str(s);
    buf.push(';');
}

#[derive(Debug, Clone, Copy, Default)]
pub(in super::super) struct UnprotectedWriterDomain;

impl WriterDomain for UnprotectedWriterDomain {
    fn binding(&self) -> Result<WriterBinding, DeferReason> {
        Err(DeferReason::WriterUnavailable(String::from(
            "unprotected source cannot bind installation writer domain",
        )))
    }

    fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason> {
        Err(DeferReason::WriterUnavailable(String::from(
            "unprotected source cannot mint scoped writer exclusion",
        )))
    }

    fn verify_sources(&self, _live: &ControlledSources<'_>) -> Result<(), DeferReason> {
        Err(DeferReason::WriterUnavailable(String::from(
            "unprotected source cannot verify controlled writers",
        )))
    }

    fn on_reservation_commit(&self, _new_rev: u64) {}

    fn continuity_epoch(&self) -> Option<(String, u64)> {
        None
    }

    fn note_identity_loss(&self, _attempt: &str, _gkey: &str) {}

    fn is_identity_lost(&self, _attempt: &str, _gkey: &str) -> bool {
        true
    }
}
