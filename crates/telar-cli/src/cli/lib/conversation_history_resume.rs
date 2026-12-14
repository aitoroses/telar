use super::conversation_auth::Binding;
use super::conversation_endpoint::Page;
use super::conversation_history_index::{
    CHUNK_BYTES, HASH_CHUNK_BYTES, HistoryIndex, HistoryMetrics, MAX_BYTES, PAGE_BYTES,
    VerifyOutcome, VerifyPass, complete_chunk_cut, digest_hex, fold_snapshot_items, frame_bytes,
    item_id_order, read_bounded_chunk, reduce_chunk,
};
use super::conversation_history_state::{
    MAX_LOG, PrefixCheck, RebuildMode, ResumeState, ResumeStep, StampCheck, Stream, StreamPhase,
};
use super::conversation_lifecycle::StreamOwner;
use super::runner_impl::InstallationWorld;
use core::mem;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(super) fn begin_resume(
    s: &mut Stream,
    owner: StreamOwner,
    request: &str,
    from: &Value,
) -> bool {
    let Some(from_off) = s.offset_of(from) else {
        return false;
    };
    let Some(watch) = s.at.watch() else {
        return false;
    };
    let Some(stamp) = s.at.stamp() else {
        return false;
    };
    if stamp.id() != s.file_id || stamp.size() < s.committed_end || stamp.size() > MAX_BYTES {
        return false;
    }
    let rebuild = if from_off < s.sent || stamp.size() > s.committed_end {
        RebuildMode::RebuildIndex
    } else {
        RebuildMode::HashOnly
    };
    let prefix = if s.committed_end == 0 {
        PrefixCheck::Verified
    } else {
        PrefixCheck::Pending
    };
    s.watch = Some(watch);
    s.phase = StreamPhase::Resuming(Box::new(ResumeState {
        owner,
        from_off,
        request: request.to_owned(),
        target_prefix: s.committed_end,
        high_water: stamp.size(),
        scan_offset: 0,
        rebuild,
        prefix,
        verify_hasher: Sha256::new(),
        staged_index: HistoryIndex::default(),
        staged_items: Vec::new(),
        staged_changes: Vec::new(),
        validated_stamp: stamp,
        verify: None,
    }));
    true
}

