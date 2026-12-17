use super::attach::{claimed_transcript, resume_meta};
use super::attach_transcript::{RangeRead, Transcript, physical_dir};
use super::config::{HostConfig, ProfileConfig};
use super::conversation_auth::hex;
use super::conversation_budget::TurnBudget;
use super::conversation_history_compact::CompactRole;
use super::conversation_history_index::{
    HASH_CHUNK_BYTES, HistoryIndex, HistoryMetrics, MAX_BYTES, MAX_RECORD_BYTES, digest_hex,
};
use super::conversation_history_stage::StageTracker;
use super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
use super::conversation_source_view::{SourceCache, SourceView};
use super::conversation_stream_reader::StreamFileCursor;
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::runner_impl::{InstallationWorld, RunnerRegistry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use telar_core::protocol::{data_map_to_value, sha256_bytes_hex};
use telar_core::seat::SeatId;
use telar_powers::files::{FileIdentity, FileStamp};
use telar_std::host::SeatRef;

const SOURCE_TAG: &str = "telar.conversation-source/1";
const CACHE_PAGES: usize = 8;
const MAX_STEPS: usize = 16_384;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct EchoWitness {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source: Option<String>,
    pub(super) start: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) min_item_start: Option<u64>,
    pub(super) prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct EchoInterval {
    pub(super) source: String,
    pub(super) start: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) min_item_start: Option<u64>,
    pub(super) end: u64,
    pub(super) prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) end_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) item_digest: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) ambiguous: bool,
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn check_witness(w: &EchoWitness) -> Result<(), String> {
    let ok = is_hex64(&w.prefix)
        && w.source.as_deref().is_none_or(is_hex64)
        && w.min_item_start.is_none_or(|m| m >= w.start);
    if !ok {
        return Err(String::from("its launch witness is invalid"));
    }
    Ok(())
}

pub(super) fn check_interval(e: &EchoInterval) -> Result<(), String> {
    let ok = is_hex64(&e.source)
        && is_hex64(&e.prefix)
        && e.start <= e.end
        && e.min_item_start.is_none_or(|m| m >= e.start && m <= e.end)
        && e.end_digest.as_deref().is_none_or(is_hex64)
        && e.item_digest.as_deref().is_none_or(is_hex64)
        && !(e.ambiguous && e.item_digest.is_some());
    if !ok {
        return Err(String::from("its echo interval is invalid"));
    }
    Ok(())
}

struct TranscriptRoute {
    profile: Value,
    session: String,
    cwd: String,
    at: Transcript,
}

fn source_digest(id: FileIdentity) -> String {
    let (dev, ino) = id.dev_ino();
    let mut hasher = Sha256::new();
    hasher.update(SOURCE_TAG.as_bytes());
    hasher.update(dev.to_be_bytes());
    hasher.update(ino.to_be_bytes());
    hex(&hasher.finalize())
}

