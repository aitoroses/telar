#[path = "conversation_history_rebuild.rs"]
mod rebuild;
use super::attach_transcript::RangeRead;
use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
use super::conversation_history_batch::{assemble_resume_page, resume_suffix_limits};
use super::conversation_history_index::{
    HASH_CHUNK_BYTES, HistoryMetrics, MAX_BYTES, PAGE_BYTES, PageEnd, VerifyOutcome, VerifyPass,
    digest_hex, hash_update,
};
use super::conversation_history_state::{
    IncompleteRecheck, IncompleteWitness, MAX_LOG, PrefixCheck, RebuildMode, ResumeStep, SeedPhase,
    StampCheck, Stream, StreamPhase,
};
use super::conversation_inbound_frame::RequestId;
use super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
use super::conversation_lifecycle::StreamOwner;
use super::conversation_page_writer::{
    EnvelopeBuilder, EnvelopeStep, FrameSink, SnapshotEnvelope, encode_delta_from_source,
    exact_snapshot_frame_len,
};
use super::conversation_range_delta::{ChangeRef, ReducedRangeChunk};
use super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
use super::conversation_source_view::{SourceErr, SourceView};
use super::conversation_stream_reader::{DeferredRangeSuffix, StreamFileCursor};
use super::conversation_wire_frame::WireFrame;
use super::runner_impl::InstallationWorld;
use core::mem;
use core::task::Poll;
pub(super) use rebuild::{start_rebuild_for_tail, step_rebuild_for_tail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telar_powers::files::FileStamp;

pub(super) struct ResumeState {
    pub(super) owner: StreamOwner,
    pub(super) from_off: u64,
    pub(super) target_prefix: u64,
    pub(super) high_water: u64,
    pub(super) scan_offset: u64,
    pub(super) rebuild: RebuildMode,
    pub(super) prefix: PrefixCheck,
    pub(super) verify_hasher: Sha256,
    pub(super) staged_log: VecDeque<u32>,
    pub(super) staged_sent: u64,
    pub(super) delta_encoded: BTreeMap<usize, WireFrame>,
    pub(super) delta_total_bytes: usize,
    pub(super) env_builder: Option<EnvelopeBuilder>,
    pub(super) env: Option<SnapshotEnvelope>,
    pub(super) frame_sink: Option<FrameSink>,
    pub(super) active_encode: Option<(usize, ItemFrameEncoder)>,
    pub(super) seed_queue: VecDeque<usize>,
    pub(super) suffix_encode_queue: VecDeque<usize>,
    pub(super) seed_phase: SeedPhase,
    pub(super) validated_stamp: FileStamp,
    pub(super) verify: Option<VerifyPass>,
    pub(super) deferred: Option<Box<DeferredRangeSuffix>>,
    pub(super) pending_reduce: Option<RangeReducerPass>,
    pub(super) incomplete: Option<IncompleteWitness>,
}

pub(super) struct RebuildState {
    pub(super) scan_offset: u64,
    pub(super) target_prefix: u64,
    pub(super) verify_hasher: Sha256,
    pub(super) deferred: Option<Box<DeferredRangeSuffix>>,
    pub(super) pending_reduce: Option<RangeReducerPass>,
}

pub(super) fn begin_resume(
    s: &mut Stream,
    (binding, owner, request): (&Binding, StreamOwner, &RequestId),
    from: &Value,
) -> bool {
    if exact_snapshot_frame_len(binding, request, &s.epoch) > PAGE_BYTES {
        return false;
    }
    let Some(from_off) = s.offset_of(from) else {
        return false;
    };
    let Some(watch) = s.open_watch() else {
        return false;
    };
    let Some(stamp) = s.at.stamp() else {
        return false;
    };
    if stamp.id() != s.file_id || stamp.size() < s.committed_end || stamp.size() > MAX_BYTES {
        return false;
    }
    let env_builder = EnvelopeBuilder::new(binding, request, &s.epoch);
    s.index.clear_metadata();
    s.source_cache.clear();
    s.watch = Some(watch);
    s.phase = StreamPhase::Resuming(build_resume_state(s, owner, from_off, stamp, env_builder));
    true
}

fn build_resume_state(
    s: &Stream,
    owner: StreamOwner,
    from_off: u64,
    stamp: FileStamp,
    env_builder: EnvelopeBuilder,
) -> Box<ResumeState> {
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
    let seed_phase = if from_off < s.sent {
        SeedPhase::Pending
    } else {
        SeedPhase::Done
    };
    Box::new(ResumeState {
        owner,
        from_off,
        target_prefix: s.committed_end,
        high_water: stamp.size(),
        scan_offset: 0,
        rebuild,
        prefix,
        verify_hasher: Sha256::new(),
        staged_log: s.log.clone(),
        staged_sent: s.sent,
        delta_encoded: BTreeMap::new(),
        delta_total_bytes: 0,
        env_builder: Some(env_builder),
        env: None,
        frame_sink: None,
        active_encode: None,
        seed_queue: VecDeque::new(),
        suffix_encode_queue: VecDeque::new(),
        seed_phase,
        validated_stamp: stamp,
        verify: None,
        deferred: None,
        pending_reduce: None,
        incomplete: None,
    })
}

fn ensure_resume_envelope(
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    if r.env.is_some() {
        return Some(true);
    }
    let builder = r.env_builder.as_mut()?;
    match builder.step(budget, metrics) {
        EnvelopeStep::Pending => Some(false),
        EnvelopeStep::Overflow => None,
        EnvelopeStep::Ready(env) => {
            if env.frame_len(r.staged_sent, PageEnd::Complete, 0) > PAGE_BYTES {
                return None;
            }
            r.env = Some(env);
            r.env_builder = None;
            Some(true)
        }
    }
}

pub(super) fn step_resume(
    s: &mut Stream,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
    touched: u64,
) -> ResumeStep {
    let StreamPhase::Resuming(mut r) = mem::replace(&mut s.phase, StreamPhase::Detached) else {
        return ResumeStep::Fallback;
    };
    match ensure_resume_envelope(&mut r, budget, metrics) {
        None => return ResumeStep::YieldFallback,
        Some(false) => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        Some(true) => {}
    }
    match reconcile_resume_stamp(s, &mut r, budget, metrics) {
        StampCheck::Clean => {}
        StampCheck::Pending => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        StampCheck::Failed => return ResumeStep::YieldFallback,
    }
    if r.prefix == PrefixCheck::Pending {
        return step_resume_prefix_phase(s, r, world, (budget, metrics), touched);
    }
    if r.seed_phase != SeedPhase::Done {
        return step_resume_seed_phase(s, r, (budget, metrics), touched);
    }
    if r.active_encode.is_some() || !r.suffix_encode_queue.is_empty() {
        return step_resume_suffix_encode_phase(s, r, (budget, metrics), touched);
    }
    if r.pending_reduce.is_some() || r.deferred.is_some() || r.scan_offset < r.high_water {
        return step_resume_suffix_phase(s, r, world, (budget, metrics), touched);
    }
    finish_resume(s, r, budget, metrics, touched)
}

fn step_resume_prefix_phase(
    s: &mut Stream,
    mut r: Box<ResumeState>,
    world: &mut InstallationWorld,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    touched: u64,
) -> ResumeStep {
    let Some(more) = step_resume_prefix(s, &mut r, world, budget, metrics) else {
        return ResumeStep::YieldFallback;
    };
    if more || r.seed_phase != SeedPhase::Done || r.high_water > r.target_prefix {
        s.phase = StreamPhase::Resuming(r);
        return ResumeStep::Pending;
    }
    finish_resume(s, r, budget, metrics, touched)
}

fn step_resume_seed_phase(
    s: &mut Stream,
    mut r: Box<ResumeState>,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    touched: u64,
) -> ResumeStep {
    match step_seed_prior_delta(s, &mut r, budget, metrics) {
        SeedStep::More => {
            s.phase = StreamPhase::Resuming(r);
            ResumeStep::Pending
        }
        SeedStep::Done if r.deferred.is_some() || r.scan_offset < r.high_water => {
            s.phase = StreamPhase::Resuming(r);
            ResumeStep::Pending
        }
        SeedStep::Done => finish_resume(s, r, budget, metrics, touched),
        SeedStep::Overflow | SeedStep::Failed => ResumeStep::YieldFallback,
    }
}

fn step_resume_suffix_encode_phase(
    s: &mut Stream,
    mut r: Box<ResumeState>,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    touched: u64,
) -> ResumeStep {
    match step_encode_queue(s, &mut r, QueueKind::Suffix, budget, metrics) {
        SeedStep::More => {
            s.phase = StreamPhase::Resuming(r);
            ResumeStep::Pending
        }
        SeedStep::Done if r.deferred.is_some() || r.scan_offset < r.high_water => {
            s.phase = StreamPhase::Resuming(r);
            ResumeStep::Pending
        }
        SeedStep::Done => finish_resume(s, r, budget, metrics, touched),
        SeedStep::Overflow | SeedStep::Failed => ResumeStep::YieldFallback,
    }
}

fn step_resume_suffix_phase(
    s: &mut Stream,
    mut r: Box<ResumeState>,
    world: &mut InstallationWorld,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    touched: u64,
) -> ResumeStep {
    match step_resume_suffix(s, &mut r, world, budget, metrics) {
        SuffixStep::More => {
            s.phase = StreamPhase::Resuming(r);
            ResumeStep::Pending
        }
        SuffixStep::Done => finish_resume(s, r, budget, metrics, touched),
        SuffixStep::Overflow | SuffixStep::Failed => ResumeStep::YieldFallback,
    }
}

enum SeedStep {
    More,
    Done,
    Overflow,
    Failed,
}

enum SuffixStep {
    More,
    Done,
    Overflow,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueKind {
    Seed,
    Suffix,
}

fn reset_dirty_resume(s: &mut Stream, r: &mut ResumeState) {
    s.index.clear_metadata();
    s.source_cache.clear();
    r.scan_offset = 0;
    r.verify_hasher = Sha256::new();
    r.rebuild = RebuildMode::RebuildIndex;
    r.prefix = if s.committed_end == 0 {
        PrefixCheck::Verified
    } else {
        PrefixCheck::Pending
    };
    r.staged_log.clone_from(&s.log);
    r.staged_sent = s.sent;
    r.delta_encoded.clear();
    r.delta_total_bytes = 0;
    r.frame_sink = None;
    r.active_encode = None;
    r.seed_queue.clear();
    r.suffix_encode_queue.clear();
    r.seed_phase = if r.from_off < s.sent {
        SeedPhase::Pending
    } else {
        SeedPhase::Done
    };
    r.deferred = None;
    r.pending_reduce = None;
    r.incomplete = None;
}

fn finish_resume_verify(
    s: &mut Stream,
    r: &mut ResumeState,
    mut pass: VerifyPass,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    let expected = digest_hex(&r.verify_hasher);
    match pass.step(&s.at, s.file_id, &expected, (budget, metrics)) {
        VerifyOutcome::Pending => {
            r.verify = Some(pass);
            StampCheck::Pending
        }
        VerifyOutcome::Verified(ok) => {
            r.validated_stamp = ok;
            s.source_cache.reset_for_stamp(ok);
            r.high_water = r.high_water.min(ok.size());
            if s.index.dirty {
                reset_dirty_resume(s, r);
            }
            StampCheck::Pending
        }
        VerifyOutcome::Failed => StampCheck::Failed,
    }
}

fn reconcile_resume_stamp(
    s: &mut Stream,
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> StampCheck {
    if let Some(pass) = r.verify.take() {
        return finish_resume_verify(s, r, pass, budget, metrics);
    }
    let woke = (s.index.dirty || r.pending_reduce.is_none()) && s.take_dirty();
    let Some(cur) = s.at.stamp() else {
        return StampCheck::Failed;
    };
    if cur.id() != s.file_id || cur.size() < r.scan_offset || cur.size() > MAX_BYTES {
        return StampCheck::Failed;
    }
    if cur == r.validated_stamp && !woke {
        return StampCheck::Clean;
    }
    r.deferred = None;
    r.pending_reduce = None;
    s.source_cache.clear();
    if r.scan_offset == 0 {
        r.validated_stamp = cur;
        r.high_water = r.high_water.min(cur.size());
        if s.index.dirty {
            reset_dirty_resume(s, r);
        }
        return StampCheck::Clean;
    }
    finish_resume_verify(s, r, VerifyPass::new(cur, r.scan_offset), budget, metrics)
}

fn step_resume_hash_chunk(
    s: &Stream,
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    let rem =
        usize::try_from(r.target_prefix.saturating_sub(r.scan_offset)).unwrap_or(HASH_CHUNK_BYTES);
    let want = budget.max_read_hash(rem.min(HASH_CHUNK_BYTES));
    if want == 0 {
        return Some(true);
    }
    let chunk = match s.at.read_range_outcome(r.scan_offset, want, MAX_BYTES) {
        RangeRead::Stable(c) => c,
        RangeRead::Changed { read_bytes, .. } => {
            budget.charge_read(read_bytes);
            metrics.read_bytes = metrics.read_bytes.saturating_add(read_bytes);
            return None;
        }
        RangeRead::Error { reserved } => {
            budget.charge_read(reserved);
            metrics.read_bytes = metrics.read_bytes.saturating_add(reserved);
            return None;
        }
    };
    let got = chunk.bytes.len();
    budget.charge_read(got);
    metrics.read_bytes = metrics.read_bytes.saturating_add(got);
    let same_stamp = chunk.stamp == r.validated_stamp;
    if !same_stamp || got != want {
        return None;
    }
    budget.charge_hash(got);
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(got);
    hash_update(&mut r.verify_hasher, &chunk.bytes);
    r.scan_offset = r
        .scan_offset
        .saturating_add(u64::try_from(got).unwrap_or(u64::MAX));
    Some(false)
}

fn step_resume_prefix_reduce(
    s: &mut Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    match pass.step(
        world,
        route_meta,
        (&s.at, &mut s.source_cache, &s.index),
        (budget, metrics),
    ) {
        RangeReduceStep::Pending => {
            r.pending_reduce = Some(pass);
            Some(true)
        }
        RangeReduceStep::StampChanged(stamp) => match handle_resume_stamp_change(s, r, stamp) {
            SuffixStep::More => Some(true),
            SuffixStep::Done | SuffixStep::Overflow | SuffixStep::Failed => None,
        },
        RangeReduceStep::Done(red) => {
            let mut view = SourceView::file(
                &s.at,
                r.validated_stamp,
                &mut s.source_cache,
                budget,
                metrics,
            );
            let (meta, _) = match red.resume_index(&mut s.index, &mut view, Some(&mut pass)) {
                Ok(pair) => pair,
                Err(SourceErr::StampChanged(stamp)) => {
                    return match handle_resume_stamp_change(s, r, stamp) {
                        SuffixStep::More => Some(true),
                        SuffixStep::Done | SuffixStep::Overflow | SuffixStep::Failed => None,
                    };
                }
                Err(SourceErr::Budget) => {
                    r.pending_reduce = Some(pass);
                    return Some(true);
                }
                Err(SourceErr::Invalid) => return None,
            };
            r.verify_hasher = meta.new_hasher;
            r.scan_offset = meta.new_end;
            r.deferred = meta.deferred;
            Some(r.deferred.is_some())
        }
        RangeReduceStep::Incomplete { .. }
        | RangeReduceStep::CapacityExceeded
        | RangeReduceStep::Failed => None,
    }
}

fn read_resume_prefix_rebuild(
    s: &mut Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<bool> {
    if let Some(pass) = r.pending_reduce.take() {
        return step_resume_prefix_reduce(s, r, world, pass, (budget, metrics));
    }
    let cursor = if let Some(def) = r.deferred.take()
        && def.matches(r.validated_stamp, r.scan_offset)
    {
        StreamFileCursor::from_deferred(s.file_id, def)
    } else {
        StreamFileCursor::new(
            s.file_id,
            r.validated_stamp,
            (r.scan_offset, r.target_prefix),
            &r.verify_hasher,
        )
    };
    let pass = RangeReducerPass::new(
        cursor,
        &s.index,
        (r.owner.0, s.seat.clone()),
        s.stages.clone(),
    );
    step_resume_prefix_reduce(s, r, world, pass, (budget, metrics))
}

fn step_resume_prefix(
    s: &mut Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<bool> {
    let pending = if r.rebuild == RebuildMode::RebuildIndex {
        read_resume_prefix_rebuild(s, r, world, (budget, metrics))?
    } else {
        step_resume_hash_chunk(s, r, budget, metrics)?
    };
    if pending || r.deferred.is_some() || r.scan_offset < r.target_prefix {
        return Some(true);
    }
    if digest_hex(&r.verify_hasher) != s.prefix_digest {
        return None;
    }
    r.prefix = PrefixCheck::Verified;
    Some(false)
}

fn record_delta_bytes(r: &mut ResumeState, order: usize, encoded: WireFrame) -> bool {
    let item_len = encoded.len();
    let prev = r
        .delta_encoded
        .insert(order, encoded)
        .map_or(0, |old| old.len());
    r.delta_total_bytes = r
        .delta_total_bytes
        .saturating_sub(prev)
        .saturating_add(item_len);
    let sep = r.delta_encoded.len().saturating_sub(1);
    let Some(env) = r.env.as_ref() else {
        return false;
    };
    let total = env.frame_len(
        r.staged_sent,
        PageEnd::Complete,
        r.delta_total_bytes.saturating_add(sep),
    );
    total <= PAGE_BYTES
}

fn max_item_room(r: &ResumeState, order: usize) -> usize {
    let Some(env) = r.env.as_ref() else {
        return 0;
    };
    let prev = r.delta_encoded.get(&order).map_or(0, WireFrame::len);
    let next_count = if r.delta_encoded.contains_key(&order) {
        r.delta_encoded.len()
    } else {
        r.delta_encoded.len().saturating_add(1)
    };
    let sep = next_count.saturating_sub(1);
    let base_body = r.delta_total_bytes.saturating_sub(prev).saturating_add(sep);
    let max_body = env.max_body_len(r.staged_sent, PageEnd::Complete);
    max_body.saturating_sub(base_body)
}

fn prepare_seed_queue(r: &mut ResumeState) -> bool {
    let base = r
        .staged_sent
        .saturating_sub(u64::try_from(r.staged_log.len()).unwrap_or(u64::MAX));
    if r.from_off < base {
        return false;
    }
    let skip = usize::try_from(r.from_off.saturating_sub(base)).unwrap_or(r.staged_log.len());
    let orders: BTreeSet<usize> = r
        .staged_log
        .iter()
        .skip(skip)
        .filter_map(|&ord| usize::try_from(ord).ok())
        .collect();
    r.seed_queue = orders.into_iter().collect();
    r.seed_phase = SeedPhase::Draining;
    true
}

fn resume_changed(s: &mut Stream, r: &mut ResumeState, stamp: FileStamp) -> SeedStep {
    match handle_resume_stamp_change(s, r, stamp) {
        SuffixStep::More => SeedStep::More,
        SuffixStep::Done | SuffixStep::Overflow | SuffixStep::Failed => SeedStep::Failed,
    }
}
fn next_encoder(
    s: &mut Stream,
    r: &mut ResumeState,
    kind: QueueKind,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Result<(usize, ItemFrameEncoder), SeedStep> {
    let next_ord = match kind {
        QueueKind::Seed => r.seed_queue.pop_front(),
        QueueKind::Suffix => r.suffix_encode_queue.pop_front(),
    };
    let Some(ord) = next_ord else {
        return Err(SeedStep::Done);
    };
    let max_len = max_item_room(r, ord);
    let mut view = SourceView::file(
        &s.at,
        r.validated_stamp,
        &mut s.source_cache,
        budget,
        metrics,
    );
    let (meta, raw_start, raw_len) = match s.index.item_descriptor(&mut view, ord) {
        Ok(Some(d)) => d,
        Ok(None) | Err(SourceErr::Invalid) => return Err(SeedStep::Failed),
        Err(SourceErr::Budget) => {
            match kind {
                QueueKind::Seed => r.seed_queue.push_front(ord),
                QueueKind::Suffix => r.suffix_encode_queue.push_front(ord),
            }
            return Err(SeedStep::More);
        }
        Err(SourceErr::StampChanged(stamp)) => {
            match kind {
                QueueKind::Seed => r.seed_queue.push_front(ord),
                QueueKind::Suffix => r.suffix_encode_queue.push_front(ord),
            }
            return Err(resume_changed(s, r, stamp));
        }
    };
    #[cfg(test)]
    if matches!(kind, QueueKind::Suffix) {
        metrics.suffix_pulls = metrics.suffix_pulls.saturating_add(1);
    }
    let encoder = ItemFrameEncoder::new_from_range(&meta, (raw_start, raw_len), max_len, None);
    Ok((ord, encoder))
}
fn step_encode_queue(
    s: &mut Stream,
    r: &mut ResumeState,
    kind: QueueKind,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SeedStep {
    loop {
        if r.active_encode.is_none() {
            match next_encoder(s, r, kind, (budget, metrics)) {
                Ok(pair) => r.active_encode = Some(pair),
                Err(step) => return step,
            }
        }
        let Some((ord, mut writer)) = r.active_encode.take() else {
            return SeedStep::Failed;
        };
        let mut view = SourceView::file(
            &s.at,
            r.validated_stamp,
            &mut s.source_cache,
            budget,
            metrics,
        );
        match encode_delta_from_source(&mut writer, r.delta_total_bytes, &mut view) {
            ItemEncodeStep::Pending => {
                r.active_encode = Some((ord, writer));
                return SeedStep::More;
            }
            ItemEncodeStep::StampChanged(stamp) => {
                r.active_encode = Some((ord, writer));
                return resume_changed(s, r, stamp);
            }
            ItemEncodeStep::Overflow | ItemEncodeStep::SoftLimit => return SeedStep::Overflow,
            ItemEncodeStep::Done(encoded) => {
                if !record_delta_bytes(r, ord, encoded) {
                    return SeedStep::Overflow;
                }
            }
        }
    }
}

fn step_seed_prior_delta(
    s: &mut Stream,
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SeedStep {
    if r.seed_phase == SeedPhase::Pending && !prepare_seed_queue(r) {
        return SeedStep::Failed;
    }
    let step = step_encode_queue(s, r, QueueKind::Seed, budget, metrics);
    if matches!(step, SeedStep::Done) {
        r.seed_phase = SeedPhase::Done;
    }
    step
}

fn ingest_suffix_changes(r: &mut ResumeState, changes: &[ChangeRef]) -> Option<bool> {
    let max_log_u64 = u64::try_from(MAX_LOG).unwrap_or(u64::MAX);
    let mut replaced = BTreeSet::new();
    for ch in changes {
        let ord_u32 = u32::try_from(ch.order).ok()?;
        let order = usize::try_from(ch.order).ok()?;
        r.staged_sent = r.staged_sent.saturating_add(1);
        r.staged_log.push_back(ord_u32);
        if r.staged_log.len() > MAX_LOG {
            let _ = r.staged_log.pop_front();
        }
        if r.staged_sent.saturating_sub(r.from_off) > max_log_u64 {
            return Some(false);
        }
        if let Some(old) = r.delta_encoded.remove(&order) {
            r.delta_total_bytes = r.delta_total_bytes.checked_sub(old.len())?;
        }
        replaced.insert(order);
    }
    r.suffix_encode_queue.extend(replaced);
    Some(true)
}

fn commit_resume_suffix_reduced(
    s: &mut Stream,
    r: &mut ResumeState,
    red: ReducedRangeChunk,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> SuffixStep {
    let max_log_u64 = u64::try_from(MAX_LOG).unwrap_or(u64::MAX);
    let add = u64::try_from(red.change_refs.len()).unwrap_or(u64::MAX);
    if r.staged_sent.saturating_add(add).saturating_sub(r.from_off) > max_log_u64 {
        return SuffixStep::Overflow;
    }
    let mut view = SourceView::file(
        &s.at,
        r.validated_stamp,
        &mut s.source_cache,
        budget,
        metrics,
    );
    let (meta, changes) = match red.resume_index(&mut s.index, &mut view, Some(&mut pass)) {
        Ok(pair) => pair,
        Err(SourceErr::StampChanged(stamp)) => return handle_resume_stamp_change(s, r, stamp),
        Err(SourceErr::Budget) => {
            r.pending_reduce = Some(pass);
            return SuffixStep::More;
        }
        Err(SourceErr::Invalid) => return SuffixStep::Failed,
    };
    match ingest_suffix_changes(r, &changes) {
        Some(true) => {}
        Some(false) => return SuffixStep::Overflow,
        None => return SuffixStep::Failed,
    }
    r.verify_hasher = meta.new_hasher;
    r.scan_offset = meta.new_end;
    r.deferred = meta.deferred;
    r.incomplete = meta.trailing_incomplete.map(|end| IncompleteWitness {
        end,
        stamp: meta.stamp,
    });
    match step_encode_queue(s, r, QueueKind::Suffix, budget, metrics) {
        SeedStep::More => SuffixStep::More,
        SeedStep::Overflow => SuffixStep::Overflow,
        SeedStep::Failed => SuffixStep::Failed,
        SeedStep::Done => {
            if meta.has_more_before_limit || r.deferred.is_some() {
                SuffixStep::More
            } else {
                SuffixStep::Done
            }
        }
    }
}

fn step_resume_suffix_reduce(
    s: &mut Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    mut pass: RangeReducerPass,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> SuffixStep {
    let route_meta = (
        &s.route.profile,
        s.route.session.as_str(),
        s.route.cwd.as_str(),
    );
    match pass.step(
        world,
        route_meta,
        (&s.at, &mut s.source_cache, &s.index),
        (budget, metrics),
    ) {
        RangeReduceStep::Pending => {
            r.pending_reduce = Some(pass);
            SuffixStep::More
        }
        RangeReduceStep::Done(red) => {
            commit_resume_suffix_reduced(s, r, *red, pass, (budget, metrics))
        }
        RangeReduceStep::StampChanged(stamp) => handle_resume_stamp_change(s, r, stamp),
        RangeReduceStep::Incomplete { end, stamp } => {
            r.incomplete = Some(IncompleteWitness { end, stamp });
            SuffixStep::Done
        }
        RangeReduceStep::CapacityExceeded => SuffixStep::Overflow,
        RangeReduceStep::Failed => SuffixStep::Failed,
    }
}

fn handle_resume_stamp_change(s: &mut Stream, r: &mut ResumeState, stamp: FileStamp) -> SuffixStep {
    r.deferred = None;
    r.pending_reduce = None;
    if stamp.id() != s.file_id || stamp.size() < r.scan_offset || stamp.size() > MAX_BYTES {
        return SuffixStep::Failed;
    }
    if r.scan_offset > 0 {
        r.verify = Some(VerifyPass::new(stamp, r.scan_offset));
    } else {
        r.validated_stamp = stamp;
        s.source_cache.reset_for_stamp(stamp);
        r.high_water = r.high_water.min(stamp.size());
        if s.index.dirty {
            reset_dirty_resume(s, r);
        }
    }
    SuffixStep::More
}

fn step_resume_suffix(
    s: &mut Stream,
    r: &mut ResumeState,
    world: &mut InstallationWorld,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> SuffixStep {
    if let Some(pass) = r.pending_reduce.take() {
        return step_resume_suffix_reduce(s, r, world, pass, (budget, metrics));
    }
    let cursor = if let Some(def) = r.deferred.take()
        && def.matches(r.validated_stamp, r.scan_offset)
    {
        StreamFileCursor::from_deferred(s.file_id, def)
    } else {
        StreamFileCursor::new(
            s.file_id,
            r.validated_stamp,
            (r.scan_offset, r.high_water),
            &r.verify_hasher,
        )
    };
    let pass = RangeReducerPass::new(
        cursor,
        &s.index,
        (r.owner.0, s.seat.clone()),
        s.stages.clone(),
    )
    .with_limits(resume_suffix_limits(r));
    step_resume_suffix_reduce(s, r, world, pass, (budget, metrics))
}

fn finish_resume(
    s: &mut Stream,
    mut r: Box<ResumeState>,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
    touched: u64,
) -> ResumeStep {
    match reconcile_resume_stamp(s, &mut r, budget, metrics) {
        StampCheck::Clean => {}
        StampCheck::Pending => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        StampCheck::Failed => return ResumeStep::YieldFallback,
    }
    let page = match assemble_resume_page(&mut r, budget, metrics) {
        None => return ResumeStep::YieldFallback,
        Some(Poll::Pending) => {
            s.phase = StreamPhase::Resuming(r);
            return ResumeStep::Pending;
        }
        Some(Poll::Ready(page)) => page,
    };
    s.index_ready = r.rebuild == RebuildMode::RebuildIndex;
    s.source_cache.clear();
    s.tail_deferred = None;
    s.log = r.staged_log;
    s.sent = r.staged_sent;
    s.committed_end = r.scan_offset;
    s.incomplete = r.incomplete;
    s.recheck_incomplete = IncompleteRecheck::Idle;
    s.prefix_hasher = r.verify_hasher;
    s.prefix_digest = digest_hex(&s.prefix_hasher);
    s.validated_stamp = r.validated_stamp;
    s.owner = Some(r.owner);
    s.idle = 0;
    s.touched = touched;
    s.phase = StreamPhase::Live;
    ResumeStep::Ready(page)
}