pub(super) fn step_resume(
    s: &mut Stream,
    binding: &Binding,
    world: &mut InstallationWorld,
    metrics: &mut HistoryMetrics,
    touched: u64,
) -> ResumeStep {
    let StreamPhase::Resuming(mut r) = mem::replace(&mut s.phase, StreamPhase::Detached) else {
        return ResumeStep::Fallback;
    };
    match reconcile_resume_stamp(s, &mut r, metrics) {
        StampCheck::Clean => {}
        StampCheck::Pending => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        StampCheck::Failed => return ResumeStep::Fallback,
    }
    if r.prefix == PrefixCheck::Pending {
        let Some(more) = step_resume_prefix(s, &mut r, world, metrics) else {
            return ResumeStep::Fallback;
        };
        if more || r.high_water > r.target_prefix {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        return finish_resume(s, binding, r, metrics, touched);
    }
    if r.scan_offset < r.high_water {
        return match step_resume_suffix(s, &mut r, world, metrics) {
            Some(true) => {
                s.phase = StreamPhase::Resuming(r);
                ResumeStep::Pending
            }
            Some(false) => finish_resume(s, binding, r, metrics, touched),
            None => ResumeStep::Fallback,
        };
    }
    finish_resume(s, binding, r, metrics, touched)
}

fn reconcile_resume_stamp(
    s: &Stream,
    r: &mut ResumeState,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    if let Some(mut pass) = r.verify.take() {
        let expected = digest_hex(&r.verify_hasher);
        return match pass.step(&s.at, s.file_id, &expected, metrics) {
            VerifyOutcome::Pending => {
                r.verify = Some(pass);
                StampCheck::Pending
            }
            VerifyOutcome::Verified(ok) => {
                r.validated_stamp = ok;
                r.high_water = r.high_water.min(ok.size());
                StampCheck::Pending
            }
            VerifyOutcome::Failed => StampCheck::Failed,
        };
    }
    let Some(cur) = s.at.stamp() else {
        return StampCheck::Failed;
    };
    if cur.id() != s.file_id || cur.size() < r.scan_offset || cur.size() > MAX_BYTES {
        return StampCheck::Failed;
    }
    if cur == r.validated_stamp {
        return StampCheck::Clean;
    }
    if r.scan_offset == 0 {
        r.validated_stamp = cur;
        r.high_water = r.high_water.min(cur.size());
        return StampCheck::Clean;
    }
    let expected = digest_hex(&r.verify_hasher);
    let mut pass = VerifyPass::new(cur, r.scan_offset);
    match pass.step(&s.at, s.file_id, &expected, metrics) {
        VerifyOutcome::Pending => {
            r.verify = Some(pass);
            StampCheck::Pending
        }
        VerifyOutcome::Verified(ok) => {
            r.validated_stamp = ok;
            r.high_water = r.high_water.min(ok.size());
            StampCheck::Pending
        }
        VerifyOutcome::Failed => StampCheck::Failed,
    }
}

fn step_resume_hash_chunk(
    s: &Stream,
    r: &mut ResumeState,
    metrics: &mut HistoryMetrics,
) -> Option<()> {
    let rem =
        usize::try_from(r.target_prefix.saturating_sub(r.scan_offset)).unwrap_or(HASH_CHUNK_BYTES);
    let want = rem.min(HASH_CHUNK_BYTES);
    let chunk = s.at.read_range(r.scan_offset, want, MAX_BYTES)?;
    if chunk.stamp != r.validated_stamp || chunk.bytes.len() != want {
        return None;
    }
    metrics.read_bytes = metrics.read_bytes.saturating_add(chunk.bytes.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(chunk.bytes.len());
    r.verify_hasher.update(&chunk.bytes);
    r.scan_offset = r
        .scan_offset
        .saturating_add(u64::try_from(chunk.bytes.len()).unwrap_or(u64::MAX));
    Some(())
}

fn step_resume_prefix(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    if r.rebuild == RebuildMode::RebuildIndex {
        let chunk = read_bounded_chunk(&s.at, s.file_id, r.scan_offset, r.target_prefix, metrics)?;
        let (cut, lines) = complete_chunk_cut(&chunk.bytes)?;
        let slice = chunk.bytes.get(..cut)?;
        let route_meta = (
            &s.route.profile,
            s.route.session.as_str(),
            s.route.cwd.as_str(),
        );
        let changes = reduce_chunk(
            world,
            route_meta,
            (slice, lines),
            &mut r.staged_index,
            metrics,
        )?;
        fold_snapshot_items(&mut r.staged_items, changes)?;
        r.verify_hasher.update(slice);
        metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
        r.scan_offset = r
            .scan_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
    } else {
        step_resume_hash_chunk(s, r, metrics)?;
    }
    if r.scan_offset < r.target_prefix {
        return Some(true);
    }
    if digest_hex(&r.verify_hasher) != s.prefix_digest {
        return None;
    }
    r.prefix = PrefixCheck::Verified;
    Some(false)
}

fn step_resume_suffix(
    s: &Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    let chunk = read_bounded_chunk(&s.at, s.file_id, r.scan_offset, r.high_water, metrics)?;
    let Some((cut, lines)) = complete_chunk_cut(&chunk.bytes) else {
        return Some(false);
    };
    let slice = chunk.bytes.get(..cut)?;
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    let changes = reduce_chunk(
        world,
        route_meta,
        (slice, lines),
        &mut r.staged_index,
        metrics,
    )?;
    fold_snapshot_items(&mut r.staged_items, changes.clone())?;
    r.staged_changes.extend(changes);
    r.verify_hasher.update(slice);
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
    r.scan_offset = r
        .scan_offset
        .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
    let tail_has_nl = chunk.bytes.get(cut..).is_some_and(|t| t.contains(&b'\n'));
    let more = r.scan_offset < r.high_water && (tail_has_nl || chunk.bytes.len() >= CHUNK_BYTES);
    Some(more)
}

fn finish_resume(
    s: &mut Stream,
    binding: &Binding,
    mut r: Box<ResumeState>,
    metrics: &mut HistoryMetrics,
    touched: u64,
) -> ResumeStep {
    match reconcile_resume_stamp(s, &mut r, metrics) {
        StampCheck::Clean => {}
        StampCheck::Pending => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        StampCheck::Failed => return ResumeStep::Fallback,
    }
    s.index = r.staged_index;
    s.index_ready = r.rebuild == RebuildMode::RebuildIndex;
    s.items = r.staged_items;
    for item in r.staged_changes {
        let Some((id, order)) = item_id_order(&item) else {
            return ResumeStep::Fallback;
        };
        s.sent = s.sent.saturating_add(1);
        s.log.push_back((id, order));
    }
    s.log.drain(..s.log.len().saturating_sub(MAX_LOG));
    s.committed_end = r.scan_offset;
    s.incomplete_end = r.high_water.max(s.committed_end);
    s.prefix_hasher = r.verify_hasher;
    s.prefix_digest = digest_hex(&s.prefix_hasher);
    s.validated_stamp = r.validated_stamp;
    let Some(page) = (r.from_off >= s.base())
        .then(|| since(s, binding, &r.request, r.from_off, metrics))
        .flatten()
    else {
        return ResumeStep::Fallback;
    };
    s.owner = Some(r.owner);
    s.idle = 0;
    s.touched = touched;
    s.phase = StreamPhase::Live;
    ResumeStep::Ready(page)
}

fn since(
    s: &Stream,
    binding: &Binding,
    request: &str,
    k: u64,
    metrics: &mut HistoryMetrics,
) -> Option<Page> {
    let skip = usize::try_from(k.saturating_sub(s.base())).unwrap_or(s.log.len());
    let orders: BTreeSet<usize> = s.log.iter().skip(skip).map(|(_, ord)| *ord).collect();
    let mut items = Vec::with_capacity(orders.len());
    for ord in orders {
        items.push(s.items.get(ord)?.clone());
    }
    let (cursor, n) = (s.cursor(s.sent), items.len().saturating_sub(1));
    let len: usize = items.iter().map(|i| i.to_string().len()).sum();
    let total = frame_bytes(binding, request, &cursor, len.saturating_add(n));
    (total <= PAGE_BYTES).then_some(())?;
    metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(total);
    Some(Page {
        cursor,
        items,
        complete: true,
    })
}