fn resolve_transcript_route(
    (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
    seat: &str,
    (p, session): (&ProfileConfig, &str),
) -> Option<TranscriptRoute> {
    let sid = SeatId::new(seat).ok()?;
    let rec = t.engine.seats().get(&sid)?;
    let cfg_value = data_map_to_value(&p.cfg);
    let profile = json!({ "runtime": p.runtime, "account": p.account, "cfg": cfg_value });
    let ws = home.seat_root_paths(seat).ok()?.work.display().to_string();
    let base = json!({
        "runtime": p.runtime,
        "profile": profile,
        "session": session,
        "workspace": ws
    });
    let sref = SeatRef {
        installation: cfg.name.clone(),
        seat: seat.to_owned(),
        role: rec.role().as_str().to_owned(),
        binding: rec.binding().clone(),
    };
    let reg = RunnerRegistry::new(cfg, home);
    let (res, claim) = resume_meta(&reg, t, (&sref, &base)).ok()?;
    let cwd = physical_dir(res.get("cwd")?.as_str()?)?;
    let (root, path) = claimed_transcript((&reg, t, seat), (&base, &claim?), &cwd)?;
    let at = Transcript::locate(&root, &path)?;
    Some(TranscriptRoute {
        profile,
        session: session.to_owned(),
        cwd,
        at,
    })
}

fn scan_complete_prefix(at: &Transcript, max_end: Option<u64>) -> Option<(FileStamp, u64, String)> {
    let stamp = at.stamp()?;
    let limit = max_end.unwrap_or_else(|| stamp.size());
    if stamp.size() > MAX_BYTES || limit > stamp.size() {
        return None;
    }
    let mut offset = 0_u64;
    let mut complete_end = 0_u64;
    let mut hasher = Sha256::new();
    let mut tail = Vec::new();
    while offset < limit {
        let rem = usize::try_from(limit.saturating_sub(offset)).unwrap_or(HASH_CHUNK_BYTES);
        let want = rem.min(HASH_CHUNK_BYTES);
        let RangeRead::Stable(chunk) = at.read_range_outcome(offset, want, MAX_BYTES) else {
            return None;
        };
        if chunk.stamp != stamp || chunk.bytes.len() != want {
            return None;
        }
        if let Some(pos) = chunk.bytes.iter().rposition(|b| *b == b'\n') {
            let cut = pos.saturating_add(1);
            hasher.update(&tail);
            hasher.update(chunk.bytes.get(..cut)?);
            tail.clear();
            tail.extend_from_slice(chunk.bytes.get(cut..)?);
            complete_end = offset.saturating_add(u64::try_from(cut).ok()?);
        } else {
            tail.extend_from_slice(&chunk.bytes);
            if tail.len() > MAX_RECORD_BYTES {
                return None;
            }
        }
        offset = offset.saturating_add(u64::try_from(want).ok()?);
    }
    Some((stamp, complete_end, digest_hex(&hasher)))
}

fn hash_exact_prefix(at: &Transcript, stamp: FileStamp, end: u64) -> Option<String> {
    if stamp.size() > MAX_BYTES || end > stamp.size() {
        return None;
    }
    let mut offset = 0_u64;
    let mut hasher = Sha256::new();
    while offset < end {
        let rem = usize::try_from(end.saturating_sub(offset)).unwrap_or(HASH_CHUNK_BYTES);
        let want = rem.min(HASH_CHUNK_BYTES);
        let RangeRead::Stable(chunk) = at.read_range_outcome(offset, want, MAX_BYTES) else {
            return None;
        };
        if chunk.stamp != stamp || chunk.bytes.len() != want {
            return None;
        }
        hasher.update(&chunk.bytes);
        offset = offset.saturating_add(u64::try_from(want).ok()?);
    }
    Some(digest_hex(&hasher))
}

pub(super) fn capture_witness(
    host: (&HostConfig, &InstallationHome, &OpenedTrail),
    seat: &str,
    target: (&ProfileConfig, &str),
) -> Option<EchoWitness> {
    let route = resolve_transcript_route(host, seat, target)?;
    if !route.at.present()? {
        return Some(EchoWitness {
            source: None,
            start: 0,
            min_item_start: None,
            prefix: digest_hex(&Sha256::new()),
        });
    }
    let (stamp, start, prefix) = scan_complete_prefix(&route.at, None)?;
    let min_item_start = (stamp.size() > start).then_some(stamp.size());
    Some(EchoWitness {
        source: Some(source_digest(stamp.id())),
        start,
        min_item_start,
        prefix,
    })
}

fn reduce_range_into(
    world: &mut InstallationWorld,
    route: &TranscriptRoute,
    (seat, stamp): (&str, FileStamp),
    (from, to): (u64, u64),
    (index, cache, hasher): (&mut HistoryIndex, &mut SourceCache, &mut Sha256),
) -> Option<()> {
    let mut offset = from;
    let mut deferred = None;
    let stages = StageTracker::new();
    let mut metrics = HistoryMetrics::default();
    let target = (&route.profile, route.session.as_str(), route.cwd.as_str());
    let mut steps = 0_usize;
    while offset < to || deferred.is_some() {
        let cursor = deferred.take().map_or_else(
            || StreamFileCursor::new(stamp.id(), stamp, (offset, to), hasher),
            |suffix| StreamFileCursor::from_deferred(stamp.id(), suffix),
        );
        let mut pass = RangeReducerPass::new(cursor, index, (0, seat.to_owned()), stages.clone());
        let mut done = None;
        while done.is_none() {
            steps = steps.saturating_add(1);
            if steps > MAX_STEPS {
                return None;
            }
            let mut budget = TurnBudget::fresh();
            match pass.step(
                world,
                target,
                (&route.at, cache, index),
                (&mut budget, &mut metrics),
            ) {
                RangeReduceStep::Pending => {}
                RangeReduceStep::Done(red) => done = Some(*red),
                RangeReduceStep::Incomplete { .. }
                | RangeReduceStep::StampChanged(_)
                | RangeReduceStep::CapacityExceeded
                | RangeReduceStep::Failed => return None,
            }
        }
        let red = done?;
        let meta = commit_chunk(
            &route.at,
            stamp,
            (index, cache, &mut metrics),
            (red, &mut pass),
        )?;
        *hasher = meta.new_hasher;
        offset = meta.new_end;
        deferred = meta.deferred;
    }
    (offset == to).then_some(())
}

fn commit_chunk(
    at: &Transcript,
    stamp: FileStamp,
    (index, cache, metrics): (&mut HistoryIndex, &mut SourceCache, &mut HistoryMetrics),
    (mut red, pass): (
        super::conversation_range_delta::ReducedRangeChunk,
        &mut RangeReducerPass,
    ),
) -> Option<super::conversation_stream_reader::StreamChunkMeta> {
    let mut steps = 0_usize;
    loop {
        steps = steps.saturating_add(1);
        if steps > MAX_STEPS {
            return None;
        }
        let mut budget = TurnBudget::fresh();
        let mut view = SourceView::file(at, stamp, cache, &mut budget, metrics);
        match red.resume_index(index, &mut view, Some(pass)) {
            Ok((meta, _)) => return Some(meta),
            Err(super::conversation_source_view::SourceErr::Budget) => {
                red = *pass.ready.take()?;
            }
            Err(
                super::conversation_source_view::SourceErr::StampChanged(_)
                | super::conversation_source_view::SourceErr::Invalid,
            ) => return None,
        }
    }
}

fn user_items_in_interval(
    (cfg, home): (&HostConfig, &InstallationHome),
    route: &TranscriptRoute,
    (seat, stamp): (&str, FileStamp),
    (start, min_start, end, expected_prefix): (u64, u64, u64, &str),
) -> Option<Vec<String>> {
    if start >= end || min_start >= end {
        return Some(Vec::new());
    }
    let mut world = InstallationWorld::open(cfg, home).ok()?;
    let mut index = HistoryIndex::default();
    let mut cache = SourceCache::new(CACHE_PAGES);
    let mut hasher = Sha256::new();
    if start > 0 {
        reduce_range_into(
            &mut world,
            route,
            (seat, stamp),
            (0, start),
            (&mut index, &mut cache, &mut hasher),
        )?;
    }
    if digest_hex(&hasher) != expected_prefix {
        return None;
    }
    let start_order = index.next_order;
    reduce_range_into(
        &mut world,
        route,
        (seat, stamp),
        (start, end),
        (&mut index, &mut cache, &mut hasher),
    )?;
    collect_user_items(
        &route.at,
        stamp,
        (&index, &mut cache),
        (start_order, index.next_order),
        (min_start, end),
    )
}

fn collect_user_items(
    at: &Transcript,
    stamp: FileStamp,
    (index, cache): (&HistoryIndex, &mut SourceCache),
    (from_order, to_order): (u64, u64),
    (min_start, end): (u64, u64),
) -> Option<Vec<String>> {
    let mut metrics = HistoryMetrics::default();
    let mut found = Vec::new();
    for order in from_order..to_order {
        let idx = usize::try_from(order).ok()?;
        let mut budget = TurnBudget::fresh();
        let mut view = SourceView::file(at, stamp, cache, &mut budget, &mut metrics);
        let (meta, raw_start, raw_len) = index.item_descriptor(&mut view, idx).ok()??;
        let raw_end = u64::from(raw_start).saturating_add(u64::from(raw_len));
        if meta.role == CompactRole::User && u64::from(raw_start) >= min_start && raw_end <= end {
            found.push(meta.id.to_string_id());
        }
    }
    Some(found)
}

pub(super) fn close_interval(
    host: (&HostConfig, &InstallationHome, &OpenedTrail),
    seat: &str,
    target: (&ProfileConfig, &str),
    witness: &EchoWitness,
) -> Option<EchoInterval> {
    let route = resolve_transcript_route(host, seat, target)?;
    let (stamp, end, end_digest) = scan_complete_prefix(&route.at, None)?;
    let source = source_digest(stamp.id());
    if witness
        .source
        .as_deref()
        .is_some_and(|prior| prior != source)
    {
        return None;
    }
    let min_start = witness.min_item_start.unwrap_or(witness.start);
    if end < min_start || hash_exact_prefix(&route.at, stamp, witness.start)? != witness.prefix {
        return None;
    }
    let (item_digest, ambiguous) = if end == witness.start || end == min_start {
        (None, false)
    } else {
        let items = user_items_in_interval(
            (host.0, host.1),
            &route,
            (seat, stamp),
            (witness.start, min_start, end, &witness.prefix),
        );
        match items.as_deref() {
            Some([only]) => (Some(sha256_bytes_hex(only.as_bytes())), false),
            Some([]) | None => (None, false),
            Some(_) => (None, true),
        }
    };
    Some(EchoInterval {
        source,
        start: witness.start,
        min_item_start: witness.min_item_start,
        end,
        prefix: witness.prefix.clone(),
        end_digest: Some(end_digest),
        item_digest,
        ambiguous,
    })
}

pub(super) fn lookup_native_item(
    host: (&HostConfig, &InstallationHome, &OpenedTrail),
    seat: &str,
    target: (&ProfileConfig, &str),
    interval: &EchoInterval,
) -> Option<String> {
    let expected_item = interval.item_digest.as_deref()?;
    let expected_end = interval.end_digest.as_deref()?;
    if interval.ambiguous || interval.start >= interval.end {
        return None;
    }
    let min_start = interval.min_item_start.unwrap_or(interval.start);
    if min_start >= interval.end {
        return None;
    }
    let route = resolve_transcript_route(host, seat, target)?;
    let stamp = route.at.stamp()?;
    if source_digest(stamp.id()) != interval.source || stamp.size() < interval.end {
        return None;
    }
    if hash_exact_prefix(&route.at, stamp, interval.start)? != interval.prefix
        || hash_exact_prefix(&route.at, stamp, interval.end)? != expected_end
    {
        return None;
    }
    let items = user_items_in_interval(
        (host.0, host.1),
        &route,
        (seat, stamp),
        (interval.start, min_start, interval.end, &interval.prefix),
    )?;
    let mut matched = items
        .into_iter()
        .filter(|id| sha256_bytes_hex(id.as_bytes()) == expected_item);
    let only = matched.next()?;
    matched.next().is_none().then_some(only)
}
